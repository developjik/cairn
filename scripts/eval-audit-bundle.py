#!/usr/bin/env python3
"""Build a blinded human-audit bundle from a Cairn vault.

Outputs:
  nodes-audit.csv       one row per claim extracted from sampled nodes
  answers-audit.csv     one row per answer sentence with citations
  gaps-audit.csv        one row per answer for gaps review
  auto-verification.json automatic verification kept separate for post-audit comparison
  manifest.json         sample, seed, model, counts
"""
import argparse
import csv
import json
import random
import re
import subprocess
from datetime import datetime, timezone
from pathlib import Path

BADGE_RE = re.compile(r"\[(\d+):([0-9A-HJKMNP-TV-Z]{26})\]")


def parse_frontmatter(text):
    if not text.startswith("---"):
        return {}, text
    parts = text.split("---", 2)
    if len(parts) < 3:
        return {}, text
    front, body = parts[1], parts[2].lstrip("\n")
    fields = {}
    citations = []
    citation = None
    for raw in front.splitlines():
        line = raw.strip()
        if line.startswith("title:"):
            fields["title"] = line.split(":", 1)[1].strip().strip('"')
        elif line.startswith("summary:"):
            fields["summary"] = line.split(":", 1)[1].strip().strip('"')
        elif line.startswith("id:"):
            fields["id"] = line.split(":", 1)[1].strip()
        elif line == "citations:":
            continue
        elif line.startswith("- source_id:"):
            if citation:
                citations.append(citation)
            citation = {"source_id": line.split(":", 1)[1].strip()}
        elif citation is not None and line.startswith("anchor:"):
            citation["anchor"] = line.split(":", 1)[1].strip()
        elif citation is not None and line.startswith("excerpt_hash:"):
            citation["excerpt_hash"] = line.split(":", 1)[1].strip()
    if citation:
        citations.append(citation)
    fields["citations"] = citations
    return fields, body


SENTENCE_END_RE = re.compile(r"[.!?](?=\s)")


