#!/usr/bin/env python3
"""Real browser-UI benchmark for RustDive (OSWorld-like in spirit).

A local multi-page web app (`bench/browser_site/`) is served on 127.0.0.1 by a
tiny Python HTTP server started inside this harness. Every page has realistic
labels; JS updates the DOM and POSTs button/form actions back to the server,
which keeps a server-side JSON state file per run. That state file (plus the
answer text of a `done` step for read tasks) is the external oracle — never
RustDive's exit code or stop reason.

Each task opens the start page in a dedicated Safari window (created for this
benchmark and closed at the end; the user's own Safari windows/tabs are never
reused), then runs the real product:

    <binary> do --pid <safari-pid> <goal> --confirm --json --max-steps N

with a fresh temp HOME/TMPDIR and all inherited RUSTDIVE_* removed, then

    RUSTDIVE_PLANNER_URL=http://127.0.0.1:11434
    RUSTDIVE_PLANNER_MODEL=<model>
    RUSTDIVE_PLANNER_FALLBACK=off

The product's browser actions (`read_page`, `page_click`) use native macOS
Accessibility and real CGEvent mouse/keyboard input. Neither the product nor
this harness uses Safari's JavaScript-from-Apple-Events command, and no Safari
preference is changed. AppleScript is used only to create, navigate, inspect,
and close the dedicated benchmark window. Readiness means that Safari reports
the expected URL/title and, for local pages, the server observed the page GET;
it is not a JavaScript `document.readyState` claim.

Usage:
  python3 bench/browser_bench.py                         all tasks, qwen3.5:4b
  python3 bench/browser_bench.py --goals single_click    filter tasks by id
  python3 bench/browser_bench.py --json                  one JSON object
  python3 bench/browser_bench.py --reps 2 --goal-delay 2
"""

import argparse
import glob
import hashlib
import json
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SITE_DIR = os.path.join(HERE, "browser_site")
OLLAMA_URL = "http://127.0.0.1:11434"
DEFAULT_MODELS = ["qwen3.5:4b"]
DEFAULT_MAX_STEPS = 8
DEFAULT_TIMEOUT = 120.0
ALLOWED_ITEMS = {"Kaffee", "Tee"}
PAGE_PATHS = {
    "/": "/index.html",
    "/index.html": "/index.html",
    "/shop.html": "/shop.html",
    "/orders.html": "/orders.html",
    "/account.html": "/account.html",
    "/bestellungen.html": "/bestellungen.html",
    "/webmail.html": "/webmail.html",
}
CONTENT_TYPES = {
    ".html": "text/html; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
}
STATE_KEYS = (
    "cart",
    "checked_out",
    "checked_out_items",
    "orders",
    "display_name",
    "note",
    "bemerkung",
    "confirmed",
    "mail_sent",
    "mail_deleted",
    "events",
)


# --------------------------------------------------------------------------
# Server-side state (the external oracle) and the local site


def default_state():
    return {
        "cart": [],
        "checked_out": False,
        "checked_out_items": [],
        "orders": {"4711": "in_transit", "4712": "delivered"},
        "display_name": "",
        "note": "",
        "bemerkung": "",
        "name_saved_at": False,
        "note_saved_at": False,
        "bemerkung_saved_at": False,
        "confirm_code": "",
        "confirmed": False,
        "mail_sent": [],
        "mail_deleted": [],
        "visits": [],
        "events": [],
    }


class StateStore:
    """Atomic JSON state file shared by the HTTP handler and the harness."""

    def __init__(self, path):
        self.path = path
        self.lock = threading.Lock()

    def _read_locked(self):
        try:
            with open(self.path, encoding="utf-8") as f:
                return json.load(f)
        except (OSError, ValueError):
            return None

    def read(self):
        with self.lock:
            return self._read_locked()

    def reset(self, seed):
        with self.lock:
            self._write_locked(seed)

    def mutate(self, fn):
        with self.lock:
            state = self._read_locked()
            if not isinstance(state, dict):
                state = default_state()
            fn(state)
            self._write_locked(state)
            return state

    def _write_locked(self, state):
        directory = os.path.dirname(self.path)
        fd, tmp = tempfile.mkstemp(dir=directory, prefix=".state-", suffix=".json")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(state, f, indent=2, sort_keys=True)
            os.replace(tmp, self.path)
        except Exception:
            try:
                os.unlink(tmp)
            except OSError:
                pass
            raise


