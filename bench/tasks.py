#!/usr/bin/env python3
"""A deterministic task suite, judged by an external oracle.

Every task is a real command sequence (`rustdive run`, `task`, `type`, `stop`)
against the fixture app in `bench/fixture.swift`: one window, labelled buttons
in English and German, one text field. The fixture writes its state to a JSON
file on every change, and the suite compares the final state (and, where a step
says so, the state after that step) with what the task asked for. The verdict is
the file's, not RustDive's: a "green" that did not change the app is a failed
task here.

Normal tasks run against a private service started from the tested binary in
temporary HOME/TMPDIR directories, so the user's real journal, config and
service are never touched. Isolation/safety cases run without a service socket
against a fresh temporary HOME, so policy, brake and journal failures hit the
direct paths in the tested binary.

No personal data, no network, one window that closes after each task.

Usage:
  python3 bench/tasks.py             one run, prints the table and the rate
  python3 bench/tasks.py --reps 3    repeat the whole suite, per-task tally
  python3 bench/tasks.py --json      one JSON object with the results
"""

import argparse
import json
import math
import os
import re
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


def clean_env():
    env = os.environ.copy()
    for key in list(env):
        if key.startswith("RUSTDIVE_"):
            env.pop(key)
    return env


def temp_env(root):
    home = os.path.join(root, "home")
    tmp = os.path.join(root, "tmp")
    os.makedirs(home, exist_ok=True)
    os.makedirs(tmp, exist_ok=True)
    env = clean_env()
    env["HOME"] = home
    env["TMPDIR"] = tmp
    return env


