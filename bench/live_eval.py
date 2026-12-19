#!/usr/bin/env python3
"""Live local-planner evaluation across several fixture goals.

For each (goal, model, rep) the real `rustdive do` loop runs against a fresh
`bench/.build/TaskFixture` window, a fresh temp state file, and a fresh
isolated HOME/TMPDIR per run, so the user's real journal, jobs, workflows and
config are untouched. Success is judged only from the fixture's state file
(external oracle: the listed keys must equal the oracle values), never from
RustDive's own stop reason or exit code.

Planner endpoint overrides are local Ollama only:
  RUSTDIVE_PLANNER_URL=http://127.0.0.1:11434
  RUSTDIVE_PLANNER_MODEL=<model>
  RUSTDIVE_PLANNER_FALLBACK=off
Every inherited RUSTDIVE_* variable (including RUSTDIVE_PLANNER_SHOT) is
removed from the child environment.

Usage:
  python3 bench/live_eval.py                     1 rep per goal, qwen3.5:4b
  python3 bench/live_eval.py --json              one JSON object with all runs
  python3 bench/live_eval.py --reps 2 --models qwen3.5:4b,ahmadwaqar/holo-3.1:4b-q4
  python3 bench/live_eval.py --goals add_save     filter goals by id
"""

import argparse
import hashlib
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
FIXTURE_SRC = os.path.join(HERE, "fixture.swift")
FIXTURE_BIN = os.path.join(HERE, ".build", "TaskFixture")
OLLAMA_URL = "http://127.0.0.1:11434"
DEFAULT_MODELS = ["qwen3.5:4b"]
DEFAULT_MAX_STEPS = 6
DEFAULT_TIMEOUT = 120.0

# (id, goal, oracle) — subsets of the state-file schema
# {"count": int, "name": str, "saved": bool}. An oracle passes when every key
# it lists equals the final state file value; keys it omits are unconstrained
# and reported as-is.
GOALS = [
    ("add_save", "Add, then Save", {"count": 1, "saved": True}),
    ("add_twice_save", "Add, then Add, then Save", {"count": 2, "saved": True}),
    ("name_save", "Set the name to Ada, then Save", {"name": "Ada", "saved": True}),
    ("german_add_save", "Hinzufügen, dann Speichern", {"count": 1, "saved": True}),
    (
        "reset_save",
        "Add, then Save, then Delete all, then Save",
        {"count": 0, "saved": True},
    ),
]


def rustdive_bin(explicit):
    if explicit:
        return os.path.abspath(explicit)
    env = os.environ.get("RUSTDIVE_BIN")
    if env:
        return os.path.abspath(env)
    candidate = os.path.join(ROOT, "target", "release", "rustdive")
    if os.path.exists(candidate):
        return candidate
    sys.exit("No release binary at target/release/rustdive (or pass --binary / set RUSTDIVE_BIN)")


def build_fixture():
    if os.path.exists(FIXTURE_BIN) and os.path.getmtime(FIXTURE_BIN) >= os.path.getmtime(FIXTURE_SRC):
        return
    os.makedirs(os.path.dirname(FIXTURE_BIN), exist_ok=True)
    subprocess.run(["swiftc", "-O", FIXTURE_SRC, "-o", FIXTURE_BIN], check=True)


def file_info(path):
    st = os.stat(path)
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            digest.update(chunk)
    return {
        "path": path,
        "mtime": st.st_mtime,
        "mtime_utc": datetime.fromtimestamp(st.st_mtime, timezone.utc).isoformat(timespec="seconds"),
        "sha256": digest.hexdigest(),
    }


def real_journal_path():
    home = os.environ.get("HOME", os.path.expanduser("~"))
    if sys.platform == "darwin":
        return os.path.join(home, "Library", "Application Support", "rustdive", "journal.jsonl")
    return os.path.join(home, ".local", "share", "rustdive", "journal.jsonl")


def journal_mtime(path):
    try:
        return os.stat(path).st_mtime
    except OSError:
        return None


def planner_models(url):
    try:
        req = urllib.request.Request(url.rstrip("/") + "/api/tags", method="GET")
        with urllib.request.urlopen(req, timeout=5) as resp:
            return json.loads(resp.read().decode("utf-8")).get("models", [])
    except Exception:
        req = urllib.request.Request(url.rstrip("/") + "/v1/models", method="GET")
        with urllib.request.urlopen(req, timeout=5) as resp:
            data = json.loads(resp.read().decode("utf-8")).get("data", [])
            return [{"name": m.get("id"), "digest": None, "modified_at": None} for m in data if isinstance(m, dict)]