def split_sentences(line):
    parts = []
    start = 0
    for match in SENTENCE_END_RE.finditer(line):
        end = match.end()
        rest = line[end:].lstrip()
        if not rest:
            continue
        if rest.startswith("["):
            # Keep a trailing citation badge with the sentence it cites.
            continue
        token = re.search(r"([A-Za-z0-9가-힣]+)\.$", line[start:end].strip())
        if token and len(token.group(1)) == 1 and token.group(1).isalpha():
            # Skip initials such as "A. D.".
            continue
        first = rest[0]
        if not (
            "\uac00" <= first <= "\ud7a3"
            or first in "\"'“”‘’([*"
            or first.isupper()
            or first.isdigit()
        ):
            continue
        parts.append(line[start:end].strip())
        start = end
    tail = line[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def split_claims(text):
    claims = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or line.startswith("```"):
            continue
        line = re.sub(r"^[-*+]\s+", "", line)
        line = re.sub(r"^\d+[.)]\s+", "", line)
        for sentence in split_sentences(line):
            sentence = sentence.strip()
            stripped = BADGE_RE.sub("", sentence)
            stripped = re.sub(r"[^0-9A-Za-z가-힣]", "", stripped)
            if len(sentence) >= 8 and len(stripped) >= 4:
                claims.append(sentence)
    return claims


def read_excerpt(vault, source_id, anchor):
    path = vault / "sources" / source_id / "extracted.txt"
    if not path.is_file():
        return "(source missing)"
    text = path.read_text(encoding="utf-8", errors="replace")
    anchor = anchor.strip()
    if anchor.startswith("L"):
        rest = anchor[1:]
        try:
            if "-L" in rest:
                start, end = [int(x) for x in rest.split("-L", 1)]
            else:
                start = end = int(rest)
            lines = text.splitlines()
            return "\n".join(lines[max(0, start - 1):end])
        except ValueError:
            return text
    return text


def node_rows(vault, nodes, sample_count, seed, max_claims_per_node=None):
    chosen = list(nodes.values())
    random.Random(seed).shuffle(chosen)
    chosen = chosen[:sample_count]
    rows = []
    for idx, node in enumerate(chosen, start=1):
        citations = []
        for citation in node["citations"]:
            excerpt = read_excerpt(vault, citation.get("source_id", ""), citation.get("anchor", ""))
            citations.append(
                f"{citation.get('source_id','')} {citation.get('anchor','')}\n{excerpt}"
            )
        citation_text = "\n---\n".join(citations)
        claims = split_claims(node.get("summary", "") + "\n" + node.get("body", ""))
        if max_claims_per_node:
            claims = claims[:max_claims_per_node]
        for claim_idx, claim in enumerate(claims, start=1):
            rows.append({
                "sample_id": f"n{idx:03d}-{claim_idx:02d}",
                "node_id": node.get("id", ""),
                "title": node.get("title", ""),
                "claim": claim,
                "citations": citation_text,
                "review_support": "",
                "review_citation": "",
                "review_language": "",
                "reviewer": "",
                "note": "",
            })
    return rows, len(chosen)


def answer_rows(vault, node_map, answers_dir):
    rows = []
    gaps_rows = []
    auto = []
    if not answers_dir:
        return rows, gaps_rows, auto
    files = sorted(Path(answers_dir).glob("*.json"))
    answer_index = 0
    for path in files:
        try:
            payload = json.loads(path.read_text(encoding="utf-8"))
        except Exception:
            continue
        items = payload if isinstance(payload, list) else [payload]
        for item in items:
            if not isinstance(item, dict) or not item.get("question"):
                continue
            answer_index += 1
            answer_id = f"a{answer_index:03d}"
            markdown = str(item.get("answer_markdown", ""))
            gaps = item.get("gaps", [])
            for claim_idx, claim in enumerate(split_claims(markdown), start=1):
                cited = []
                for _num, node_id in BADGE_RE.findall(claim):
                    if node_id not in cited:
                        cited.append(node_id)
                citations = []
                for node_id in cited:
                    node = node_map.get(node_id)
                    if not node:
                        continue
                    for citation in node["citations"]:
                        excerpt = read_excerpt(vault, citation.get("source_id", ""), citation.get("anchor", ""))
                        citations.append(f"{node['title']} {node_id} {citation.get('source_id','')} {citation.get('anchor','')}\n{excerpt}")
                rows.append({
                    "sample_id": f"{answer_id}-{claim_idx:02d}",
                    "answer_id": answer_id,
                    "question": item.get("question", ""),
                    "claim": claim,
                    "cited_nodes": ", ".join(cited),
                    "citations": "\n---\n".join(citations),
                    "answer_gaps": "\n".join(str(g) for g in gaps),
                    "review_support": "",
                    "review_citation": "",
                    "review_language": "",
                    "reviewer": "",
                    "note": "",
                })
            gaps_rows.append({
                "answer_id": answer_id,
                "question": item.get("question", ""),
                "gaps": "\n".join(str(g) for g in gaps),
                "claim_count": len(split_claims(markdown)),
                "review_gap_precision": "",
                "review_missing_gaps": "",
                "note": "",
            })
            auto.append({
                "answer_id": answer_id,
                "question": item.get("question", ""),
                "verification": item.get("verification", []),
                "error": item.get("error"),
            })
    return rows, gaps_rows, auto


def write_csv(path, rows, fieldnames):
    with Path(path).open("w", encoding="utf-8", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fieldnames)
        writer.writeheader()
        writer.writerows(rows)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--vault", required=True)
    parser.add_argument("--answers-dir")
    parser.add_argument("--output", required=True)
    parser.add_argument("--nodes", type=int, default=100)
    parser.add_argument("--seed", type=int, default=20261227)
    parser.add_argument("--max-node-claims", type=int)
    args = parser.parse_args()
    vault = Path(args.vault)
    output = Path(args.output)
    output.mkdir(parents=True, exist_ok=True)
    nodes = {}
    for path in sorted((vault / "nodes").glob("*.md")):
        fields, body = parse_frontmatter(path.read_text(encoding="utf-8"))
        fields["body"] = body
        if fields.get("id"):
            nodes[fields["id"]] = fields
    nrows, sampled = node_rows(vault, nodes, args.nodes, args.seed, args.max_node_claims)
    write_csv(output / "nodes-audit.csv", nrows, [
        "sample_id", "node_id", "title", "claim", "citations",
        "review_support", "review_citation", "review_language", "reviewer", "note",
    ])
    arows, grows, auto = answer_rows(vault, nodes, args.answers_dir)
    if args.answers_dir:
        write_csv(output / "answers-audit.csv", arows, [
            "sample_id", "answer_id", "question", "claim", "cited_nodes",
            "citations", "answer_gaps", "review_support", "review_citation",
            "review_language", "reviewer", "note",
        ])
        write_csv(output / "gaps-audit.csv", grows, [
            "answer_id", "question", "gaps", "claim_count",
            "review_gap_precision", "review_missing_gaps", "note",
        ])
        (output / "auto-verification.json").write_text(
            json.dumps(auto, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    config_text = (vault / "vault.toml").read_text(encoding="utf-8", errors="replace") if (vault / "vault.toml").is_file() else ""
    model = re.search(r"^\s*model\s*=\s*\"([^\"]*)\"", config_text, re.M)
    adapter = re.search(r"^\s*primary_adapter\s*=\s*\"([^\"]*)\"", config_text, re.M)
    vault_commit = None
    try:
        vault_commit = subprocess.check_output(
            ["git", "-C", str(vault), "rev-parse", "--short", "HEAD"],
            stderr=subprocess.DEVNULL,
            text=True,
        ).strip()
    except Exception:
        pass
    manifest = {
        "created_at": datetime.now(timezone.utc).isoformat(),
        "vault": str(vault),
        "vault_git_commit": vault_commit,
        "seed": args.seed,
        "max_claims_per_node": args.max_node_claims,
        "node_files": len(nodes),
        "nodes_sampled": sampled,
        "node_claim_rows": len(nrows),
        "answer_claim_rows": len(arows),
        "answer_files": len(list(Path(args.answers_dir).glob("*.json"))) if args.answers_dir else 0,
        "gaps_rows": len(grows),
        "primary_adapter": adapter.group(1) if adapter else None,
        "model": model.group(1) if model else None,
    }
    (output / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(manifest, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
