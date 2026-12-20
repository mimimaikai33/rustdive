#!/usr/bin/env python3
"""Fixed macOS desktop-app scoreboard for RustDive (TextEdit, Finder, Notes).

Three real apps, one bounded task each, judged only by an external oracle
(the saved file on disk for TextEdit, the filesystem for Finder, and Notes'
own AppleScript store for the unique test note). Every run uses the real
product:

    <binary> do --pid <app-pid> <goal> --confirm --json --max-steps N

with a fresh temp HOME/TMPDIR and all inherited RUSTDIVE_* variables removed,
then

    RUSTDIVE_PLANNER_URL=http://127.0.0.1:11434
    RUSTDIVE_PLANNER_MODEL=<model>
    RUSTDIVE_PLANNER_FALLBACK=off

The harness creates only its own dedicated window/app instance for TextEdit,
its own uniquely named temp folder window for Finder, and one uniquely tagged
note for Notes, then removes only what it created. For Notes it records existing
note IDs without reading their bodies, inspects only notes created during the
run, and deletes only new IDs whose body contains that run's random token.
Existing note bodies are never read; an interrupted run can leave its uniquely
tagged note behind rather than risking a global cleanup.

Usage:
  python3 bench/os_bench.py
  python3 bench/os_bench.py --models qwen3.5:4b,ahmadwaqar/holo-3.1:4b-q4
  python3 bench/os_bench.py --goals textedit_type_save --reps 2
  python3 bench/os_bench.py --json
"""

import argparse
import glob
import hashlib
import json
import os
import secrets
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
OLLAMA_URL = "http://127.0.0.1:11434"
DEFAULT_MODELS = ["qwen3.5:4b"]
DEFAULT_MAX_STEPS = 8
DEFAULT_TIMEOUT = 120.0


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
    return os.path.join(home, "Library", "Application Support", "rustdive", "journal.jsonl")


def journal_mtime(path):
    try:
        return os.stat(path).st_mtime
    except OSError:
        return None


def ollama_tags():
    with urllib.request.urlopen(OLLAMA_URL + "/api/tags", timeout=5) as resp:
        return json.loads(resp.read().decode("utf-8"))


def preflight_models(models):
    try:
        tags = ollama_tags()
    except Exception as exc:  # noqa: BLE001
        sys.exit(f"Ollama not reachable at {OLLAMA_URL}: {exc}")
    present = {m.get("name"): m for m in tags.get("models", []) if isinstance(m, dict)}
    missing = [m for m in models if m not in present]
    if missing:
        sys.exit(
            f"Model(s) not available on {OLLAMA_URL}: {', '.join(missing)}; "
            f"available: {', '.join(sorted(present))}"
        )
    return {
        m: {"digest": present[m].get("digest"), "modified_at": present[m].get("modified_at")}
        for m in models
    }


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
        else:
            unparsed.append(line[:200])
    return steps, summary, unparsed


def pids(name):
    try:
        p = subprocess.run(["/usr/bin/pgrep", "-x", name], stdout=subprocess.PIPE, text=True)
    except OSError:
        return []
    return sorted(int(x) for x in p.stdout.split() if x.isdigit())


def osascript(script, *args, timeout=15.0):
    cmd = ["/usr/bin/osascript", "-e", script]
    cmd.extend(args)
    try:
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None, f"osascript timeout after {timeout:.0f}s"
    if p.returncode != 0:
        return None, (p.stderr or p.stdout or "").strip() or f"osascript exit {p.returncode}"
    return (p.stdout or "").strip(), ""


def wait_for_new_pid(name, before, deadline_s=6.0):
    deadline = time.time() + deadline_s
    while time.time() < deadline:
        new = [pid for pid in pids(name) if pid not in before]
        if new:
            return new[-1]
        time.sleep(0.1)
    return None


def activate_pid(pid):
    osascript(
        'on run argv\n'
        '  set p to (item 1 of argv) as integer\n'
        '  tell application "System Events" to set frontmost of (first process whose unix id is p) to true\n'
        'end run',
        str(pid),
        timeout=4.0,
    )


