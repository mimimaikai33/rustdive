#!/usr/bin/env python3
"""Bounded Mage-VL-Cowork planner PoC harness.

The adapter profile in `crates/rustdive-cli/src/adapter.rs` selects the "mage"
profile from the planner model label (prompt suffix + tool-action aliases), so
any local OpenAI-compatible server (llama.cpp, Ollama, vLLM) serving a
Mage-VL-Cowork model can be benchmarked against the same TaskFixture goals as
`bench/live_eval.py`. This script never downloads weights; it probes the
endpoint and runs the bounded goals.

Usage:
  python3 bench/mage_poc.py --url http://127.0.0.1:8080 --model Mage-VL-Cowork
  python3 bench/mage_poc.py --url http://127.0.0.1:8080 --model Mage-VL-Cowork \
      --goals add_save,name_save --timeout 120 --json
"""

import argparse
import json
import os
import sys
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)
import live_eval as le  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", default="http://127.0.0.1:8080", help="OpenAI-compatible base URL")
    parser.add_argument("--model", default="Mage-VL-Cowork")
    parser.add_argument("--goals", default="add_save,name_save")
    parser.add_argument("--max-steps", type=int, default=6)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--binary", default="")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    binary = le.rustdive_bin(args.binary)
    le.build_fixture()
    started = datetime.now(timezone.utc).isoformat(timespec="seconds")
    probe = {"url": args.url, "models": None, "model_listed": None, "error": None}
    try:
        models = le.planner_models(args.url)
        names = [m.get("name") for m in models if isinstance(m, dict)]
        probe["models"] = names
        probe["model_listed"] = args.model in names
    except Exception as exc:  # noqa: BLE001
        probe["error"] = str(exc)
    wanted = [g.strip() for g in args.goals.split(",") if g.strip()]
    goals = [g for g in le.GOALS if not wanted or g[0] in wanted]
    if wanted:
        unknown = [g for g in wanted if g not in {x[0] for x in le.GOALS}]
        if unknown:
            parser.error(f"unknown goal id(s): {', '.join(unknown)}")
    result = {
        "started_utc": started,
        "binary": le.file_info(binary),
        "endpoint_url": args.url,
        "model": args.model,
        "adapter_profile": "mage",
        "probe": probe,
        "note": "PoC harness: no weights are downloaded; start a local server serving the model first",
        "runs": [],
    }
    if not probe["error"]:
        for goal_id, goal, oracle in goals:
            run = le.run_one(
                goal_id,
                goal,
                oracle,
                binary,
                args.model,
                1,
                args.max_steps,
                args.timeout,
                args.url,
            )
            result["runs"].append(run)
    result["finished_utc"] = datetime.now(timezone.utc).isoformat(timespec="seconds")
    result["summary"] = {
        r["goal_id"]: {"success": r["success"], "stop": r["stop"], "wall_ms": r["wall_ms"]}
        for r in result["runs"]
    }
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"Mage-VL-Cowork PoC · endpoint {args.url} · model {args.model}")
        print(f"probe: {json.dumps(probe)}")
        for r in result["runs"]:
            print(
                f"  {r['goal_id']:<16} {'yes' if r['success'] else 'NO ':>3} stop={r['stop']} "
                f"steps={r['steps']} wall={r['wall_ms']:.0f}ms state={r['state']}"
            )
        if not result["runs"]:
            print("no runs: endpoint probe failed; start the model server and retry")


if __name__ == "__main__":
    main()