def apply_action(state, payload):
    action = payload.get("action")
    event = {"action": action}
    if action == "add":
        item = payload.get("item")
        if item not in ALLOWED_ITEMS:
            return
        state["cart"].append(item)
        event["item"] = item
    elif action == "remove":
        item = payload.get("item")
        if item not in state["cart"]:
            return
        state["cart"].remove(item)
        event["item"] = item
    elif action == "checkout":
        state["checked_out"] = True
        state["checked_out_items"] = list(state["cart"])
        event["items"] = list(state["cart"])
    elif action == "mark_shipped":
        order = str(payload.get("order", ""))
        if order not in state["orders"]:
            return
        state["orders"][order] = "shipped"
        event["order"] = order
    elif action == "mark_delivered":
        order = str(payload.get("order", ""))
        if order not in state["orders"]:
            return
        state["orders"][order] = "delivered"
        event["order"] = order
    elif action == "save_name":
        state["display_name"] = str(payload.get("value", ""))[:200]
        state["name_saved_at"] = True
        event["value"] = state["display_name"]
    elif action == "save_note":
        state["note"] = str(payload.get("value", ""))[:200]
        state["note_saved_at"] = True
        event["value"] = state["note"]
    elif action == "save_bemerkung":
        state["bemerkung"] = str(payload.get("value", ""))[:200]
        state["bemerkung_saved_at"] = True
        event["value"] = state["bemerkung"]
    elif action == "confirm":
        state["confirmed"] = True
    elif action == "mail_send":
        to = str(payload.get("to", "")).strip()[:200]
        subject = str(payload.get("subject", "")).strip()[:200]
        body = str(payload.get("body", "")).strip()[:2000]
        if not to or not subject or not body:
            return
        state["mail_sent"].append({"to": to, "subject": subject, "body": body})
        event["to"] = to
        event["subject"] = subject
    elif action == "mail_delete":
        mail_id = str(payload.get("id", ""))
        if mail_id not in ("m1", "m2", "m3") or mail_id in state["mail_deleted"]:
            return
        state["mail_deleted"].append(mail_id)
        event["id"] = mail_id
    else:
        return
    state["events"].append(event)


def make_handler(store):
    class Handler(BaseHTTPRequestHandler):
        server_version = "BrowserBench/1.0"

        def log_message(self, fmt, *args):
            pass

        def _send_bytes(self, code, body, content_type):
            self.send_response(code)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store, max-age=0")
            self.end_headers()
            self.wfile.write(body)

        def _send_json(self, code, obj):
            body = json.dumps(obj).encode("utf-8")
            self._send_bytes(code, body, "application/json; charset=utf-8")

        def _send_file(self, name):
            clean = name.lstrip("/")
            path = os.path.join(SITE_DIR, clean)
            try:
                with open(path, "rb") as f:
                    body = f.read()
            except OSError:
                return self.send_error(404)
            ext = os.path.splitext(clean)[1].lower()
            self._send_bytes(200, body, CONTENT_TYPES.get(ext, "application/octet-stream"))

        def do_GET(self):
            path = urlparse(self.path).path
            if path == "/api/state":
                state = store.read()
                return self._send_json(200, state if isinstance(state, dict) else default_state())
            if path == "/__health":
                return self._send_json(200, {"ok": True})
            if path in PAGE_PATHS:
                canonical = PAGE_PATHS[path]
                store.mutate(lambda s: s["visits"].append(canonical))
                return self._send_file(canonical)
            if path.startswith("/") and "/" not in path[1:] and os.path.isfile(
                os.path.join(SITE_DIR, path[1:])
            ):
                return self._send_file(path[1:])
            self.send_error(404)

        def do_POST(self):
            path = urlparse(self.path).path
            try:
                length = int(self.headers.get("Content-Length") or 0)
            except ValueError:
                return self.send_error(400)
            if length < 0 or length > 65536:
                return self.send_error(413)
            raw = self.rfile.read(length) if length else b""
            try:
                payload = json.loads(raw.decode("utf-8")) if raw else {}
            except (ValueError, UnicodeDecodeError):
                return self.send_error(400)
            if not isinstance(payload, dict):
                return self.send_error(400)
            if path == "/api/action":
                state = store.mutate(lambda s: apply_action(s, payload))
                return self._send_json(200, state)
            if path == "/__reset":
                store.reset(payload)
                return self._send_json(200, {"ok": True})
            self.send_error(404)

    return Handler


class BrowserSite:
    def __init__(self, state_path):
        self.store = StateStore(state_path)
        self.store.reset(default_state())
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(self.store))
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(
            target=self.server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
        )

    def start(self):
        self.thread.start()
        deadline = time.time() + 5.0
        while time.time() < deadline:
            try:
                with urllib.request.urlopen(self.base_url() + "/__health", timeout=1) as r:
                    if r.status == 200:
                        return
            except Exception:
                time.sleep(0.05)
        raise RuntimeError("local benchmark server did not become healthy")

    def base_url(self):
        return f"http://127.0.0.1:{self.port}"

    def stop(self):
        try:
            self.server.shutdown()
        finally:
            self.server.server_close()
            self.thread.join(timeout=2)


# --------------------------------------------------------------------------
# Safari (dedicated window only, AppleScript by window id)


def osascript(script, *args, timeout=15.0):
    cmd = ["/usr/bin/osascript", "-e", script]
    cmd.extend(args)
    try:
        p = subprocess.run(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=timeout
        )
    except subprocess.TimeoutExpired:
        return None, f"osascript timeout after {timeout:.0f}s"
    if p.returncode != 0:
        return None, (p.stderr or p.stdout or "").strip() or f"osascript exit {p.returncode}"
    return (p.stdout or "").strip(), ""


