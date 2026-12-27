#!/usr/bin/env python3
"""Compute simple human-audit rates from filled nodes/answers/gaps CSVs."""
import argparse
import csv
import json
from collections import Counter
from pathlib import Path

SUPPORTED = {"supported"}


def read_rows(path):
    if not Path(path).is_file():
        return []
    with Path(path).open(encoding="utf-8", newline="") as handle:
        return list(csv.DictReader(handle))


def rate(counter, denominator):
    return round(counter.get("supported", 0) / denominator, 4) if denominator else None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bundle", required=True)
    args = parser.parse_args()
    bundle = Path(args.bundle)
    nodes = read_rows(bundle / "nodes-audit.csv")
    answers = read_rows(bundle / "answers-audit.csv")
    gaps = read_rows(bundle / "gaps-audit.csv")
    node_scored = [r for r in nodes if r.get("review_support", "").strip()]
    answer_scored = [r for r in answers if r.get("review_support", "").strip()]
    node_counter = Counter(r["review_support"].strip().lower() for r in node_scored)
    answer_counter = Counter(r["review_support"].strip().lower() for r in answer_scored)
    node_citation = Counter(r.get("review_citation", "").strip().lower() for r in node_scored if r.get("review_citation", "").strip())
    lang = Counter(r.get("review_language", "").strip().lower() for r in node_scored + answer_scored if r.get("review_language", "").strip())
    summary = {
        "node_claims_scored": len(node_scored),
        "node_support_rate": rate(node_counter, len(node_scored)),
        "node_support_breakdown": dict(node_counter),
        "node_citation_yes_rate": round(node_citation.get("yes", 0) / sum(node_citation.values()), 4) if sum(node_citation.values()) else None,
        "answer_claims_scored": len(answer_scored),
        "answer_support_rate": rate(answer_counter, len(answer_scored)),
        "answer_support_breakdown": dict(answer_counter),
        "language_yes_rate": round(lang.get("yes", 0) / sum(lang.values()), 4) if sum(lang.values()) else None,
        "gaps_rows": len(gaps),
    }
    print(json.dumps(summary, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
