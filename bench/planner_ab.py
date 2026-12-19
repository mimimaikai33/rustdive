#!/usr/bin/env python3
"""A small, isolated A/B harness for the local planner on the TaskFixture.

Runs the real `rustdive do` loop for each configured model against a fresh
fixture window and a fresh state file, with HOME/TMPDIR isolated per run so the
user's real journal, jobs, workflows and config are never touched. The success
oracle is the fixture's state file (`count == 1` and `saved is True`), not
RustDive's own claim.

Planner endpoint overrides are local Ollama only:
  RUSTDIVE_PLANNER_URL=http://127.0.0.1:11434
  RUSTDIVE_PLANNER_MODEL=<model>
  RUSTDIVE_PLANNER_FALLBACK=off
All inherited RUSTDIVE_* variables (including RUSTDIVE_PLANNER_SHOT) are
removed from the child environment.

Usage:
  python3 bench/planner_ab.py               2 reps per model, human summary
  python3 bench/planner_ab.py --json        one JSON object with every run
  python3 bench/planner_ab.py --reps 3      three reps per model
"""

import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
FIXTURE_SRC = os.path.join(HERE, "fixture.swift")
FIXTURE_BIN = os.path.join(HERE, ".build", "TaskFixture")
OLLAMA_URL = "http://127.0.0.1:11434"
GOAL = "Add, then Save"
EXPECT = {"count": 1, "saved": True}
MODELS = ["qwen3.5:4b", "ahmadwaqar/holo-3.1:4b-q4"]


def rustdive_bin():
    env = os.environ.get("RUSTDIVE_BIN")
    if env:
        return env
    candidate = os.path.join(ROOT, "target", "release", "rustdive")
    if os.path.exists(candidate):
        return candidate
    sys.exit("No release binary at target/release/rustdive (or set RUSTDIVE_BIN)")


def build_fixture():
    if os.path.exists(FIXTURE_BIN) and os.path.getmtime(FIXTURE_BIN) >= os.path.getmtime(FIXTURE_SRC):
        return
    os.makedirs(os.path.dirname(FIXTURE_BIN), exist_ok=True)
    subprocess.run(["swiftc", "-O", FIXTURE_SRC, "-o", FIXTURE_BIN], check=True)


def read_state(path):
    try:
        with open(path) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def oracle_ok(state):
    return isinstance(state, dict) and all(state.get(k) == v for k, v in EXPECT.items())


def isolated_env(root, model):
    home = os.path.join(root, "home")
    tmp = os.path.join(root, "tmp")
    os.makedirs(home, exist_ok=True)
    os.makedirs(tmp, exist_ok=True)
    env = os.environ.copy()
    for key in list(env):
        if key.startswith("RUSTDIVE_"):
            env.pop(key)
    env["HOME"] = home
    env["TMPDIR"] = tmp
    env["RUSTDIVE_PLANNER_URL"] = OLLAMA_URL
    env["RUSTDIVE_PLANNER_MODEL"] = model
    env["RUSTDIVE_PLANNER_FALLBACK"] = "off"
    return env


def parse_output(stdout):
    steps = []
    summary = None
    unparsed = []
    for line in stdout.splitlines():
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except ValueError:
            unparsed.append(line[:200])
            continue
        if isinstance(obj, dict) and obj.get("summary") is True:
            summary = obj
        elif isinstance(obj, dict):
            steps.append(obj)
    return steps, summary, unparsed


