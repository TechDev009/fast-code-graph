#!/usr/bin/env python3
"""Joins a run split across jobs into one report per repository.

    merge.py <reports.jsonl>    one report per line in, one merged report per line out

A tool asked in parts (`compare.py --shard`) is scored over every function it was asked, its
timings and memory taken as the median of the parts.
"""
import json
import statistics
import sys


def combined(parts):
    """One tool on one repository, from the runs of its parts."""
    whole = [run for run in parts if "raw" in run]
    if len(whole) < len(parts):
        # Scoring only the parts that ran would pick the functions for the tool.
        broken = next(run for run in parts if "raw" not in run)
        return {"tool": broken["tool"], "corpus": broken["corpus"],
                "failed": f"{len(parts) - len(whole)} of {len(parts)} parts failed: {broken.get('failed')}"}
    merged = {key: value for key, value in whole[0].items() if key != "raw"}
    for key in ("cold_index_ms", "warm_index_ms", "init_ms", "peak_memory_mb", "index_disk_mb"):
        values = [run[key] for run in whole if run.get(key) is not None]
        merged[key] = statistics.median(values) if values else None
    for key in ("index_error", "no_references", "unavailable"):
        found = [run[key] for run in whole if run.get(key)]
        if found:
            merged[key] = found[0]
    for name in whole[0]["raw"]["scores"]:
        values = [v for run in whole for v in run["raw"]["scores"][name]]
        merged[f"{name}_score"] = round(100 * sum(values) / len(values), 1) if values else None
    for question in whole[0]["raw"]["samples"]:
        values = [v for run in whole for v in run["raw"]["samples"].get(question, [])]
        merged[f"{question}_ms"] = round(statistics.median(v[0] for v in values), 2)
        merged[f"{question}_tokens"] = round(statistics.median(v[1] for v in values))
    # `compare.settle` blanked these in the parts; the raw scores must not bring them back.
    if merged.get("unavailable"):
        for key in list(merged):
            if key.endswith(("_score", "_ms", "_tokens")) and key not in ("init_ms", "schema_tokens"):
                merged[key] = None
    if merged.get("no_references"):
        merged.update(recall_score=None, precision_score=None, recall_leads_score=None,
                      precision_leads_score=None, callers_ms=None, callers_tokens=None)
    return merged


def merge(reports):
    by_corpus = {}
    for report in reports:
        by_corpus.setdefault(next(iter(report["corpora"])), []).append(report)
    for name, found in by_corpus.items():
        base = dict(max(found, key=lambda r: r["corpora"][name]["symbols"]))
        base.pop("shard", None)
        base["versions"] = {tool: version for report in found for tool, version in report["versions"].items()}
        runs = {}
        for report in found:
            for run in report["runs"]:
                runs.setdefault(run["tool"], []).append(run)
        base["runs"] = [parts[0] if len(parts) == 1 and "raw" not in parts[0] else combined(parts)
                        for parts in runs.values()]
        if any("shard" in report for report in found):
            base["corpora"] = {name: dict(base["corpora"][name], symbols=max(
                base["corpora"][name]["symbols"],
                sum(r["corpora"][name]["symbols"] for r in found if "shard" in r)))}
        yield base


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with open(sys.argv[1]) as lines:
        for report in merge([json.loads(line) for line in lines if line.strip()]):
            print(json.dumps(report))
