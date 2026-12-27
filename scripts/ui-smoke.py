#!/usr/bin/env python3
"""Optional Playwright smoke test for the four UI screens and map pan/zoom.

Requires Python Playwright and a chromium browser. The Rust workspace tests do
not depend on this script; run it manually when changing web assets.
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
BIN_DIR = Path(os.environ.get("CAIRN_BIN_DIR", ROOT / "target" / "release"))
CAIRN = BIN_DIR / "cairn"
CAIRND = BIN_DIR / "cairnd"

STUB = r'''#!/usr/bin/env python3
import sys, os, json, re, time
prompt = sys.argv[-1] if len(sys.argv) > 1 else ""
CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
def ulid():
    ms = int(time.time() * 1000)
    val = (ms << 80) | int.from_bytes(os.urandom(10), 'big')
    chars = []
    for _ in range(26):
        chars.append(CROCKFORD[val & 31]); val >>= 5
    return ''.join(reversed(chars))
if "Compile the following new sources" in prompt:
    blocks = re.findall(r'<source id="([0-9a-f]{64})"[^>]*>\n(.*?)\n</source>', prompt, re.S)
    ops, batch = [], []
    for sid, content in blocks:
        batch.append(sid)
        first = next((line.strip('# ') for line in content.splitlines() if line.strip()), 'Node')
        ops.append({"op": "create_node", "data": {
            "id": ulid(), "kind": "decision", "title": first[:40],
            "summary": "UI smoke summary", "status": {"state": "active"},
            "confidence": "high", "valid_until": None,
            "topics": ["inventory-policy"], "entities": [],
            "citations": [{"source_id": sid, "anchor": "L1", "excerpt_hash": "0" * 64}],
            "links": [], "body": content, "updated_at": int(time.time())
        }})
    out = json.dumps({"batch_sources": batch, "summary": "ui smoke", "ops": ops})
else:
    out = "{}"
print(json.dumps({"result": out}))
'''


def main():
    temp = Path(tempfile.mkdtemp(prefix="cairn-ui-smoke-"))
    server = None
    try:
        bindir = temp / "bin"
        bindir.mkdir()
        stub = bindir / "claude"
        stub.write_text(STUB)
        stub.chmod(0o755)
        env = os.environ.copy()
        env["PATH"] = f"{bindir}:{env.get('PATH', '')}"
        env["CAIRN_CONFIG_DIR"] = str(temp / "config")
        vault = temp / "vault"
        subprocess.run([str(CAIRN), "init", str(vault), "--json"], env=env, check=True, capture_output=True)
        config = vault / "vault.toml"
        config.write_text(config.read_text().replace('primary_adapter = "pi"', 'primary_adapter = "claude_cli"'))
        doc = temp / "policy.md"
        doc.write_text("# 주문 부분 예약 정책\n\n재고가 부족하면 부분 예약한다.\n")
        subprocess.run([str(CAIRN), "--vault", str(vault), "add", str(doc), "--json"], env=env, check=True, capture_output=True)
        subprocess.run([str(CAIRN), "--vault", str(vault), "compile", "--json"], env=env, check=True, capture_output=True)

        server = subprocess.Popen(
            [str(CAIRND), "--vault", str(vault), "--no-open", "--port", "0"],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        line = ""
        for _ in range(100):
            line = server.stdout.readline()
            if "http://127.0.0.1" in line:
                break
        assert "http://127.0.0.1" in line, f"server did not start: {line!r}"

        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True)
            page = browser.new_page(viewport={"width": 1440, "height": 1000})
            page.goto(line.strip(), wait_until="networkidle")
            page.wait_for_selector('[data-testid="map-svg"]')
            page.wait_for_selector('[data-testid="topic-card-inventory-policy"]')

            page.click('[data-testid="topic-card-inventory-policy"]')
            page.wait_for_selector(".node-card")
            assert "주문 부분 예약 정책" in page.inner_text("#map-read-panel")

            before = page.get_attribute(".map-viewport", "transform") or ""
            box = page.locator("#map-svg").bounding_box()
            assert box, "map svg has no bounding box"
            page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
            page.mouse.wheel(0, -240)
            page.wait_for_timeout(150)
            zoomed = page.get_attribute(".map-viewport", "transform") or ""
            assert zoomed != before and "scale(" in zoomed, f"wheel zoom failed: {before!r} -> {zoomed!r}"

            page.mouse.move(box["x"] + 24, box["y"] + 24)
            page.mouse.down()
            page.mouse.move(box["x"] + 84, box["y"] + 64, steps=4)
            page.mouse.up()
            page.wait_for_timeout(100)
            panned = page.get_attribute(".map-viewport", "transform") or ""
            assert panned != zoomed and "translate(" in panned, f"drag pan failed: {zoomed!r} -> {panned!r}"

            for tab, testid in [("ingest", "dropzone"), ("ask", "ask-input"), ("review", "conflicts-list"), ("map", "map-svg")]:
                page.click(f'[data-testid="tab-{tab}"]')
                page.wait_for_selector(f'[data-testid="{testid}"]')
            browser.close()
        print("ui smoke: ok")
    finally:
        if server is not None:
            server.send_signal(signal.SIGINT)
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        shutil.rmtree(temp, ignore_errors=True)


if __name__ == "__main__":
    main()