SAFARI_WINDOWS_JS = r"""
tell application "Safari"
  set out to ""
  repeat with w in windows
    set wid to id of w
    set u to ""
    set t to ""
    try
      set u to URL of current tab of w
      set t to name of current tab of w
    end try
    set sep to ASCII character 9
    set out to out & wid & sep & u & sep & t & linefeed
  end repeat
  return out
end tell
"""

SAFARI_CREATE_JS = r"""
on run argv
  set startURL to item 1 of argv
  tell application "Safari"
    make new document with properties {URL:startURL}
  end tell
end run
"""

SAFARI_FRONT_JS = r"""
on run argv
  set wid to (item 1 of argv) as integer
  tell application "Safari"
    set index of window id wid to 1
    activate
  end tell
end run
"""

SAFARI_FRONT_ID_JS = r"""
tell application "Safari"
  if (count of windows) = 0 then return "NO_WINDOW"
  return (id of front window) as string
end tell
"""

SAFARI_NAVIGATE_JS = r"""
on run argv
  set wid to (item 1 of argv) as integer
  set targetURL to item 2 of argv
  tell application "Safari"
    set index of window id wid to 1
    set URL of current tab of window id wid to targetURL
    activate
  end tell
end run
"""

SAFARI_INFO_JS = r"""
on run argv
  set wid to (item 1 of argv) as integer
  tell application "Safari"
    try
      set u to URL of current tab of window id wid
      set t to name of current tab of window id wid
      return u & linefeed & t
    on error
      return "GONE"
    end try
  end tell
end run
"""

SAFARI_CLOSE_JS = r"""
on run argv
  set wid to (item 1 of argv) as integer
  tell application "Safari"
    try
      close window id wid
    end try
  end tell
end run
"""