def preflight(models, url):
    try:
        tags = {"models": planner_models(url)}
    except Exception as exc:  # noqa: BLE001 - report any connection failure precisely
        sys.exit(f"Planner endpoint not reachable at {url}: {exc}")
    present = {m.get("name"): m for m in tags.get("models", []) if isinstance(m, dict)}
    missing = [m for m in models if m not in present]
    if missing:
        sys.exit(
            f"Model(s) not available on {url}: {', '.join(missing)}; "
            f"available: {', '.join(sorted(present))}"
        )
    return {m: {"digest": present[m].get("digest"), "modified_at": present[m].get("modified_at")} for m in models}


def read_state(path):
    try:
        with open(path) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def oracle_ok(state, oracle):
    if not isinstance(state, dict):
        return False
    return all(state.get(k) == v for k, v in oracle.items())


def isolated_env(root, model, url):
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
    env["RUSTDIVE_PLANNER_URL"] = url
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
        else:
            unparsed.append(line[:200])
    return steps, summary, unparsed


def run_one(goal_id, goal, oracle, binary, model, rep, max_steps, timeout, url):
    with tempfile.TemporaryDirectory(prefix="rustdive-live-eval-") as root:
        env = isolated_env(root, model, url)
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
        argv = [
            binary,
            "do",
            "--pid",
            str(fixture.pid),
            goal,
            "--confirm",
            "--json",
            "--max-steps",
            str(max_steps),
        ]
        try:
            deadline = time.time() + 8.0
            while time.time() < deadline and read_state(state_path) is None:
                time.sleep(0.05)
            time.sleep(0.9)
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
                fixture.wait(timeout=2)

        steps, summary, unparsed = parse_output(stdout)
        compact_steps = []
        for s in steps:
            target = s.get("target") or {}
            compact_steps.append(
                {
                    "step": s.get("step"),
                    "action": s.get("action"),
                    "goal": s.get("goal"),
                    "result": s.get("result"),
                    "note": s.get("note"),
                    "target": target.get("label") if isinstance(target, dict) else None,
                    "why": s.get("why"),
                }
            )
        summary = summary or {}
        record = {
            "goal_id": goal_id,
            "goal": goal,
            "oracle": oracle,
            "model": model,
            "rep": rep,
            "success": oracle_ok(state, oracle),
            "state": state,
            "exit_code": exit_code,
            "stop": summary.get("stop"),
            "steps": summary.get("steps", len(compact_steps)),
            "wall_ms": round(wall_ms, 1),
            "model_ms": summary.get("model_ms"),
            "model_round_trips": summary.get("model_round_trips"),
            "reported_done": summary.get("stop") == "done",
            "model_reported": summary.get("model"),
            "fallback": summary.get("fallback"),
            "step_results": compact_steps,
            "stderr_tail": stderr.strip()[-400:] if stderr.strip() else "",
            "unparsed_lines": unparsed,
            "error": error,
        }
        return record


def median(values):
    clean = [v for v in values if isinstance(v, (int, float))]
    return round(statistics.median(clean), 1) if clean else None


