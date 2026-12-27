#!/usr/bin/env python3
"""Prepare a blinded human citation audit workspace from a Cairn vault.

Runs `cairn ask --json` for each question (unless --answers-dir is supplied),
builds the audit bundle, and creates a blinded second-review sample.
"""
import argparse
import json
import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path


def read_questions(path):
    text = Path(path).read_text(encoding="utf-8-sig")
    if path.suffix.lower() == ".json":
        payload = json.loads(text)
        if not isinstance(payload, list):
            raise ValueError("questions JSON must be a list")
        questions = []
        for item in payload:
            if isinstance(item, str):
                value = item.strip()
            elif isinstance(item, dict):
                value = str(item.get("question", "")).strip()
            else:
                value = ""
            if value:
                questions.append(value)
        return questions
    questions = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        questions.append(line)
    return questions


def valid_answer_json(path):
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return False
    if isinstance(payload, list):
        payload = payload[0] if payload else {}
    return isinstance(payload, dict) and bool(payload.get("question"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--vault", required=True)
    parser.add_argument("--questions")
    parser.add_argument("--answers-dir")
    parser.add_argument("--output", required=True)
    parser.add_argument("--cairn-bin", default="cairn")
    parser.add_argument("--nodes", type=int, default=100)
    parser.add_argument("--seed", type=int, default=20261227)
    parser.add_argument("--second-sample-rate", type=float, default=0.2)
    parser.add_argument("--max-node-claims", type=int)
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--continue-on-error", action="store_true")
    parser.add_argument("--force", action="store_true")
    args = parser.parse_args()

    vault = Path(args.vault).expanduser().resolve()
    output = Path(args.output).expanduser().resolve()
    script_dir = Path(__file__).resolve().parent
    bundle_script = script_dir / "eval-audit-bundle.py"
    second_script = script_dir / "eval-audit-second-review.py"
    if not vault.is_dir() or not (vault / "vault.toml").is_file():
        raise SystemExit(f"vault not found or missing vault.toml: {vault}")
    if not bundle_script.is_file() or not second_script.is_file():
        raise SystemExit("audit scripts are missing next to this script")
    if output == vault or vault in output.parents:
        print(f"warning: output is inside the vault: {output}", file=sys.stderr)

    answers_dir = Path(args.answers_dir).expanduser().resolve() if args.answers_dir else output / "answers"
    if not args.answers_dir:
        if not args.questions:
            raise SystemExit("--questions is required unless --answers-dir is supplied")
        questions = read_questions(Path(args.questions).expanduser())
        if not questions:
            raise SystemExit("no questions found")
    else:
        if not answers_dir.is_dir():
            raise SystemExit(f"answers directory not found: {answers_dir}")
        questions = []

    output.mkdir(parents=True, exist_ok=True)
    bundle = output / "bundle"
    logs = output / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    answers_dir.mkdir(parents=True, exist_ok=True)

    warnings = []
    failures = []
    if not args.answers_dir:
        if len(questions) < 30:
            warnings.append(f"질문이 {len(questions)}개입니다. 가이드는 30~50개를 권장합니다.")
        if len(questions) > 50:
            warnings.append(f"질문이 {len(questions)}개입니다. 가이드는 30~50개를 권장합니다.")
        binary = args.cairn_bin
        if shutil.which(binary) is None and not Path(binary).is_file():
            raise SystemExit(f"cairn binary not found: {binary} (pass --cairn-bin)")
        print(f"running {len(questions)} questions against {vault}", file=sys.stderr)
        for index, question in enumerate(questions, start=1):
            stem = f"q{index:03d}"
            answer_path = answers_dir / f"{stem}.json"
            if answer_path.is_file() and valid_answer_json(answer_path) and not args.force:
                print(f"skip existing {answer_path.name}", file=sys.stderr)
                continue
            stderr_path = logs / f"{stem}.err"
            try:
                result = subprocess.run(
                    [binary, "--vault", str(vault), "ask", question, "--json"],
                    capture_output=True,
                    text=True,
                    timeout=args.timeout,
                )
            except subprocess.TimeoutExpired:
                message = f"timeout after {args.timeout}s: {question}"
                failures.append(message)
                stderr_path.write_text(message, encoding="utf-8")
                if not args.continue_on_error:
                    break
                continue
            stderr_path.write_text(result.stderr, encoding="utf-8")
            if result.returncode != 0:
                message = f"exit {result.returncode}: {question}"
                failures.append(message)
                if not args.continue_on_error:
                    break
                continue
            answer_path.write_text(result.stdout, encoding="utf-8")
            if not valid_answer_json(answer_path):
                message = f"invalid JSON answer: {question}"
                failures.append(message)
                if not args.continue_on_error:
                    break
            print(f"answered {stem} ({index}/{len(questions)})", file=sys.stderr)
        if failures and not args.continue_on_error:
            raise SystemExit("ask failed; see logs. Fix and rerun (existing answers are skipped): " + failures[0])

    bundle_manifest_path = output / "logs" / "bundle.stdout"
    bundle_result = subprocess.run(
        [
            sys.executable,
            str(bundle_script),
            "--vault", str(vault),
            "--answers-dir", str(answers_dir),
            "--output", str(bundle),
            "--nodes", str(args.nodes),
            "--seed", str(args.seed),
            *(
                ["--max-node-claims", str(args.max_node_claims)]
                if args.max_node_claims
                else []
            ),
        ],
        capture_output=True,
        text=True,
    )
    bundle_manifest_path.write_text(bundle_result.stdout + bundle_result.stderr, encoding="utf-8")
    if bundle_result.returncode != 0:
        raise SystemExit("bundle creation failed; see " + str(bundle_manifest_path))
    manifest = json.loads((bundle / "manifest.json").read_text(encoding="utf-8"))

    second_result = subprocess.run(
        [
            sys.executable,
            str(second_script),
            "--bundle", str(bundle),
            "--sample-rate", str(args.second_sample_rate),
            "--seed", str(args.seed + 1),
        ],
        capture_output=True,
        text=True,
    )
    (logs / "second-review.stdout").write_text(second_result.stdout + second_result.stderr, encoding="utf-8")
    if second_result.returncode != 0:
        raise SystemExit("second-review creation failed; see logs/second-review.stdout")

    answer_files = len(list(answers_dir.glob("*.json")))
    if answer_files < 30:
        warnings.append(f"답변 JSON이 {answer_files}개입니다. 가이드는 질문 30~50개를 권장합니다.")
    if manifest.get("node_files", 0) < 50:
        warnings.append(f"보관함 노드 파일이 {manifest.get('node_files')}개입니다. 실제 문서 50건 기준을 확인하세요.")

    now = datetime.now(timezone.utc).isoformat()
    guide = f"""# 사람 인용 감사 시작 안내

생성 시각: {now}
감사 번들: `{bundle}`
보관함: `{vault}`
모델/어댑터: `{manifest.get('model')}` / `{manifest.get('primary_adapter')}`
질문 파일/답변 JSON: {len(questions) if questions else answer_files}개 질문, {answer_files}개 답변 JSON

## 주의: 블라인드 유지
감사를 마칠 때까지 `bundle/auto-verification.json`을 열지 마세요. 먼저 `bundle/nodes-audit.csv`, `bundle/answers-audit.csv`, `bundle/gaps-audit.csv`만 보고 채점합니다.

## 1차 감사자 작업
1. `bundle/nodes-audit.csv`의 모든 행에 `review_support`, `review_citation`, `review_language`, `reviewer`, `note`를 채웁니다.
   - `review_support`: `supported` / `partial` / `unsupported` / `contradicted` / `unclear`
   - `review_citation`, `review_language`: `yes` / `partial` / `no`
2. `bundle/answers-audit.csv`의 모든 행을 같은 방식으로 채웁니다.
3. `bundle/gaps-audit.csv`의 각 답변에 `review_gap_precision`(`yes`/`partial`/`no`), `review_missing_gaps`(`none`/`minor`/`major`), `note`를 채웁니다.
4. 채운 뒤 이 명령으로 집계합니다.

```bash
python3 {script_dir / 'eval-audit-summary.py'} --bundle {bundle}
```

## 2차 감사자 작업 (블라인드)
1차 감사 결과와 `auto-verification.json`을 보지 않고 `bundle/second-review.csv`를 채웁니다. 1차 감사자가 채운 CSV와 비교하지 마세요. 2차 감사가 끝난 뒤 요약 스크립트를 다시 실행하면 지지 판정 일치율과 Cohen's kappa가 추가됩니다.

## 생성 파일
- 노드 주장 {manifest.get('node_claim_rows')}행 (노드 {manifest.get('nodes_sampled')}개 표본)
- 답변 문장 {manifest.get('answer_claim_rows')}행
- gaps {manifest.get('gaps_rows')}행
- 2차 재검토 표본: `bundle/second-review.csv`
- 시드 `{manifest.get('seed')}`, 노드별 최대 주장 수 `{manifest.get('max_claims_per_node')}`, commit `{manifest.get('vault_git_commit')}`

## 경고
""" + ("\n".join(f"- {w}" for w in warnings) if warnings else "- 없음") + "\n"
    (output / "REVIEWER-START-HERE.md").write_text(guide, encoding="utf-8")
    run_manifest = {
        "created_at": now,
        "vault": str(vault),
        "answers_dir": str(answers_dir),
        "bundle": str(bundle),
        "questions": len(questions) if questions else None,
        "answer_files": answer_files,
        "failures": failures,
        "warnings": warnings,
        "bundle_manifest": manifest,
    }
    (output / "run-manifest.json").write_text(json.dumps(run_manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps({
        "output": str(output),
        "bundle": str(bundle),
        "start_here": str(output / "REVIEWER-START-HERE.md"),
        "node_claim_rows": manifest.get("node_claim_rows"),
        "answer_claim_rows": manifest.get("answer_claim_rows"),
        "gaps_rows": manifest.get("gaps_rows"),
        "answer_files": answer_files,
        "failures": failures,
        "warnings": warnings,
    }, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
