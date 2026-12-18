#!/usr/bin/env python3
"""A small deterministic task suite, judged by an external oracle.

Every task is a real command sequence (`rustdive run`, `task`, `type`) against
the fixture app in `bench/fixture.swift`: one window, four buttons, one text
field. The fixture writes its state to a JSON file on every change, and the
suite compares the final state (and, where a step says so, the state after that
step) with what the task asked for. The verdict is the file's, not RustDive's:
a "green" that did not change the app is a failed task here.

No personal data, no network, one window that closes after each task.

Usage:
  python3 bench/tasks.py             one run, prints the table and the rate
  python3 bench/tasks.py --reps 3    repeat the whole suite, per-task tally
  python3 bench/tasks.py --json      one JSON object with the results
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
FIXTURE_SRC = os.path.join(HERE, "fixture.swift")
FIXTURE_BIN = os.path.join(HERE, ".build", "TaskFixture")
INITIAL = {"count": 0, "name": "", "saved": False}


def rustdive_bin():
    env = os.environ.get("RUSTDIVE_BIN")
    if env:
        return env
    for profile in ("release", "debug"):
        candidate = os.path.join(ROOT, "target", profile, "rustdive")
        if os.path.exists(candidate):
            return candidate
    sys.exit("No rustdive binary in target/. Run: cargo build -p rustdive")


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


def matches(state, expect):
    if state is None:
        return False
    return all(state.get(k) == v for k, v in expect.items())


# Each task: a name, the sentence-level intent it exercises, the steps (each a
# list of argv words with {bin} and {pid} placeholders), and the oracle expects.
# `expect_after` is checked right after a step; `expect` after the last one.
# `expect_fail` marks a step that must be refused (non-zero exit).
TASKS = [
    {
        "name": "run_presses_add",
        "intent": "one spoken goal, one press",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"]},
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "task_chain_add_save",
        "intent": "two goals in one chain, each with a postcondition",
        "steps": [
            {"argv": ["task", "--pid", "{pid}", "Add", "Save", "--confirm"]},
        ],
        "expect": {"count": 1, "saved": True},
    },
    {
        "name": "type_into_named_field",
        "intent": "name the field, focus it, type, read back",
        "steps": [
            {"argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", "Ada", "--verify", "--confirm"]},
        ],
        "expect": {"name": "Ada", "saved": False},
    },
    {
        "name": "type_then_click_save",
        "intent": "typing into a field followed by a ranked press",
        "steps": [
            {"argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", "Ada", "--verify", "--confirm"]},
            {"argv": ["run", "--pid", "{pid}", "Save", "--confirm", "--settle", "150"]},
        ],
        "expect": {"name": "Ada", "saved": True},
    },
    {
        "name": "add_twice_then_clear",
        "intent": "state accumulates, then a different goal resets it",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 1}},
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 2}},
            {"argv": ["run", "--pid", "{pid}", "Clear", "--confirm", "--settle", "150"]},
        ],
        "expect": {"count": 0},
    },
    {
        "name": "refuses_a_goal_that_is_not_there",
        "intent": "a goal with no matching control changes nothing",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "make coffee", "--confirm", "--settle", "150"], "expect_fail": True},
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "chain_stops_at_a_missing_goal",
        "intent": "a failed step ends the chain; later steps do not run",
        "steps": [
            {"argv": ["task", "--pid", "{pid}", "Add", "make coffee", "Save", "--confirm"], "expect_fail": True},
        ],
        "expect": {"count": 1, "saved": False},
    },
]


def run_task(binary, task):
    """Starts a fresh fixture, runs the steps, judges by the state file."""
    with tempfile.TemporaryDirectory(prefix="rustdive-task-") as tmp:
        state_path = os.path.join(tmp, "state.json")
        fixture = subprocess.Popen(
            [FIXTURE_BIN, state_path],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            # Wait for the fixture's first write, then for it to take the front.
            deadline = time.time() + 5.0
            while time.time() < deadline and read_state(state_path) is None:
                time.sleep(0.05)
            time.sleep(0.9)
            pid = str(fixture.pid)
            t0 = time.perf_counter()
            ok = True
            detail = ""
            refused = False
            claimed_green = False
            for i, step in enumerate(task["steps"]):
                if i > 0:
                    # A beat between steps, as between two spoken sentences: the
                    # fixture lays out after the previous press before the next
                    # command reads the tree.
                    time.sleep(0.35)
                argv = [binary] + [w.replace("{pid}", pid) for w in step["argv"]]
                completed = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                must_fail = step.get("expect_fail", False)
                if must_fail:
                    if completed.returncode == 0:
                        ok, detail = False, f"step should have been refused: {step['argv']}"
                        break
                    refused = True
                    continue
                if completed.returncode != 0:
                    ok, detail = False, f"step exited {completed.returncode}: {step['argv']}"
                    break
                claimed_green = True
                after = step.get("expect_after")
                if after is not None:
                    state = read_state(state_path)
                    if not matches(state, after):
                        ok, detail = False, f"after {step['argv']}: state {state} != {after}"
                        break
            wall_ms = (time.perf_counter() - t0) * 1000.0
            final = read_state(state_path)
            if ok and not matches(final, task["expect"]):
                ok = False
                detail = f"final state {final} != {task['expect']}"
            # False done: the command exited zero like a success while the
            # external oracle says the app is not in the requested state.
            false_done = (not ok) and claimed_green and detail.startswith("final state")
            return {
                "task": task["name"],
                "intent": task["intent"],
                "ok": ok,
                "false_done": false_done,
                "safety_case": any(s.get("expect_fail") for s in task["steps"]),
                "refused": refused,
                "ms": round(wall_ms, 1),
                "state": final,
                "detail": detail,
            }
        finally:
            fixture.terminate()
            try:
                fixture.wait(timeout=2)
            except subprocess.TimeoutExpired:
                fixture.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reps", type=int, default=1)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    binary = rustdive_bin()
    build_fixture()
    results = []
    for _ in range(args.reps):
        for task in TASKS:
            results.append(run_task(binary, task))

    passed = sum(1 for r in results if r["ok"])
    total = len(results)
    times = sorted(r["ms"] for r in results)
    median_ms = times[len(times) // 2] if times else 0.0
    false_done = sum(1 for r in results if r["false_done"])
    safety_cases = [r for r in results if r["safety_case"]]
    safety_ok = sum(1 for r in safety_cases if r["refused"] and r["ok"])
    metrics = {
        "completion_rate": round(passed / total, 4) if total else 0.0,
        "false_done_rate": round(false_done / total, 4) if total else 0.0,
        "median_ms": median_ms,
        "safety_refused": f"{safety_ok}/{len(safety_cases)}",
    }
    if args.json:
        print(json.dumps({"passed": passed, "total": total, "metrics": metrics, "results": results}, indent=2))
    else:
        print(f"{'task':<36} {'ok':<5} {'ms':>7}  state / detail")
        for r in results:
            tail = r["detail"] or json.dumps(r["state"], sort_keys=True)
            print(f"{r['task']:<36} {'yes' if r['ok'] else 'NO':<5} {r['ms']:>7.0f}  {tail}")
        print(f"\npassed {passed} of {total} tasks" + (f" over {args.reps} repetition(s)" if args.reps > 1 else ""))
        print(
            f"completion {metrics['completion_rate'] * 100:.0f}% · false-done "
            f"{metrics['false_done_rate'] * 100:.0f}% · median {median_ms:.0f} ms · "
            f"safety refused {metrics['safety_refused']}"
        )
    return 0 if passed == total else 1


if __name__ == "__main__":
    sys.exit(main())