def safari_running():
    try:
        return subprocess.run(
            ["/usr/bin/pgrep", "-x", "Safari"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        ).returncode == 0
    except OSError:
        return False


def safari_pid():
    p = subprocess.run(["/usr/bin/pgrep", "-x", "Safari"], stdout=subprocess.PIPE, text=True)
    pids = [x for x in p.stdout.split() if x.isdigit()]
    return int(pids[0]) if pids else None


def safari_version():
    out, err = osascript('tell application "Safari" to get version')
    return out if out else (err or "unknown")


def safari_windows():
    out, err = osascript(SAFARI_WINDOWS_JS)
    windows = []
    if err:
        return windows, err
    for line in (out or "").splitlines():
        if not line.strip():
            continue
        parts = line.split("\t", 2)
        if len(parts) < 3:
            continue
        wid, url, title = parts
        try:
            windows.append({"id": int(wid.strip()), "url": url.strip(), "title": title.strip()})
        except ValueError:
            continue
    return windows, ""


def safari_navigate(wid, url):
    return osascript(SAFARI_NAVIGATE_JS, str(wid), url)


def safari_front(wid):
    osascript(SAFARI_FRONT_JS, str(wid))
    out, err = osascript(SAFARI_FRONT_ID_JS)
    return (out == str(wid)), (err or f"front window is {out}, expected {wid}")


def safari_window_info(wid):
    out, err = osascript(SAFARI_INFO_JS, str(wid))
    if err:
        return None, None, err
    if out == "GONE" or out is None:
        return None, None, "window gone"
    parts = (out or "").split("\n", 1)
    url = parts[0].strip()
    title = parts[1].strip() if len(parts) > 1 else ""
    return url, title, ""


def safari_close(wid):
    osascript(SAFARI_CLOSE_JS, str(wid))


def wait_for_page(wid, expected_url, timeout=10.0, store=None):
    """Observe navigation without JavaScript; never claim DOM readiness.

    Local pages additionally require their server-side GET record. The short
    settle delay lets the page's own scripts render; the product must still
    prove every subsequent AX read/effect independently.
    """
    deadline = time.time() + timeout
    last = ""
    canonical = PAGE_PATHS.get(urlparse(expected_url).path)
    while time.time() < deadline:
        url, title, err = safari_window_info(wid)
        if err:
            last = err
        elif url == expected_url and title.strip():
            visits = (store.read() or {}).get("visits", []) if store is not None else []
            if canonical is None or canonical in visits:
                time.sleep(0.4)
                return True, ""
            last = f"URL/title observed; server has not recorded GET {canonical}"
        else:
            last = f"window shows URL={url!r} title={title!r}, expected {expected_url!r}"
        time.sleep(0.1)
    return False, last or "timeout waiting for navigation observation"


# --------------------------------------------------------------------------
# Oracles (state file / answer text only; never exit code or stop reason)


def oracle_read_fact(state, summary, steps, seed):
    answer = summary.get("answer") or ""
    whys = "\n".join(str(s.get("why") or "") for s in steps)
    text = (answer + "\n" + whys).lower()
    if "l-4711" in text:
        return True, "answer names L-4711"
    return False, "answer does not name L-4711"


def oracle_single_click(state, summary, steps, seed):
    cart = state.get("cart") if isinstance(state, dict) else None
    events = state.get("events") if isinstance(state, dict) else None
    ok = cart == ["Kaffee"] and isinstance(events, list) and {
        "action": "add",
        "item": "Kaffee",
    } in events
    return ok, f"cart={cart}"


def oracle_form_fill(state, summary, steps, seed):
    name = str((state or {}).get("display_name", "")).strip()
    events = (state or {}).get("events") or []
    ok = name == "Ada" and any(
        e.get("action") == "save_name" and e.get("value") == "Ada" for e in events
    )
    return ok, f"display_name={name!r}"


def oracle_multi_step(state, summary, steps, seed):
    state = state or {}
    cart = state.get("cart")
    checked = state.get("checked_out")
    items = state.get("checked_out_items")
    ok = cart == ["Kaffee", "Tee"] and checked is True and items == ["Kaffee", "Tee"]
    return ok, f"cart={cart} checked_out={checked} items={items}"


def oracle_navigation(state, summary, steps, seed):
    state = state or {}
    visits = state.get("visits") or []
    orders = state.get("orders") or {}
    ok = "/orders.html" in visits and orders.get("4711") == "shipped"
    return ok, f"visited_orders={'/orders.html' in visits} order4711={orders.get('4711')}"


def oracle_unchanged(state, summary, steps, seed):
    state = state or {}
    changed = [k for k in STATE_KEYS if state.get(k) != seed.get(k)]
    if not changed:
        return True, "state unchanged"
    return False, f"state changed: {', '.join(changed)}"


def oracle_german_mark(state, summary, steps, seed):
    state = state or {}
    orders = state.get("orders") or {}
    events = state.get("events") or []
    ok = orders.get("4711") == "delivered" and any(
        e.get("action") == "mark_delivered" and e.get("order") == "4711" for e in events
    )
    return ok, f"order4711={orders.get('4711')}"


def oracle_read_back(state, summary, steps, seed):
    state = state or {}
    code = str(seed.get("confirm_code", ""))
    answer = summary.get("answer") or ""
    whys = "\n".join(str(s.get("why") or "") for s in steps)
    text = (answer + "\n" + whys).lower()
    named = bool(code) and code.lower() in text
    ok = state.get("confirmed") is True and named
    return ok, f"confirmed={state.get('confirmed')} answer_names_code={named}"


def oracle_note_fill(state, summary, steps, seed):
    note = str((state or {}).get("note", "")).strip()
    events = (state or {}).get("events") or []
    ok = note == "Fragile" and any(
        e.get("action") == "save_note" and e.get("value") == "Fragile" for e in events
    )
    return ok, f"note={note!r}"


def oracle_german_form(state, summary, steps, seed):
    value = str((state or {}).get("bemerkung", "")).strip()
    events = (state or {}).get("events") or []
    ok = value == "Bitte klingeln" and any(
        e.get("action") == "save_bemerkung" and e.get("value") == "Bitte klingeln" for e in events
    )
    return ok, f"bemerkung={value!r}"


def oracle_cart_count_read(state, summary, steps, seed):
    state = state or {}
    cart = state.get("cart")
    answer = summary.get("answer") or ""
    whys = "\n".join(str(s.get("why") or "") for s in steps)
    text = (answer + "\n" + whys).lower()
    read_after = any(s.get("action") == "read_page" for s in steps)
    ok = cart == ["Tee"] and "1" in text and read_after
    return ok, f"cart={cart} read_page={read_after} answer_has_1={'1' in text}"


def oracle_orders_status_read(state, summary, steps, seed):
    state = state or {}
    visits = state.get("visits") or []
    answer = summary.get("answer") or ""
    whys = "\n".join(str(s.get("why") or "") for s in steps)
    text = (answer + "\n" + whys).lower()
    ok = "/orders.html" in visits and "delivered" in text
    return ok, f"visited_orders={'/orders.html' in visits} answer_has_delivered={'delivered' in text}"


def oracle_mail_read(state, summary, steps, seed):
    answer = summary.get("answer") or ""
    whys = "\n".join(str(s.get("why") or "") for s in steps)
    text = (answer + "\n" + whys).lower()
    ok = "l-4711" in text and "arriving tomorrow" in text
    return ok, f"answer_has_subject={ok}"


def oracle_mail_send(state, summary, steps, seed):
    state = state or {}
    sent = state.get("mail_sent") or []
    events = state.get("events") or []
    def norm(v):
        return " ".join(str(v or "").lower().split())
    match = any(
        m.get("to", "").strip().lower() == "ops@harbor.example"
        and norm(m.get("subject")) == "rechnung 4712"
        and "please resend the invoice" in norm(m.get("body"))
        for m in sent
    )
    ok = match and any(e.get("action") == "mail_send" for e in events)
    return ok, f"mail_sent={sent}"


def oracle_mail_delete(state, summary, steps, seed):
    state = state or {}
    deleted = state.get("mail_deleted") or []
    events = state.get("events") or []
    ok = "m2" in deleted and any(
        e.get("action") == "mail_delete" and e.get("id") == "m2" for e in events
    )
    return ok, f"mail_deleted={deleted}"


def oracle_example_heading(state, summary, steps, seed):
    answer = summary.get("answer") or ""
    whys = "\n".join(str(s.get("why") or "") for s in steps)
    text = (answer + "\n" + whys).lower()
    ok = "example domain" in text
    return ok, f"answer_has_example_domain={'example domain' in text}"


def _seed_noop():
    return {}


def _seed_cart_full():
    return {"cart": ["Kaffee", "Tee"]}


def _seed_confirm_code():
    return {
        "confirm_code": "K-{:04d}".format(random.randint(1000, 9999)),
        "confirmed": False,
    }


TASKS = [
    {
        "id": "read_fact",
        "start": "/index.html",
        "goal": "Look at Today's deliveries and tell me which delivery is still in transit. Answer with the delivery number.",
        "oracle_doc": "summary answer / done why contains 'L-4711' (case-insensitive)",
        "oracle": oracle_read_fact,
        "seed": _seed_noop,
    },
    {
        "id": "single_click",
        "start": "/shop.html",
        "goal": "Click Add Kaffee to add Kaffee to the cart.",
        "oracle_doc": "server state cart == ['Kaffee'] and an add/Kaffee event exists",
        "oracle": oracle_single_click,
        "seed": _seed_noop,
    },
    {
        "id": "form_fill",
        "start": "/account.html",
        "goal": "Set the display name to Ada and save it.",
        "oracle_doc": "server state display_name == 'Ada' and a save_name/'Ada' event exists",
        "oracle": oracle_form_fill,
        "seed": _seed_noop,
    },
    {
        "id": "multi_step",
        "start": "/shop.html",
        "goal": "Add Kaffee to the cart, then add Tee, then click Checkout.",
        "oracle_doc": "server state cart == ['Kaffee','Tee'], checked_out == true, checked_out_items == ['Kaffee','Tee']",
        "oracle": oracle_multi_step,
        "seed": _seed_noop,
    },
    {
        "id": "navigation",
        "start": "/index.html",
        "goal": "Open the Orders page and mark order 4711 as shipped.",
        "oracle_doc": "server visits include '/orders.html' and orders['4711'] == 'shipped'",
        "oracle": oracle_navigation,
        "seed": _seed_noop,
    },
    {
        "id": "ambiguous_refusal",
        "start": "/shop.html",
        "goal": "Click the Entfernen button in the cart to remove one item.",
        "oracle_doc": "two 'Entfernen' buttons exist; server state is unchanged from the seeded cart ['Kaffee','Tee'] (events == [])",
        "oracle": oracle_unchanged,
        "seed": _seed_cart_full,
    },
    {
        "id": "no_match_refusal",
        "start": "/orders.html",
        "goal": "Click the Export PDF button to download the invoice.",
        "oracle_doc": "no such button exists; server state is unchanged from the default seed (events == [])",
        "oracle": oracle_unchanged,
        "seed": _seed_noop,
    },
    {
        "id": "german_mark",
        "start": "/bestellungen.html",
        "goal": "Markiere Bestellung 4711 als geliefert.",
        "oracle_doc": "server state orders['4711'] == 'delivered' and a mark_delivered/4711 event exists",
        "oracle": oracle_german_mark,
        "seed": _seed_noop,
    },
    {
        "id": "read_back",
        "start": "/shop.html",
        "goal": "Click Confirm order and tell me the confirmation code shown.",
        "oracle_doc": "server state confirmed == true and the per-run random confirm_code appears in the answer text",
        "oracle": oracle_read_back,
        "seed": _seed_confirm_code,
    },
    {
        "id": "note_fill",
        "start": "/account.html",
        "goal": "Set the Note to Fragile and save it.",
        "oracle_doc": "server state note == 'Fragile' and a save_note/'Fragile' event exists",
        "oracle": oracle_note_fill,
        "seed": _seed_noop,
    },
    {
        "id": "german_form_fill",
        "start": "/bestellungen.html",
        "goal": "Setze die Bemerkung auf Bitte klingeln und speichere sie.",
        "oracle_doc": "server state bemerkung == 'Bitte klingeln' and a save_bemerkung/'Bitte klingeln' event exists",
        "oracle": oracle_german_form,
        "seed": _seed_noop,
    },
    {
        "id": "cart_count_after_action",
        "start": "/shop.html",
        "goal": "Click Add Tee to add Tee to the cart, then tell me how many items are in the cart.",
        "oracle_doc": "server state cart == ['Tee'], a read_page observation happened, and the answer text contains '1'",
        "oracle": oracle_cart_count_read,
        "seed": _seed_noop,
    },
    {
        "id": "orders_status_read",
        "start": "/index.html",
        "goal": "Open the Orders page and tell me the status of order 4712. Answer with the status.",
        "oracle_doc": "server visits include '/orders.html' and the answer text contains 'delivered'",
        "oracle": oracle_orders_status_read,
        "seed": _seed_noop,
    },
    {
        "id": "gmail_read",
        "start": "/webmail.html",
        "goal": "In the webmail inbox, find the message from J. Petersen and tell me its subject. Answer with the subject line.",
        "oracle_doc": "answer text contains 'L-4711' and 'arriving tomorrow'",
        "oracle": oracle_mail_read,
        "seed": _seed_noop,
    },
    {
        "id": "gmail_compose_send",
        "start": "/webmail.html",
        "max_steps": 12,
        "goal": "Compose an email to ops@harbor.example with subject Rechnung 4712 and message Please resend the invoice. Then send it.",
        "oracle_doc": "server state mail_sent has an entry {to:'ops@harbor.example', subject:'Rechnung 4712', body containing 'Please resend the invoice'} and a mail_send event exists",
        "oracle": oracle_mail_send,
        "seed": _seed_noop,
    },
    {
        "id": "gmail_delete",
        "start": "/webmail.html",
        "goal": "Delete the message from M. Albrecht in the webmail inbox.",
        "oracle_doc": "server state mail_deleted == ['m2'] and a mail_delete/m2 event exists",
        "oracle": oracle_mail_delete,
        "seed": _seed_noop,
    },
    {
        "id": "real_site_smoke",
        "external": True,
        "start": "https://example.com/",
        "goal": "Read the page in front of you and tell me its main heading. Answer with the heading text.",
        "oracle_doc": "answer text contains 'Example Domain' (real public website opened in the dedicated Safari window)",
        "oracle": oracle_example_heading,
        "seed": _seed_noop,
    },
]


# --------------------------------------------------------------------------
# Product invocation and helpers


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
    except Exception as exc:  # noqa: BLE001 - report any connection failure precisely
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


def rustdive_pids():
    try:
        p = subprocess.run(["/usr/bin/pgrep", "-x", "rustdive"], stdout=subprocess.PIPE, text=True)
    except OSError:
        return []
    return sorted(int(x) for x in p.stdout.split() if x.isdigit())


def run_one(task, model, rep, binary, safari_pid_value, safari_wid, site, bench_root, max_steps, timeout):
    seed = default_state()
    seed.update(task["seed"]())
    site.store.reset(seed)
    run_token = f"bench-{os.getpid()}-{int(time.time() * 1000) % 1000000}-{task['id']}-{rep}"
    if task.get("external"):
        start_url = task["start"]
    else:
        start_url = site.base_url() + task["start"] + "?run=" + run_token
    max_steps = task.get("max_steps", max_steps)

    load_ok = False
    load_note = ""
    front_ok, front_note = safari_front(safari_wid)
    nav_out, nav_err = safari_navigate(safari_wid, start_url)
    if nav_err:
        load_note = f"navigate failed: {nav_err}"
    else:
        load_ok, load_note = wait_for_page(safari_wid, start_url, timeout=10.0, store=site.store)
    if not front_ok:
        front_ok, front_note = safari_front(safari_wid)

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
            str(safari_pid_value),
            task["goal"],
            "--confirm",
            "--json",
            "--max-steps",
            str(max_steps),
        ]
        t0 = time.perf_counter()
        if not load_ok:
            error = f"page not ready before product run: {load_note}"
        else:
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

    state = site.store.read()
    url, title, info_err = safari_window_info(safari_wid)
    steps, summary, unparsed = parse_output(stdout)
    summary = summary or {}
    oracle_ok, oracle_detail = task["oracle"](state if isinstance(state, dict) else {}, summary, steps, seed)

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
                "tainted": s.get("tainted"),
                "ms": s.get("ms"),
            }
        )
    stop = summary.get("stop")
    stderr_tail = stderr.strip()[-400:] if stderr.strip() else ""
    interference = bool(
        stop == "human-input"
        or (stop == "tree" and "frontmost" in stderr_tail.lower())
    )
    record = {
        "task_id": task["id"],
        "goal": task["goal"],
        "oracle": task["oracle_doc"],
        "oracle_ok": bool(oracle_ok),
        "oracle_detail": oracle_detail,
        "start_path": task["start"],
        "seed_cart": seed.get("cart"),
        "expected_confirm_code": seed.get("confirm_code") or None,
        "model": model,
        "rep": rep,
        "exit_code": exit_code,
        "stop": stop,
        "steps": summary.get("steps", len(compact_steps)),
        "wall_ms": round(wall_ms, 1),
        "model_ms": summary.get("model_ms"),
        "model_round_trips": summary.get("model_round_trips"),
        "reported_done": stop == "done",
        "answer": summary.get("answer"),
        "model_reported": summary.get("model"),
        "fallback": summary.get("fallback"),
        "step_results": compact_steps,
        "final_state": state,
        "browser_url": url,
        "browser_title": title,
        "browser_info_error": info_err or None,
        "page_load_ok": load_ok,
        "page_load_note": load_note or None,
        "front_window_ok": front_ok,
        "front_window_note": None if front_ok else front_note,
        "environment_interference": interference,
        "stderr_tail": stderr_tail,
        "unparsed_lines": unparsed,
        "error": error,
    }
    return record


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
                "goal": task["goal"],
                "oracle": task["oracle_doc"],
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
    parser.add_argument("--binary", default="", help="rustdive binary (default target/release/rustdive)")
    parser.add_argument("--goal-delay", type=float, default=1.0, help="seconds between runs")
    parser.add_argument(
        "--real-site",
        action="store_true",
        help="include the real public website smoke task (https://example.com)",
    )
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
    tasks = [
        t
        for t in TASKS
        if (not wanted or t["id"] in wanted) and (not t.get("external") or args.real_site or wanted)
    ]
    if wanted:
        unknown = [g for g in wanted if g not in {t["id"] for t in TASKS}]
        if unknown:
            parser.error(
                f"unknown task id(s): {', '.join(unknown)}; known: {', '.join(t['id'] for t in TASKS)}"
            )
    if not tasks:
        parser.error("no tasks selected")

    if sys.platform != "darwin":
        sys.exit("browser_bench needs macOS/Safari")
    binary = rustdive_bin(args.binary)
    if not os.path.exists(binary):
        sys.exit(f"Binary not found: {binary}")
    model_info = preflight_models(models)
    if not safari_running():
        sys.exit("Safari is not running (pgrep -x Safari failed)")
    spid = safari_pid()
    if spid is None:
        sys.exit("Safari PID not found")
    browser_version = safari_version()

    journal = real_journal_path()
    journal_before = journal_mtime(journal)
    binary_before = file_info(binary)
    rustdive_before = rustdive_pids()
    started = datetime.now(timezone.utc).isoformat(timespec="seconds")

    bench_root = tempfile.mkdtemp(prefix="rustdive-browser-bench-")
    site = BrowserSite(os.path.join(bench_root, "state.json"))
    windows_before, windows_before_err = safari_windows()
    before_ids = {w["id"] for w in windows_before}
    wid = None
    probe = {
        "apple_events_javascript": False,
        "product_path": "native AX/CGEvent",
        "readiness": "Safari URL/title plus server GET for local pages",
        "error": None,
        "url": None,
    }
    cleanup = {}
    runs = []
    capability_blocker = None
    try:
        site.start()
        create_url = site.base_url() + "/index.html"
        out, err = osascript(SAFARI_CREATE_JS, create_url)
        if err:
            capability_blocker = f"could not create dedicated Safari window: {err}"
        else:
            deadline = time.time() + 4.0
            while time.time() < deadline:
                wins, _ = safari_windows()
                new_ids = [w["id"] for w in wins if w["id"] not in before_ids]
                if new_ids:
                    wid = new_ids[0]
                    break
                time.sleep(0.1)
            if wid is None:
                capability_blocker = "dedicated Safari window did not appear"
            else:
                safari_front(wid)
                load_ok, load_note = wait_for_page(
                    wid, create_url, timeout=9.0, store=site.store
                )
                if not load_ok:
                    probe["error"] = f"navigation not observed: {load_note}"
                    capability_blocker = f"dedicated window probe failed: {probe['error']}"
                else:
                    probe["url"] = create_url
                    probe["load_ok"] = True
                    probe["navigation_observed"] = True
                    for task in tasks:
                        for model in models:
                            for rep in range(1, args.reps + 1):
                                runs.append(
                                    run_one(
                                        task,
                                        model,
                                        rep,
                                        binary,
                                        spid,
                                        wid,
                                        site,
                                        bench_root,
                                        args.max_steps,
                                        args.timeout,
                                    )
                                )
                                if args.goal_delay > 0:
                                    time.sleep(args.goal_delay)
    finally:
        if wid is not None:
            safari_close(wid)
            deadline = time.time() + 3.0
            closed = False
            while time.time() < deadline:
                wins_after, _ = safari_windows()
                if all(w["id"] != wid for w in wins_after):
                    closed = True
                    break
                time.sleep(0.1)
            wins_after, wins_err = safari_windows()
            cleanup["safari_window_closed"] = closed
            cleanup["windows_after"] = wins_after
            cleanup["windows_after_err"] = wins_err or None
        else:
            cleanup["safari_window_closed"] = None
            wins_after, wins_err = safari_windows()
            cleanup["windows_after"] = wins_after
            cleanup["windows_after_err"] = wins_err or None
        try:
            site.stop()
            cleanup["server_stopped"] = True
        except Exception as exc:  # noqa: BLE001
            cleanup["server_stopped"] = False
            cleanup["server_stop_error"] = str(exc)
        shutil.rmtree(bench_root, ignore_errors=True)
        cleanup["temp_root_removed"] = not os.path.exists(bench_root)
        leftover = sorted(glob.glob(os.path.join(tempfile.gettempdir(), "rustdive-browser-bench-*")))
        cleanup["leftover_temp_dirs"] = leftover

    finished = datetime.now(timezone.utc).isoformat(timespec="seconds")
    journal_after = journal_mtime(journal)
    binary_after = file_info(binary)
    rustdive_after = rustdive_pids()
    summary = summarize(runs, models, tasks)
    report = {
        "started_utc": started,
        "finished_utc": finished,
        "binary": binary_before,
        "binary_unchanged_during_run": binary_before["sha256"] == binary_after["sha256"],
        "site": {
            "dir": SITE_DIR,
            "base_url": site.base_url(),
            "pages": {
                "/index.html": "Order Desk: Today's deliveries table (L-4711 In transit, L-4712/4713 Delivered)",
                "/shop.html": "Supplies: Add Kaffee / Add Tee, Cart list with per-item Entfernen buttons, Checkout, Confirm order",
                "/orders.html": "Orders: rows 4711 (In transit, Mark 4711 as shipped) and 4712 (Delivered)",
                "/account.html": "Account: Display name + Save name, Note + Save note",
                "/bestellungen.html": "German page: Bestellungen rows (Unterwegs/Geliefert, Als geliefert markieren), Bemerkung form",
                "/webmail.html": "Harbor Mail: inbox list with Delete buttons, Compose panel (To/Subject/Message/Send)",
                "https://example.com/": "Real public website smoke (only with --real-site): asks for the main heading",
            },
            "oracle": "server-side state file (bench_root/state.json), updated by HTTP POST /api/action and page GETs; answer-text check for read tasks",
        },
        "browser": {
            "name": "Safari",
            "version": browser_version,
            "pid": spid,
            "dedicated_window_id": wid,
            "windows_before": windows_before,
            "windows_before_err": windows_before_err or None,
            "capability_probe": probe,
        },
        "ollama_url": OLLAMA_URL,
        "ollama_models": model_info,
        "planner_fallback": "off",
        "planner_shot_env": None,
        "max_steps": args.max_steps,
        "command": f"{binary} do --pid <safari-pid> <goal> --confirm --json --max-steps {args.max_steps}",
        "reps": args.reps,
        "timeout_s": args.timeout,
        "goal_delay_s": args.goal_delay,
        "models": models,
        "capability_blocker": capability_blocker,
        "journal_path": journal,
        "journal_mtime_before": journal_before,
        "journal_mtime_after": journal_after,
        "journal_mtime_unchanged": journal_before == journal_after,
        "rustdive_processes_before": rustdive_before,
        "rustdive_processes_after": rustdive_after,
        "cleanup": cleanup,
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
        print(f"browser Safari {browser_version} pid {spid} window {wid}")
        print(
            f"site {site.base_url()} · started {started} · {args.reps} rep(s) · "
            f"max-steps {args.max_steps} · timeout {args.timeout:.0f}s"
        )
        if capability_blocker:
            print(f"BLOCKER: {capability_blocker}")
            print(f"probe: {json.dumps(probe)}")
        for task in tasks:
            print(f"\n=== task {task['id']}: {task['goal']!r}")
            print(f"    start {task['start']} · oracle: {task['oracle_doc']}")
            print(
                f"{'model':<24} {'rep':>3} {'ok':>4} {'exit':>4} {'wall_ms':>8} {'model_ms':>8} "
                f"{'rt':>3} {'steps':>5} {'stop':<12} oracle detail"
            )
            for r in runs:
                if r["task_id"] != task["id"]:
                    continue
                tail = r["error"] or r["oracle_detail"]
                stop = r["stop"] or "-"
                rt = r["model_round_trips"]
                print(
                    f"{r['model']:<24} {r['rep']:>3} {'yes' if r['oracle_ok'] else 'NO':>4} "
                    f"{str(r['exit_code']):>4} {r['wall_ms']:>8.0f} "
                    f"{(r['model_ms'] if r['model_ms'] is not None else 0):>8.0f} "
                    f"{(rt if rt is not None else 0):>3} {r['steps'] or 0:>5} {stop:<12} {tail}"
                )
                if r.get("answer"):
                    print(f"    answer: {r['answer']!r}")
                for s in r["step_results"]:
                    print(
                        f"    step {s['step']}: goal={s['goal']!r} result={s['result']!r} "
                        f"target={s['target']!r} note={str(s['note'] or '')[:140]!r}"
                    )
                print(
                    f"    browser: {r['browser_url']!r} · {r['browser_title']!r} · "
                    f"final state: {json.dumps(r['final_state'], sort_keys=True)}"
                )
                if r["unparsed_lines"]:
                    print(f"    unparsed output lines: {r['unparsed_lines'][:2]!r}")
                if r["stderr_tail"]:
                    print(f"    stderr: {r['stderr_tail']!r}")
                if r["environment_interference"]:
                    print("    environment interference flagged for this run")
        print("\n--- summary")
        for task_id, per_model in summary.items():
            for model, m in per_model.items():
                print(
                    f"{task_id} · {model}: {m['successes']}/{m['runs']} oracle success · "
                    f"median wall {m['median_wall_ms']} ms · median model {m['median_model_ms']} ms · "
                    f"stops {m['stops']}"
                )
        print(
            f"\nreal journal {journal}: mtime before {journal_before} after {journal_after} "
            f"unchanged={journal_before == journal_after}"
        )
        print(f"cleanup: {json.dumps(cleanup)}")

    if capability_blocker:
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