def summarize(runs, models, goals):
    out = {}
    for goal_id, goal, oracle in goals:
        for model in models:
            rows = [r for r in runs if r["goal_id"] == goal_id and r["model"] == model]
            if not rows:
                continue
            out.setdefault(goal_id, {})[model] = {
                "goal": goal,
                "oracle": oracle,
                "runs": len(rows),
                "successes": sum(1 for r in rows if r["success"]),
                "median_wall_ms": median([r["wall_ms"] for r in rows]),
                "median_model_ms": median([r["model_ms"] for r in rows]),
                "stops": [r["stop"] for r in rows],
            }
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reps", type=int, default=1)
    parser.add_argument("--models", default=",".join(DEFAULT_MODELS))
    parser.add_argument("--goals", default="", help="comma-separated goal ids; default all")
    parser.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT)
    parser.add_argument("--max-steps", type=int, default=DEFAULT_MAX_STEPS)
    parser.add_argument("--binary", default="", help="rustdive binary (default target/release/rustdive)")
    parser.add_argument("--goal-delay", type=float, default=1.0, help="seconds between runs")
    parser.add_argument("--planner-url", default=OLLAMA_URL, help="planner endpoint base URL (default local Ollama)")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.reps <= 5:
        parser.error("--reps must be between 1 and 5")
    if not 0 < args.timeout <= 600:
        parser.error("--timeout must be in (0, 600]")
    if args.max_steps < 1:
        parser.error("--max-steps must be >= 1")

    models = [m.strip() for m in args.models.split(",") if m.strip()]
    if not models:
        parser.error("--models is empty")
    wanted = [g for g in args.goals.split(",") if g.strip()]
    goals = [g for g in GOALS if not wanted or g[0] in wanted]
    if wanted:
        unknown = [g for g in wanted if g not in {x[0] for x in GOALS}]
        if unknown:
            parser.error(f"unknown goal id(s): {', '.join(unknown)}; known: {', '.join(x[0] for x in GOALS)}")

    binary = rustdive_bin(args.binary)
    build_fixture()
    if not os.path.exists(binary):
        sys.exit(f"Binary not found: {binary}")
    model_info = preflight(models, args.planner_url)

    journal = real_journal_path()
    journal_before = journal_mtime(journal)
    binary_before = file_info(binary)
    started = datetime.now(timezone.utc).isoformat(timespec="seconds")

    runs = []
    for goal_id, goal, oracle in goals:
        for model in models:
            for rep in range(1, args.reps + 1):
                runs.append(run_one(goal_id, goal, oracle, binary, model, rep, args.max_steps, args.timeout, args.planner_url))
                if args.goal_delay > 0:
                    time.sleep(args.goal_delay)

    finished = datetime.now(timezone.utc).isoformat(timespec="seconds")
    journal_after = journal_mtime(journal)
    binary_after = file_info(binary)
    summary = summarize(runs, models, goals)
    report = {
        "started_utc": started,
        "finished_utc": finished,
        "binary": binary_before,
        "binary_unchanged_during_run": binary_before["sha256"] == binary_after["sha256"],
        "fixture": file_info(FIXTURE_BIN),
        "planner_url": args.planner_url,
        "ollama_url": OLLAMA_URL,
        "ollama_models": model_info,
        "planner_fallback": "off",
        "planner_shot_env": None,
        "max_steps": args.max_steps,
        "command": f"{binary} do --pid <fixture-pid> <goal> --confirm --json --max-steps {args.max_steps}",
        "reps": args.reps,
        "timeout_s": args.timeout,
        "models": models,
        "journal_path": journal,
        "journal_mtime_before": journal_before,
        "journal_mtime_after": journal_after,
        "journal_mtime_unchanged": journal_before == journal_after,
        "summary": summary,
        "runs": runs,
    }
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(
            f"binary {binary_before['path']} mtime {binary_before['mtime_utc']} "
            f"sha256 {binary_before['sha256'][:16]}…"
        )
        print(f"started {started} · {args.reps} rep(s) · max-steps {args.max_steps} · timeout {args.timeout:.0f}s")
        for goal_id, goal, oracle in goals:
            print(f"\n=== goal {goal_id}: {goal!r} · oracle {json.dumps(oracle, sort_keys=True)}")
            print(
                f"{'model':<30} {'rep':>3} {'ok':>4} {'exit':>4} {'wall_ms':>8} {'model_ms':>8} "
                f"{'rt':>3} {'steps':>5} {'stop':<11} final state / reason"
            )
            for r in runs:
                if r["goal_id"] != goal_id:
                    continue
                tail = r["error"] or json.dumps(r["state"], sort_keys=True)
                stop = r["stop"] or "-"
                rt = r["model_round_trips"]
                print(
                    f"{r['model']:<30} {r['rep']:>3} {'yes' if r['success'] else 'NO':>4} "
                    f"{str(r['exit_code']):>4} {r['wall_ms']:>8.0f} "
                    f"{(r['model_ms'] if r['model_ms'] is not None else 0):>8.0f} "
                    f"{(rt if rt is not None else 0):>3} {r['steps'] or 0:>5} {stop:<11} {tail}"
                )
                for s in r["step_results"]:
                    print(
                        f"    step {s['step']}: action={s['action']!r} goal={s['goal']!r} "
                        f"result={s['result']!r} target={s['target']!r} note={str(s['note'] or '')[:120]!r}"
                    )
                if r["unparsed_lines"]:
                    print(f"    unparsed output lines: {r['unparsed_lines'][:2]!r}")
                if r["stderr_tail"]:
                    print(f"    stderr: {r['stderr_tail']!r}")
        print("\n--- summary")
        for goal_id, per_model in summary.items():
            for model, m in per_model.items():
                print(
                    f"{goal_id} · {model}: {m['successes']}/{m['runs']} oracle success · "
                    f"median wall {m['median_wall_ms']} ms · median model {m['median_model_ms']} ms · "
                    f"stops {m['stops']}"
                )
        print(
            f"\nreal journal {journal}: mtime before {journal_before} after {journal_after} "
            f"unchanged={journal_before == journal_after}"
        )
        if not report["binary_unchanged_during_run"]:
            print(f"WARNING: binary changed during the run ({binary_before['sha256'][:16]} -> {binary_after['sha256'][:16]})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