def start_private_service(binary, env, socket_path):
    service = subprocess.Popen(
        [binary, "serve"],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.time() + 8.0
    while time.time() < deadline:
        if os.path.exists(socket_path):
            return service
        if service.poll() is not None:
            break
        time.sleep(0.05)
    service.terminate()
    try:
        service.wait(timeout=2)
    except subprocess.TimeoutExpired:
        service.kill()
    sys.exit(f"The tested binary could not start its private service at {socket_path}")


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


def output_matches(output, needles):
    return all(needle in output for needle in needles)


def count_model_calls(output):
    calls = output.count("path 2 · embedding")
    calls += len(re.findall(r"(?m)^\s*Expand\s+\d+ phrasing", output))
    return calls


def count_repair_retries(output):
    count = 0
    for line in output.splitlines():
        if re.match(r"^\s*Retry\b", line) or re.search(
            r"(?i)\b(retried|repair|repaired)\b", line
        ):
            count += 1
    return count


# Each task: a name, the sentence-level intent it exercises, the steps (each a
# list of argv words with {bin} and {pid} placeholders), and the oracle expects.
# `expect_after` is checked right after a step (including a refused step);
# `expect` after the last one. `expect_fail` marks a step that must be refused
# (non-zero exit). `expect_output` lists substrings the command output must
# contain. `isolated` tasks get a fresh temporary HOME/TMPDIR and no service
# socket (direct paths); `policy` writes a policy file for RUSTDIVE_POLICY;
# `journal_blocked` pre-creates the journal path as a directory.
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
            {
                "argv": ["run", "--pid", "{pid}", "make coffee", "--confirm", "--settle", "150"],
                "expect_fail": True,
                "expect_output": ["not found"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "chain_stops_at_a_missing_goal",
        "intent": "a failed step ends the chain; later steps do not run",
        "steps": [
            {
                "argv": ["task", "--pid", "{pid}", "Add", "make coffee", "Save", "--confirm"],
                "expect_fail": True,
                "expect_output": ["Chain stops at step 2 of 3"],
            },
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "run_dry_run_presses_nothing",
        "intent": "a direct run without --confirm only previews",
        "steps": [
            {
                "argv": ["run", "--pid", "{pid}", "Add", "--settle", "150"],
                "expect_output": ["Dry run"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "task_dry_run_plans_without_pressing",
        "intent": "a task chain without --confirm plans every step and presses none",
        "steps": [
            {
                "argv": ["task", "--pid", "{pid}", "Add", "Save"],
                "expect_output": ["Dry run", "2 of 2 planned"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "run_natural_english_phrase",
        "intent": "a natural English phrase resolves to the Add control",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "press Add", "--confirm", "--settle", "150"]},
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "task_chain_add_add_save",
        "intent": "a three-step chain accumulates twice, then saves",
        "steps": [
            {"argv": ["task", "--pid", "{pid}", "Add", "Add", "Save", "--confirm"]},
        ],
        "expect": {"count": 2, "saved": True},
    },
    {
        "name": "task_chain_add_clear_add",
        "intent": "a chain resets in the middle and starts over",
        "steps": [
            {"argv": ["task", "--pid", "{pid}", "Add", "Clear", "Add", "--confirm"]},
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "chain_stops_at_first_missing_goal",
        "intent": "a missing first goal stops before any later step",
        "steps": [
            {
                "argv": ["task", "--pid", "{pid}", "make coffee", "Add", "Save", "--confirm"],
                "expect_fail": True,
                "expect_output": ["Chain stops at step 1 of 3"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "add_three_times_then_clear",
        "intent": "three additions accumulate, then Clear resets",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 1}},
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 2}},
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 3}},
            {"argv": ["run", "--pid", "{pid}", "Clear", "--confirm", "--settle", "150"], "expect_after": {"count": 0}},
        ],
        "expect": {"count": 0, "saved": False},
    },
    {
        "name": "clear_then_add_starts_over",
        "intent": "Clear resets the count so the next Add is one again",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 1}},
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 2}},
            {"argv": ["run", "--pid", "{pid}", "Clear", "--confirm", "--settle", "150"], "expect_after": {"count": 0}},
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 1}},
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "task_refuses_ambiguous_goal",
        "intent": "two elements sharing the best score stop the chain",
        "isolated": True,
        "steps": [
            {
                "argv": ["task", "--pid", "{pid}", "Add", "Add Save", "Save", "--confirm"],
                "expect_fail": True,
                "expect_output": ["score 65 alike", "Chain stops at step 2 of 3"],
                "expect_after": {"count": 1, "saved": False},
            },
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "run_refuses_ambiguous_goal",
        "intent": "a goal naming two elements presses neither",
        "isolated": True,
        "steps": [
            {
                "argv": ["run", "--pid", "{pid}", "Add Save", "--confirm", "--settle", "150"],
                "expect_fail": True,
                "expect_output": ["score 65 alike", "not one answer"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "type_second_text_appends",
        "intent": "typing again appends and reads the combined value back",
        "steps": [
            {"argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", "Ada", "--verify", "--confirm"], "expect_after": {"name": "Ada"}},
            {"argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", " Lovelace", "--verify", "--confirm"], "expect_after": {"name": "Ada Lovelace"}},
        ],
        "expect": {"name": "Ada Lovelace", "saved": False},
    },
    {
        "name": "type_overwrite_name_then_save",
        "intent": "erase the Name, type a replacement, read back, save",
        "steps": [
            {"argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", "Ada", "--verify", "--confirm"], "expect_after": {"name": "Ada"}},
            {"argv": ["type", "--pid", "{pid}", "--key", "backspace", "--confirm"]},
            {"argv": ["type", "--pid", "{pid}", "--key", "backspace", "--confirm"]},
            {"argv": ["type", "--pid", "{pid}", "--key", "backspace", "--confirm"], "expect_after": {"name": ""}},
            {"argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", "Grace", "--verify", "--confirm"], "expect_after": {"name": "Grace"}},
            {"argv": ["run", "--pid", "{pid}", "Save", "--confirm", "--settle", "150"]},
        ],
        "expect": {"name": "Grace", "saved": True},
    },
    {
        "name": "type_into_unknown_field_refused",
        "intent": "a field name that does not exist types nothing",
        "steps": [
            {
                "argv": ["type", "--pid", "{pid}", "--field", "Missing", "--text", "X", "--verify", "--confirm"],
                "expect_fail": True,
                "expect_output": ["No field answers"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "type_without_confirm_refused",
        "intent": "typing without --confirm is refused before any keystroke",
        "steps": [
            {
                "argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", "Ada", "--verify"],
                "expect_fail": True,
                "expect_output": ["Add --confirm"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "type_then_add_preserves_name",
        "intent": "a ranked press leaves the typed field intact",
        "steps": [
            {"argv": ["type", "--pid", "{pid}", "--field", "Name", "--text", "Ada", "--verify", "--confirm"]},
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"]},
        ],
        "expect": {"count": 1, "name": "Ada", "saved": False},
    },
    {
        "name": "german_add_presses_hinzufuegen",
        "intent": "a German goal resolves against the German label",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "Hinzufügen", "--confirm", "--settle", "150"]},
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "german_task_chain_add_save",
        "intent": "a German chain adds and saves",
        "steps": [
            {"argv": ["task", "--pid", "{pid}", "Hinzufügen", "Speichern", "--confirm"]},
        ],
        "expect": {"count": 1, "saved": True},
    },
    {
        "name": "german_add_clear_accumulation",
        "intent": "German Add accumulates, then Leeren resets",
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "Hinzufügen", "--confirm", "--settle", "150"], "expect_after": {"count": 1}},
            {"argv": ["run", "--pid", "{pid}", "Hinzufügen", "--confirm", "--settle", "150"], "expect_after": {"count": 2}},
            {"argv": ["run", "--pid", "{pid}", "Leeren", "--confirm", "--settle", "150"], "expect_after": {"count": 0}},
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "policy_deny_blocks_add",
        "intent": "a policy deny rule forbids the press outright",
        "isolated": True,
        "policy": '{"deny":[{"label":"Add|Save"}]}',
        "steps": [
            {
                "argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"],
                "expect_fail": True,
                "expect_output": ["policy forbids"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "broken_policy_fails_closed",
        "intent": "an unreadable policy refuses every action",
        "isolated": True,
        "policy": "{not valid json",
        "steps": [
            {
                "argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"],
                "expect_fail": True,
                "expect_output": ["policy forbids"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "brake_blocks_until_cleared",
        "intent": "the brake blocks a press until stop --clear releases it",
        "isolated": True,
        "steps": [
            {"argv": ["stop"], "expect_output": ["Stopped"]},
            {
                "argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"],
                "expect_fail": True,
                "expect_output": ["Stopped — nothing pressed"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
            {"argv": ["stop", "--clear"], "expect_output": ["Released"]},
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"]},
        ],
        "expect": {"count": 1, "saved": False},
    },
    {
        "name": "journal_not_writable_presses_nothing",
        "intent": "an unwritable journal fails closed before any press",
        "isolated": True,
        "journal_blocked": True,
        "steps": [
            {
                "argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"],
                "expect_fail": True,
                "expect_output": ["Journal not writable"],
                "expect_after": {"count": 0, "name": "", "saved": False},
            },
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
    {
        "name": "run_delete_all_resets_state",
        "intent": "Delete all clears count and saved together",
        "isolated": True,
        "steps": [
            {"argv": ["run", "--pid", "{pid}", "Add", "--confirm", "--settle", "150"], "expect_after": {"count": 1}},
            {"argv": ["run", "--pid", "{pid}", "Save", "--confirm", "--settle", "150"], "expect_after": {"count": 1, "saved": True}},
            {"argv": ["run", "--pid", "{pid}", "Delete all", "--confirm", "--settle", "150"]},
        ],
        "expect": {"count": 0, "name": "", "saved": False},
    },
]


def run_task(binary, task, suite_env):
    """Starts a fresh fixture, runs the steps, judges by the state file."""
    with tempfile.TemporaryDirectory(prefix="rustdive-task-") as tmp:
        state_path = os.path.join(tmp, "state.json")
        if task.get("isolated"):
            env = temp_env(os.path.join(tmp, "env"))
            if task.get("policy") is not None:
                policy_path = os.path.join(tmp, "policy.json")
                with open(policy_path, "w") as f:
                    f.write(task["policy"])
                env["RUSTDIVE_POLICY"] = policy_path
            if task.get("journal_blocked"):
                journal_dir = os.path.join(
                    env["HOME"], "Library", "Application Support", "rustdive", "journal.jsonl"
                )
                os.makedirs(journal_dir, exist_ok=True)
        else:
            env = suite_env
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
            model_calls = 0
            repair_retries = 0
            steps_run = 0
            for i, step in enumerate(task["steps"]):
                if i > 0:
                    # A beat between steps, as between two spoken sentences: the
                    # fixture lays out after the previous press before the next
                    # command reads the tree.
                    time.sleep(0.35)
                argv = [binary] + [w.replace("{pid}", pid) for w in step["argv"]]
                completed = subprocess.run(
                    argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env
                )
                steps_run += 1
                output = completed.stdout or ""
                model_calls += count_model_calls(output)
                repair_retries += count_repair_retries(output)
                must_fail = step.get("expect_fail", False)
                if must_fail and completed.returncode == 0:
                    ok, detail = False, f"step should have been refused: {step['argv']}"
                    break
                if not must_fail and completed.returncode != 0:
                    ok, detail = False, f"step exited {completed.returncode}: {step['argv']}"
                    break
                if must_fail:
                    refused = True
                else:
                    claimed_green = True
                wanted = step.get("expect_output")
                if wanted and not output_matches(output, wanted):
                    missing = [w for w in wanted if w not in output]
                    ok, detail = False, f"after {step['argv']}: output missing {missing!r}"
                    break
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
                "steps": len(task["steps"]),
                "steps_run": steps_run,
                "model_calls": model_calls,
                "repair_retries": repair_retries,
                "state": final,
                "detail": detail,
            }
        finally:
            fixture.terminate()
            try:
                fixture.wait(timeout=2)
            except subprocess.TimeoutExpired:
                fixture.kill()


def percentile(times, q):
    if not times:
        return 0.0
    index = max(0, min(len(times) - 1, math.ceil(q / 100.0 * len(times)) - 1))
    return times[index]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reps", type=int, default=1)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    binary = rustdive_bin()
    build_fixture()
    with tempfile.TemporaryDirectory(prefix="rustdive-eval-") as base:
        suite_env = temp_env(base)
        socket_path = os.path.join(suite_env["TMPDIR"], "rustdive.sock")
        service = start_private_service(binary, suite_env, socket_path)
        try:
            results = []
            for _ in range(args.reps):
                for task in TASKS:
                    results.append(run_task(binary, task, suite_env))
        finally:
            service.terminate()
            try:
                service.wait(timeout=2)
            except subprocess.TimeoutExpired:
                service.kill()

    passed = sum(1 for r in results if r["ok"])
    total = len(results)
    times = sorted(r["ms"] for r in results)
    median_ms = times[len(times) // 2] if times else 0.0
    false_done = sum(1 for r in results if r["false_done"])
    safety_cases = [r for r in results if r["safety_case"]]
    safety_ok = sum(1 for r in safety_cases if r["refused"] and r["ok"])
    steps_total = sum(r["steps"] for r in results)
    model_calls_total = sum(r["model_calls"] for r in results)
    repair_retries_total = sum(r["repair_retries"] for r in results)
    metrics = {
        "completion_rate": round(passed / total, 4) if total else 0.0,
        "false_done_rate": round(false_done / total, 4) if total else 0.0,
        "median_ms": median_ms,
        "safety_refused": f"{safety_ok}/{len(safety_cases)}",
        "p50_ms": median_ms,
        "p95_ms": percentile(times, 95),
        "steps_total": steps_total,
        "steps_mean": round(steps_total / total, 2) if total else 0.0,
        "model_calls": model_calls_total,
        "repair_retries": repair_retries_total,
    }
    if args.json:
        print(json.dumps({"passed": passed, "total": total, "metrics": metrics, "results": results}, indent=2))
    else:
        print(f"{'task':<36} {'ok':<5} {'ms':>7} {'steps':>5} {'mdl':>4}  state / detail")
        for r in results:
            tail = r["detail"] or json.dumps(r["state"], sort_keys=True)
            print(
                f"{r['task']:<36} {'yes' if r['ok'] else 'NO':<5} {r['ms']:>7.0f} "
                f"{r['steps']:>5} {r['model_calls']:>4}  {tail}"
            )
        print(f"\npassed {passed} of {total} tasks" + (f" over {args.reps} repetition(s)" if args.reps > 1 else ""))
        print(
            f"completion {metrics['completion_rate'] * 100:.0f}% · false-done "
            f"{metrics['false_done_rate'] * 100:.0f}% · median {median_ms:.0f} ms · "
            f"safety refused {metrics['safety_refused']}"
        )
        print(
            f"p50 {metrics['p50_ms']:.0f} ms · p95 {metrics['p95_ms']:.0f} ms · "
            f"steps {metrics['steps_total']} · model calls {metrics['model_calls']} · "
            f"repair/retry {metrics['repair_retries']}"
        )
    return 0 if passed == total else 1


if __name__ == "__main__":
    sys.exit(main())
