#!/usr/bin/env python3
"""Create a blinded 20% second-review sample from an audit bundle."""
import argparse
import csv
import json
import math
import random
from pathlib import Path


def read_rows(path):
    if not path.is_file():
        return []
    with path.open(encoding="utf-8", newline="") as handle:
        return list(csv.DictReader(handle))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bundle", required=True)
    parser.add_argument("--output")
    parser.add_argument("--sample-rate", type=float, default=0.2)
    parser.add_argument("--seed", type=int, default=20261228)
    args = parser.parse_args()
    bundle = Path(args.bundle)
    output = Path(args.output) if args.output else bundle / "second-review.csv"
    rows = []
    for path, item_type in [
        (bundle / "nodes-audit.csv", "node"),
        (bundle / "answers-audit.csv", "answer"),
    ]:
        for row in read_rows(path):
            if not row.get("sample_id") or not row.get("claim"):
                continue
            rows.append(
                {
                    "sample_id": row["sample_id"],
                    "item_type": item_type,
                    "title_or_question": row.get("title") or row.get("question", ""),
                    "claim": row.get("claim", ""),
                    "citations": row.get("citations", ""),
                    "review_support": "",
                    "review_citation": "",
                    "review_language": "",
                    "reviewer": "",
                    "note": "",
                }
            )
    random.Random(args.seed).shuffle(rows)
    count = max(1, math.ceil(len(rows) * args.sample_rate)) if rows else 0
    sample = rows[:count]
    fieldnames = [
        "sample_id", "item_type", "title_or_question", "claim", "citations",
        "review_support", "review_citation", "review_language", "reviewer", "note",
    ]
    with output.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fieldnames)
        writer.writeheader()
        writer.writerows(sample)
    manifest = {
        "total_rows": len(rows),
        "second_review_rows": len(sample),
        "sample_rate": args.sample_rate,
        "seed": args.seed,
        "output": str(output),
    }
    print(json.dumps(manifest, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