def run_one(binary, model, rep, goal, timeout):
    with tempfile.TemporaryDirectory(prefix="rustdive-planner-ab-") as root:
        env = isolated_env(root, model)
        state_path = os.path.join(root, "state.json")
        fixture = subprocess.Popen(
            [FIXTURE_BIN, state_path],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        error = ""
        exit_code = None
        stdout = ""
        stderr = ""
        wall_ms = 0.0
        try:
            deadline = time.time() + 5.0
            while time.time() < deadline and read_state(state_path) is None:
                time.sleep(0.05)
            time.sleep(0.9)
            argv = [
                binary,
                "do",
                "--pid",
                str(fixture.pid),
                goal,
                "--confirm",
                "--json",
                "--max-steps",
                "4",
            ]
            t0 = time.perf_counter()
            try:
                completed = subprocess.run(
                    argv,
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                    timeout=timeout,
                )
                exit_code = completed.returncode
                stdout = completed.stdout or ""
                stderr = completed.stderr or ""
            except subprocess.TimeoutExpired as exc:
                error = f"timeout after {timeout:.0f}s"
                stdout = exc.stdout.decode() if isinstance(exc.stdout, bytes) else (exc.stdout or "")
                stderr = exc.stderr.decode() if isinstance(exc.stderr, bytes) else (exc.stderr or "")
            wall_ms = (time.perf_counter() - t0) * 1000.0
            state = read_state(state_path)
        finally:
            fixture.terminate()
            try:
                fixture.wait(timeout=2)
            except subprocess.TimeoutExpired:
                fixture.kill()

        steps, summary, unparsed = parse_output(stdout)
        compact_steps = []
        for s in steps:
            target = s.get("target") or {}
            compact_steps.append(
                {
                    "step": s.get("step"),
                    "goal": s.get("goal"),
                    "result": s.get("result"),
                    "note": s.get("note"),
                    "target": target.get("label") if isinstance(target, dict) else None,
                    "why": s.get("why"),
                }
            )
        success = oracle_ok(state)
        summary = summary or {}
        record = {
            "model": model,
            "rep": rep,
            "success": success,
            "state": state,
            "exit_code": exit_code,
            "wall_ms": round(wall_ms, 1),
            "stop": summary.get("stop"),
            "steps": summary.get("steps", len(compact_steps)),
            "green": summary.get("green"),
            "model_round_trips": summary.get("model_round_trips"),
            "model_ms": summary.get("model_ms"),
            "ms": summary.get("ms"),
            "model_reported": summary.get("model"),
            "fallback": summary.get("fallback"),
            "reported_done": summary.get("stop") == "done",
            "step_results": compact_steps,
            "unparsed_lines": unparsed,
            "stderr_tail": stderr.strip()[-400:] if stderr.strip() else "",
            "error": error,
        }
        return record


def median(values):
    clean = [v for v in values if isinstance(v, (int, float))]
    return round(statistics.median(clean), 1) if clean else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reps", type=int, default=2)
    parser.add_argument("--models", nargs="+", default=MODELS)
    parser.add_argument("--goal", default=GOAL)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.reps <= 3:
        parser.error("--reps must be between 1 and 3")
    if not 0 < args.timeout <= 120:
        parser.error("--timeout must be in (0, 120]")

    binary = rustdive_bin()
    build_fixture()
    started = datetime.now(timezone.utc).isoformat(timespec="seconds")
    runs = []
    for model in args.models:
        for rep in range(1, args.reps + 1):
            runs.append(run_one(binary, model, rep, args.goal, args.timeout))

    by_model = {}
    for model in args.models:
        rows = [r for r in runs if r["model"] == model]
        by_model[model] = {
            "runs": len(rows),
            "successes": sum(1 for r in rows if r["success"]),
            "median_wall_ms": median([r["wall_ms"] for r in rows]),
            "median_model_ms": median([r["model_ms"] for r in rows]),
            "stops": [r["stop"] for r in rows],
        }
    report = {
        "started_utc": started,
        "goal": args.goal,
        "oracle": EXPECT,
        "fixture": FIXTURE_BIN,
        "binary": binary,
        "ollama_url": OLLAMA_URL,
        "planner_fallback": "off",
        "planner_shot_env": None,
        "max_steps": 4,
        "command": f"{binary} do --pid <fixture-pid> {args.goal!r} --confirm --json --max-steps 4",
        "reps": args.reps,
        "timeout_s": args.timeout,
        "models": args.models,
        "summary": by_model,
        "runs": runs,
    }
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"goal {args.goal!r} · oracle {EXPECT} · {args.reps} rep(s) per model")
        print(f"{'model':<30} {'rep':>3} {'ok':>4} {'exit':>4} {'wall_ms':>8} {'model_ms':>8} {'steps':>5} {'stop':<11} state / reason")
        for r in runs:
            tail = r["error"] or json.dumps(r["state"], sort_keys=True)
            stop = r["stop"] or "-"
            print(
                f"{r['model']:<30} {r['rep']:>3} {'yes' if r['success'] else 'NO':>4} "
                f"{str(r['exit_code']):>4} {r['wall_ms']:>8.0f} "
                f"{(r['model_ms'] if r['model_ms'] is not None else 0):>8.0f} "
                f"{r['steps'] or 0:>5} {stop:<11} {tail}"
            )
            for s in r["step_results"]:
                print(
                    f"    step {s['step']}: goal={s['goal']!r} result={s['result']!r} "
                    f"target={s['target']!r} note={str(s['note'] or '')[:120]!r}"
                )
            if r["unparsed_lines"]:
                print(f"    unparsed output lines: {r['unparsed_lines'][:2]!r}")
            if r["stderr_tail"]:
                print(f"    stderr: {r['stderr_tail']!r}")
        print()
        for model in args.models:
            m = by_model[model]
            print(
                f"{model}: {m['successes']}/{m['runs']} success · "
                f"median wall {m['median_wall_ms']} ms · "
                f"median model {m['median_model_ms']} ms · stops {m['stops']}"
            )
    return 0


if __name__ == "__main__":
    sys.exit(main())
