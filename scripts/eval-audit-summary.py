#!/usr/bin/env python3
"""Compute human-audit rates and optional second-reviewer agreement."""
import argparse
import csv
import json
from collections import Counter
from pathlib import Path


def read_rows(path):
    if not path.is_file():
        return []
    with Path(path).open(encoding="utf-8", newline="") as handle:
        return list(csv.DictReader(handle))


def rate(counter, denominator):
    return round(counter.get("supported", 0) / denominator, 4) if denominator else None


def yes_rate(counter):
    total = sum(counter.values())
    return round(counter.get("yes", 0) / total, 4) if total else None


def cohen_kappa(pairs):
    if len(pairs) < 2:
        return None
    labels = sorted({left for left, _ in pairs} | {right for _, right in pairs})
    total = len(pairs)
    observed = sum(1 for left, right in pairs if left == right) / total
    expected = 0.0
    for label in labels:
        p_left = sum(1 for left, _ in pairs if left == label) / total
        p_right = sum(1 for _, right in pairs if right == label) / total
        expected += p_left * p_right
    if expected >= 1.0:
        return None
    return round((observed - expected) / (1.0 - expected), 4)


def label(value):
    return str(value or "").strip().lower()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bundle", required=True)
    args = parser.parse_args()
    bundle = Path(args.bundle)
    nodes = read_rows(bundle / "nodes-audit.csv")
    answers = read_rows(bundle / "answers-audit.csv")
    gaps = read_rows(bundle / "gaps-audit.csv")
    second = read_rows(bundle / "second-review.csv")

    node_scored = [r for r in nodes if label(r.get("review_support"))]
    answer_scored = [r for r in answers if label(r.get("review_support"))]
    node_counter = Counter(label(r.get("review_support")) for r in node_scored)
    answer_counter = Counter(label(r.get("review_support")) for r in answer_scored)
    node_citation = Counter(
        label(r.get("review_citation")) for r in node_scored if label(r.get("review_citation"))
    )
    answer_citation = Counter(
        label(r.get("review_citation")) for r in answer_scored if label(r.get("review_citation"))
    )
    node_language = Counter(
        label(r.get("review_language")) for r in node_scored if label(r.get("review_language"))
    )
    answer_language = Counter(
        label(r.get("review_language")) for r in answer_scored if label(r.get("review_language"))
    )
    language = Counter(
        label(r.get("review_language"))
        for r in node_scored + answer_scored
        if label(r.get("review_language"))
    )

    gaps_precision = Counter(
        label(r.get("review_gap_precision"))
        for r in gaps
        if label(r.get("review_gap_precision"))
    )
    gaps_missing = Counter(
        label(r.get("review_missing_gaps"))
        for r in gaps
        if label(r.get("review_missing_gaps"))
    )

    original = {r.get("sample_id", ""): r for r in nodes + answers if r.get("sample_id")}
    support_pairs = []
    citation_pairs = []
    language_pairs = []
    second_scored_ids = set()
    for row in second:
        sample_id = row.get("sample_id", "")
        second_support = label(row.get("review_support"))
        first = original.get(sample_id)
        if not first or not second_support:
            continue
        first_support = label(first.get("review_support"))
        if not first_support:
            continue
        second_scored_ids.add(sample_id)
        support_pairs.append((first_support, second_support))
        first_citation = label(first.get("review_citation"))
        second_citation = label(row.get("review_citation"))
        if first_citation and second_citation:
            citation_pairs.append((first_citation, second_citation))
        first_language = label(first.get("review_language"))
        second_language = label(row.get("review_language"))
        if first_language and second_language:
            language_pairs.append((first_language, second_language))

    def agreement(pairs):
        if not pairs:
            return None
        return round(sum(1 for left, right in pairs if left == right) / len(pairs), 4)

    summary = {
        "node_claims_scored": len(node_scored),
        "node_support_rate": rate(node_counter, len(node_scored)),
        "node_support_breakdown": dict(node_counter),
        "node_citation_yes_rate": yes_rate(node_citation),
        "node_language_yes_rate": yes_rate(node_language),
        "answer_claims_scored": len(answer_scored),
        "answer_support_rate": rate(answer_counter, len(answer_scored)),
        "answer_support_breakdown": dict(answer_counter),
        "answer_citation_yes_rate": yes_rate(answer_citation),
        "answer_language_yes_rate": yes_rate(answer_language),
        "language_yes_rate": yes_rate(language),
        "gaps_rows": len(gaps),
        "gaps_scored_rows": sum(gaps_precision.values()),
        "gaps_precision_yes_rate": yes_rate(gaps_precision),
        "gaps_missing_scored_rows": sum(gaps_missing.values()),
        "gaps_missing_none_rate": (
            round(gaps_missing.get("none", 0) / sum(gaps_missing.values()), 4)
            if sum(gaps_missing.values())
            else None
        ),
        "second_review": {
            "sampled_rows": len(second),
            "scored_rows": len(second_scored_ids),
            "support_agreement_rate": agreement(support_pairs),
            "support_cohen_kappa": cohen_kappa(support_pairs),
            "citation_agreement_rate": agreement(citation_pairs),
            "language_agreement_rate": agreement(language_pairs),
        },
    }
    print(json.dumps(summary, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
