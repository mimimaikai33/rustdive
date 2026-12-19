#!/usr/bin/env python3
"""Local trace flywheel: turn sanitized planner traces into training files.

The product writes JSONL traces only when `RUSTDIVE_TRACES=/path/to/traces.jsonl`
is set (never by default, never in dry/prefetch runs):

  {"kind":"step","run":...,"goal":...,"step":N,"system":...,"user":...,
   "raw":...,"model":...}
  {"kind":"run","run":...,"goal":...,"stop":...,"ok":true,"steps":[...]}

This script reads one or more trace files, drops secret-shaped strings,
deduplicates, splits deterministically by goal hash (80/20) and writes
`train.jsonl` / `eval.jsonl` (chat-format SFT pairs) plus `stats.json`.
It also imports successful benchmark run results (`browser_bench.py --json`
etc.) as compact preference pairs when a task has both a success and a
failure, which is the local DPO seed set.

Usage:
  python3 bench/trace_flywheel.py --traces ~/traces.jsonl --out bench/.build/flywheel
  python3 bench/trace_flywheel.py --results /tmp/browser_bench_final.json --out bench/.build/flywheel
"""

import argparse
import glob
import hashlib
import json
import os
import re
import sys
from collections import defaultdict

SECRET_PATTERNS = [
    re.compile(r"(?i)\b(?:sk|hf|ghp|xox[baprs])[-_][A-Za-z0-9_-]{12,}\b"),
    re.compile(r"(?i)\bBearer\s+[A-Za-z0-9._~+/-]{16,}=*"),
    re.compile(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b"),
]


def redact(text):
    if not isinstance(text, str):
        return text
    out = text
    out = SECRET_PATTERNS[0].sub("<secret>", out)
    out = SECRET_PATTERNS[1].sub("Bearer <secret>", out)
    out = SECRET_PATTERNS[2].sub("<email>", out)
    return out


def scrub(obj):
    if isinstance(obj, str):
        return redact(obj)
    if isinstance(obj, list):
        return [scrub(x) for x in obj]
    if isinstance(obj, dict):
        return {k: scrub(v) for k, v in obj.items()}
    return obj


def load_jsonl(path):
    records = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                records.append(json.loads(line))
            except ValueError:
                continue
    return records


def split_for(goal):
    digest = hashlib.sha256(goal.encode("utf-8")).hexdigest()
    return "eval" if int(digest[:2], 16) < 51 else "train"


def build_sft(trace_records):
    seen = set()
    pairs = []
    runs = {}
    for rec in trace_records:
        if rec.get("kind") == "run":
            rid = str(rec.get("run", ""))
            if rid:
                runs[rid] = rec
            continue
        if rec.get("kind") != "step":
            continue
        system = str(rec.get("system") or "")
        user = str(rec.get("user") or "")
        raw = str(rec.get("raw") or "").strip()
        goal = str(rec.get("goal") or "")
        if not system or not user or not raw:
            continue
        # Keep only answers that parsed as a JSON step; broken output teaches noise.
        try:
            json.loads(raw[raw.find("{"): raw.rfind("}") + 1])
        except ValueError:
            continue
        key = (user, raw)
        if key in seen:
            continue
        seen.add(key)
        pairs.append(
            {
                "goal": goal,
                "run": str(rec.get("run", "")),
                "step": rec.get("step"),
                "model": rec.get("model"),
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": user},
                    {"role": "assistant", "content": raw},
                ],
            }
        )
    for pair in pairs:
        run_rec = runs.get(pair["run"])
        pair["run_ok"] = bool(run_rec.get("ok")) if run_rec else None
        pair["run_stop"] = run_rec.get("stop") if run_rec else None
    return pairs, runs


def build_preferences(result_paths):
    """Preference pairs from benchmark reports with mixed success per goal."""
    by_goal = defaultdict(lambda: {"good": [], "bad": []})
    for path in result_paths:
        try:
            with open(path, encoding="utf-8") as f:
                report = json.load(f)
        except (OSError, ValueError):
            continue
        for run in report.get("runs", []):
            goal = run.get("goal") or ""
            steps = run.get("step_results") or []
            if not goal or not steps:
                continue
            compact = [
                {
                    "action": s.get("action"),
                    "goal": s.get("goal"),
                    "why": s.get("why"),
                    "result": s.get("result"),
                }
                for s in steps
            ]
            entry = {
                "task_id": run.get("task_id"),
                "model": run.get("model"),
                "oracle_ok": run.get("oracle_ok"),
                "stop": run.get("stop"),
                "goal": goal,
                "steps": compact,
            }
            by_goal[goal]["good" if run.get("oracle_ok") else "bad"].append(entry)
    pairs = []
    for goal, groups in by_goal.items():
        if not groups["good"] or not groups["bad"]:
            continue
        # Pair the first successful and first failed trajectory for the same goal.
        chosen = groups["good"][0]
        rejected = groups["bad"][0]
        pairs.append(
            {
                "goal": goal,
                "prompt": goal,
                "chosen": json.dumps(chosen["steps"], ensure_ascii=False),
                "rejected": json.dumps(rejected["steps"], ensure_ascii=False),
            }
        )
    return pairs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--traces", action="append", default=[], help="trace JSONL file (repeatable)")
    parser.add_argument("--results", action="append", default=[], help="benchmark JSON report (repeatable, glob ok)")
    parser.add_argument("--out", default="bench/.build/flywheel")
    args = parser.parse_args()

    trace_records = []
    for pattern in args.traces:
        for path in sorted(glob.glob(os.path.expanduser(pattern))):
            trace_records.extend(scrub(r) for r in load_jsonl(path))
    result_paths = []
    for pattern in args.results:
        result_paths.extend(sorted(glob.glob(os.path.expanduser(pattern))))

    pairs, runs = build_sft(trace_records)
    prefs = build_preferences(result_paths)

    os.makedirs(args.out, exist_ok=True)
    splits = {"train": [], "eval": []}
    for pair in pairs:
        splits[split_for(pair["goal"])].append(pair)
    for name, rows in splits.items():
        with open(os.path.join(args.out, f"{name}.jsonl"), "w", encoding="utf-8") as f:
            for row in rows:
                f.write(json.dumps(row, ensure_ascii=False) + "\n")
    with open(os.path.join(args.out, "preferences.jsonl"), "w", encoding="utf-8") as f:
        for row in prefs:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")
    stats = {
        "trace_records": len(trace_records),
        "runs": len(runs),
        "sft_pairs": len(pairs),
        "train": len(splits["train"]),
        "eval": len(splits["eval"]),
        "preference_pairs": len(prefs),
        "results_files": result_paths,
        "note": "secret/email-shaped strings redacted; only parseable JSON steps kept",
    }
    with open(os.path.join(args.out, "stats.json"), "w", encoding="utf-8") as f:
        json.dump(stats, f, indent=2)
    print(json.dumps(stats, indent=2))
    if not pairs and not prefs:
        sys.exit("no usable traces or benchmark results found")


if __name__ == "__main__":
    main()