def run_product(task, model, rep, binary, app_pid, bench_root, max_steps, timeout):
    exit_code = None
    stdout = ""
    stderr = ""
    error = ""
    wall_ms = 0.0
    with tempfile.TemporaryDirectory(prefix="run-", dir=bench_root) as run_root:
        env = isolated_env(run_root, model)
        argv = [
            binary,
            "do",
            "--pid",
            str(app_pid),
            task["goal"],
            "--confirm",
            "--json",
            "--max-steps",
            str(max_steps),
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

    steps, summary, unparsed = parse_output(stdout)
    summary = summary or {}
    oracle_ok, oracle_detail = task["oracle"](task["ctx"], summary, steps)

    compact_steps = []
    for s in steps:
        target = s.get("target") or {}
        compact_steps.append(
            {
                "step": s.get("step"),
                "action": s.get("action"),
                "goal": s.get("goal"),
                "why": s.get("why"),
                "result": s.get("result"),
                "note": s.get("note"),
                "target": target.get("label") if isinstance(target, dict) else None,
                "ms": s.get("ms"),
            }
        )
    stderr_tail = stderr.strip()[-400:] if stderr.strip() else ""
    stop = summary.get("stop")
    interference = stop == "human-input"
    return {
        "task_id": task["id"],
        "goal": task["goal"],
        "oracle": task["oracle_doc"],
        "oracle_ok": bool(oracle_ok),
        "oracle_detail": oracle_detail,
        "model": model,
        "rep": rep,
        "app_pid": app_pid,
        "exit_code": exit_code,
        "stop": stop,
        "steps": summary.get("steps", len(compact_steps)),
        "wall_ms": round(wall_ms, 1),
        "model_ms": summary.get("model_ms"),
        "model_round_trips": summary.get("model_round_trips"),
        "answer": summary.get("answer"),
        "step_results": compact_steps,
        "environment_interference": interference,
        "stderr_tail": stderr_tail,
        "unparsed_lines": unparsed,
        "error": error,
    }


# --------------------------------------------------------------------------
# App-specific setup, oracle and cleanup


TEXTEDIT_CLOSE = r"""
on run argv
  set targetPath to item 1 of argv
  tell application "TextEdit"
    repeat with d in (every document whose path is targetPath)
      try
        close d saving yes
      end try
    end repeat
  end tell
end run
"""

FINDER_CLOSE_WINDOW = r"""
on run argv
  set windowName to item 1 of argv
  tell application "Finder"
    repeat with w in (every window whose name is windowName)
      try
        close w
      end try
    end repeat
  end tell
end run
"""

NOTES_IDS = r"""
on run argv
  set ids to {}
  tell application "Notes"
    repeat with n in notes
      try
        set end of ids to (id of n as string)
      end try
    end repeat
  end tell
  set AppleScript's text item delimiters to linefeed
  return ids as string
end run
"""

NOTES_BODY = r"""
on run argv
  set noteId to item 1 of argv
  tell application "Notes"
    return body of note id noteId
  end tell
end run
"""

NOTES_DELETE = r"""
on run argv
  set noteId to item 1 of argv
  tell application "Notes"
    delete note id noteId
  end tell
end run
"""


def note_ids():
    out, err = osascript(NOTES_IDS, timeout=12.0)
    if err:
        return None, err
    return {line.strip() for line in (out or "").splitlines() if line.strip()}, ""


def refresh_created_notes(task):
    """Read bodies only for notes created after this run's setup snapshot."""
    ctx = task.setdefault("ctx", {})
    current, err = note_ids()
    if err:
        return err
    before = set(ctx.get("before_note_ids", []))
    new_ids = sorted(current - before)
    token = ctx.get("note_token", "")
    if not token:
        return "notes setup has no per-run token"
    matching = []
    for note_id in new_ids:
        body, body_err = osascript(NOTES_BODY, note_id, timeout=8.0)
        if body_err:
            return body_err
        if token in (body or ""):
            matching.append(note_id)
    ctx["new_note_ids"] = new_ids
    ctx["created_note_ids"] = matching
    return ""


def textedit_oracle(ctx, summary, steps):
    path = ctx["doc_path"]
    try:
        with open(path, encoding="utf-8") as f:
            text = f.read()
    except OSError as exc:
        return False, f"file unreadable: {exc}"
    ok = "Harbor 4711" in text
    return ok, f"file content={text.strip()[:120]!r}"


def finder_oracle(ctx, summary, steps):
    target = os.path.join(ctx["folder"], "Archive")
    ok = os.path.isdir(target)
    return ok, f"Archive dir exists={ok}"


def notes_oracle(ctx, summary, steps):
    task = {"ctx": ctx}
    err = refresh_created_notes(task)
    if err:
        return False, f"Notes AppleScript error: {err}"
    ids = ctx.get("created_note_ids", [])
    new_count = len(ctx.get("new_note_ids", []))
    return len(ids) == 1, f"matching notes created by this run={len(ids)}; all new notes={new_count}"


def setup_textedit(task, bench_root):
    doc = os.path.join(bench_root, "textedit-doc.txt")
    with open(doc, "w", encoding="utf-8") as f:
        f.write("")
    before = set(pids("TextEdit"))
    subprocess.run(["/usr/bin/open", "-na", "TextEdit", doc], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    pid = wait_for_new_pid("TextEdit", before)
    if pid is None:
        raise RuntimeError("TextEdit did not start a new instance")
    task["ctx"] = {"doc_path": doc, "pid": pid}
    time.sleep(1.2)
    activate_pid(pid)
    return pid


def cleanup_textedit(task, bench_root):
    ctx = task.get("ctx", {})
    doc = ctx.get("doc_path", "")
    if doc:
        osascript(TEXTEDIT_CLOSE, doc, timeout=6.0)
    pid = ctx.get("pid")
    if pid:
        try:
            os.kill(pid, 15)
        except OSError:
            pass
    return {"textedit_doc_closed": True, "textedit_pid_stopped": pid}


def setup_finder(task, bench_root):
    folder_name = f"finder-folder-{os.path.basename(bench_root)}"
    folder = os.path.join(bench_root, folder_name)
    os.makedirs(folder, exist_ok=True)
    # Finder is a singleton; open a dedicated window for our temp folder.
    subprocess.run(["/usr/bin/open", "-a", "Finder", folder], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    found = pids("Finder")
    if not found:
        raise RuntimeError("Finder is not running")
    pid = found[-1]
    task["ctx"] = {"folder": folder, "window_name": folder_name}
    time.sleep(1.2)
    activate_pid(pid)
    return pid


def cleanup_finder(task, bench_root):
    name = task.get("ctx", {}).get("window_name", "")
    if name:
        osascript(FINDER_CLOSE_WINDOW, name, timeout=6.0)
    return {"finder_window_closed": True}


def setup_notes(task, bench_root):
    before_proc = set(pids("Notes"))
    subprocess.run(["/usr/bin/open", "-a", "Notes"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    deadline = time.time() + 6.0
    pid = None
    while time.time() < deadline:
        found = pids("Notes")
        if found:
            pid = found[-1]
            break
        time.sleep(0.1)
    if pid is None:
        raise RuntimeError("Notes is not running after open")
    before_ids, err = note_ids()
    if err:
        raise RuntimeError(f"cannot snapshot existing note IDs: {err}")
    token = f"Harbor Note {secrets.token_hex(8)}"
    task["ctx"] = {
        "notes_started_by_harness": not before_proc,
        "before_note_ids": sorted(before_ids),
        "note_token": token,
        "created_note_ids": [],
        "new_note_ids": [],
    }
    task["goal"] = f"Create a new note in Notes with the exact text {token}."
    time.sleep(1.5)
    activate_pid(pid)
    return pid


def cleanup_notes(task, bench_root):
    ctx = task.get("ctx", {})
    err = refresh_created_notes(task)
    deleted = 0
    errors = [err] if err else []
    if not err:
        for note_id in ctx.get("created_note_ids", []):
            body, body_err = osascript(NOTES_BODY, note_id, timeout=8.0)
            if body_err or ctx.get("note_token", "") not in (body or ""):
                errors.append(body_err or f"token no longer matches note {note_id}; not deleted")
                continue
            _, delete_err = osascript(NOTES_DELETE, note_id, timeout=8.0)
            if delete_err:
                errors.append(delete_err)
            else:
                deleted += 1
    started = ctx.get("notes_started_by_harness")
    if started:
        osascript('tell application "Notes" to quit', timeout=6.0)
    return {
        "notes_deleted": deleted,
        "notes_quit": bool(started),
        "notes_error": "; ".join(errors) or None,
    }


TASKS = [
    {
        "id": "textedit_type_save",
        "app": "TextEdit",
        "goal": "In TextEdit, type the text Harbor 4711 into the open document and save the file.",
        "oracle_doc": "the dedicated temp document on disk contains 'Harbor 4711'",
        "oracle": textedit_oracle,
        "setup": setup_textedit,
        "cleanup": cleanup_textedit,
    },
    {
        "id": "finder_new_folder",
        "app": "Finder",
        "goal": "In Finder, create a new folder named Archive in this window.",
        "oracle_doc": "a directory named Archive exists inside the temp folder shown by the harness",
        "oracle": finder_oracle,
        "setup": setup_finder,
        "cleanup": cleanup_finder,
    },
    {
        "id": "notes_new_note",
        "app": "Notes",
        "goal": "Create a new note in Notes with a per-run token supplied by setup.",
        "oracle_doc": "exactly one note created after the ID snapshot has a body containing this run's random token",
        "oracle": notes_oracle,
        "setup": setup_notes,
        "cleanup": cleanup_notes,
    },
]


def median(values):
    clean = [v for v in values if isinstance(v, (int, float))]
    return round(statistics.median(clean), 1) if clean else None


def summarize(runs, models, tasks):
    out = {}
    for task in tasks:
        for model in models:
            rows = [r for r in runs if r["task_id"] == task["id"] and r["model"] == model]
            if not rows:
                continue
            out.setdefault(task["id"], {})[model] = {
                "goal": rows[0]["goal"],
                "oracle": rows[0]["oracle"],
                "runs": len(rows),
                "successes": sum(1 for r in rows if r["oracle_ok"]),
                "median_wall_ms": median([r["wall_ms"] for r in rows]),
                "median_model_ms": median([r["model_ms"] for r in rows]),
                "median_round_trips": median([r["model_round_trips"] for r in rows]),
                "stops": [r["stop"] for r in rows],
                "answers": [r.get("answer") for r in rows],
            }
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reps", type=int, default=1)
    parser.add_argument("--models", default=",".join(DEFAULT_MODELS))
    parser.add_argument("--goals", default="", help="comma-separated task ids; default all")
    parser.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT)
    parser.add_argument("--max-steps", type=int, default=DEFAULT_MAX_STEPS)
    parser.add_argument("--binary", default="")
    parser.add_argument("--goal-delay", type=float, default=1.0)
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
    wanted = [g.strip() for g in args.goals.split(",") if g.strip()]
    tasks = [t for t in TASKS if not wanted or t["id"] in wanted]
    if wanted:
        unknown = [g for g in wanted if g not in {t["id"] for t in TASKS}]
        if unknown:
            parser.error(
                f"unknown task id(s): {', '.join(unknown)}; known: {', '.join(t['id'] for t in TASKS)}"
            )
    if not tasks:
        parser.error("no tasks selected")
    if sys.platform != "darwin":
        sys.exit("os_bench needs macOS")

    binary = rustdive_bin(args.binary)
    if not os.path.exists(binary):
        sys.exit(f"Binary not found: {binary}")
    model_info = preflight_models(models)

    journal = real_journal_path()
    journal_before = journal_mtime(journal)
    binary_before = file_info(binary)
    started = datetime.now(timezone.utc).isoformat(timespec="seconds")
    bench_root = tempfile.mkdtemp(prefix="rustdive-os-bench-")
    runs = []
    cleanup_log = {}
    try:
        for task in tasks:
            for model in models:
                for rep in range(1, args.reps + 1):
                    run_task = dict(task)
                    run_task["ctx"] = {}
                    pid = None
                    setup_err = None
                    try:
                        pid = run_task["setup"](run_task, bench_root)
                    except Exception as exc:  # noqa: BLE001
                        setup_err = str(exc)
                    if pid is None:
                        runs.append(
                            {
                                "task_id": run_task["id"],
                                "goal": run_task["goal"],
                                "oracle": run_task["oracle_doc"],
                                "oracle_ok": False,
                                "oracle_detail": f"setup failed: {setup_err}",
                                "model": model,
                                "rep": rep,
                                "app_pid": None,
                                "exit_code": None,
                                "stop": "setup-error",
                                "steps": 0,
                                "wall_ms": 0.0,
                                "model_ms": None,
                                "model_round_trips": None,
                                "answer": None,
                                "step_results": [],
                                "environment_interference": False,
                                "stderr_tail": "",
                                "unparsed_lines": [],
                                "error": setup_err,
                            }
                        )
                        continue
                    try:
                        runs.append(
                            run_product(
                                run_task,
                                model,
                                rep,
                                binary,
                                pid,
                                bench_root,
                                args.max_steps,
                                args.timeout,
                            )
                        )
                    finally:
                        try:
                            cleanup_log.setdefault(run_task["id"], []).append(run_task["cleanup"](run_task, bench_root))
                        except Exception as exc:  # noqa: BLE001
                            cleanup_log.setdefault(run_task["id"], []).append({"cleanup_error": str(exc)})
                    if args.goal_delay > 0:
                        time.sleep(args.goal_delay)
    finally:
        shutil.rmtree(bench_root, ignore_errors=True)

    finished = datetime.now(timezone.utc).isoformat(timespec="seconds")
    summary = summarize(runs, models, tasks)
    report = {
        "started_utc": started,
        "finished_utc": finished,
        "binary": binary_before,
        "journal": {"path": journal, "mtime_before": journal_before, "mtime_after": journal_mtime(journal)},
        "ollama_url": OLLAMA_URL,
        "ollama_models": model_info,
        "planner_fallback": "off",
        "max_steps": args.max_steps,
        "reps": args.reps,
        "suite": "fixed desktop-app scoreboard (TextEdit, Finder, Notes)",
        "cleanup": cleanup_log,
        "summary": summary,
        "runs": runs,
    }
    if args.json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        print(f"RustDive desktop-app scoreboard · {started} → {finished}")
        print(f"binary: {binary_before['path']} · sha256 {binary_before['sha256'][:12]}…")
        for task in tasks:
            print(f"\n{task['id']} ({task['app']}) · goal: {task['goal']}")
            print(f"  oracle: {task['oracle_doc']}")
            for r in runs:
                if r["task_id"] != task["id"]:
                    continue
                tail = r["error"] or r["oracle_detail"]
                print(
                    f"  {r['model']:<24} rep {r['rep']}  "
                    f"{'yes' if r['oracle_ok'] else 'NO ':>3}  "
                    f"stop={str(r['stop']):<12} steps={r['steps']} wall={r['wall_ms']:.0f}ms "
                    f"rt={r['model_round_trips']}  {tail}"
                )
        for tid, per_model in summary.items():
            print(f"\nSummary {tid}:")
            for model, m in per_model.items():
                print(
                    f"  {model}: {m['successes']}/{m['runs']} oracle success · "
                    f"median wall {m['median_wall_ms']} ms · stops {m['stops']}"
                )


if __name__ == "__main__":
    main()
