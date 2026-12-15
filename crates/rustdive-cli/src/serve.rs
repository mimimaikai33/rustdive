//! `rustdive serve` — the service behind the tool.
//!
//! The reason is measured and was the trigger for this module: a snapshot in the
//! same process costs 5.3 ms (p50), from a freshly started CLI 159.4 ms. The
//! difference is not the tree but the Mach connection to each app — around 34 ms
//! per app and process. A CLI pays that on every call, a service once.
//!
//! The same holds for path 2: the model call with 24 texts costs 291 ms, the
//! same call with a warm cache 0.1 ms.
//!
//! Hence: one Unix socket, one process, one `AppHandle` per PID, one held HTTP
//! connection, one cache in memory.
//!
//! Deliberately not built: concurrency. The service works through requests one
//! after another. An agent reacting to a screen on one machine gains nothing
//! from parallel access — but loses a lot from two simultaneous clicks whose
//! postconditions mix.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustdive_core::{Journal, Kind, Platform, SceneSnapshot};
use rustdive_mac::ax::AppHandle;
use serde_json::{Value, json};

use crate::embed::{Embedder, Endpoint};
use crate::plan;

/// Version of the service protocol.
///
/// Bump it when an op disappears, is renamed or changes its type. An extra field
/// does NOT bump it — that is additive and bothers nobody.
///
/// Why this number exists: the error has happened twice. After rebuilding the
/// bundle the old service was still running, the new command line sent an op it
/// did not know, and the reply was "unknown operation" — a message that sounds
/// like a typo and is in truth a service from yesterday.
pub const PROTO: u32 = 1;

/// Everything the service answers. One place, so `hello` and the fallback in
/// the match cannot drift apart. Sorted, and a test keeps the sorting fixed.
pub const OPS: &[&str] = &[
    "capture", "hello", "ping", "plan", "press", "resolve", "speech", "trust", "type",
];

/// Where the socket lives.
///
/// In `TMPDIR`, not in `/tmp`: on macOS that is a directory per user. A fixed
/// path in `/tmp` would be reachable from other accounts, and a socket that can
/// trigger clicks belongs to nobody else.
pub fn socket_path() -> PathBuf {
    // TMPDIR is a per-user directory under /var/folders on macOS. If it is
    // missing, `std::env::temp_dir()` is simply "/tmp" — and there every account
    // can read the socket and, in the window between bind and chmod, write to it
    // too. So in that case rather use our own cache directory, which we create
    // ourselves with 0700.
    if let Some(dir) = std::env::var_os("TMPDIR") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() {
            return dir.join("rustdive.sock");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join("Library/Caches/rustdive");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        return dir.join("rustdive.sock");
    }
    PathBuf::from("/tmp/rustdive.sock")
}

/// A held grip on an app, with proof of WHICH instance is meant.
///
/// The grip is the expensive part: 85 ms for a tree that the next press would
/// otherwise read again. Holding it is earned. Tying it to a pid is not — macOS
/// reuses numbers, and then the grip points into a foreign program, with our
/// permissions. The process start time turns it into an identity.
struct Griff {
    handle: AppHandle,
    start: (u64, u64),
    /// Counter of when this grip was last needed. Only for the upper bound
    /// below.
    used: u64,
}

/// How many foreign programs the service may hold at the same time.
///
/// Without a limit the map grows with every program that was ever asked and
/// gives nothing back: every grip holds one AX reference per node. Sixteen
/// covers any run a person has in one session (files, editor, browser, mail,
/// terminal) and is small enough that the map does not become a dumping ground.
const MAX_HANDLES: usize = 16;

// A limit of 0 would discard the grip on every call and pull back the 85 ms it
// saves; a very large one would be no limit. As a compile-time assertion, not a
// test: a test run that checks a constant checks yesterday's source.
const _: () = assert!(MAX_HANDLES >= 4 && MAX_HANDLES <= 64);

/// The state of the service.
struct State {
    handles: HashMap<i32, Griff>,
    /// Counts requests so that "last needed" is measurable without a clock.
    tick: u64,
    embedder: Option<Embedder>,
    scale: rustdive_core::Scale,
    captures: u64,
    /// What the service did, as a verifiable chain.
    journal: Journal,
    journal_path: PathBuf,
    /// "ok" or "rotated" when a broken chain was set aside at startup.
    journal_state: String,
    /// Result of the path 2 warm-up. Empty means: it is still running.
    ///
    /// A state of its own and not an `Option<Embedder>`, because the three cases
    /// have to be kept apart: warm, skipped (remote endpoint) and failed (no
    /// model, no connection). Whoever throws them together looks in the wrong
    /// place at the next cold ranking.
    warm_state: String,
}

/// Where the journal lives.
///
/// Application Support, not Logs: this is not a log to throw away but the proof
/// of what happened on the desktop.
pub fn journal_path() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join("Library/Application Support/rustdive");
        let _ = std::fs::create_dir_all(&dir);
        return dir.join("journal.jsonl");
    }
    std::env::temp_dir().join("rustdive-journal.jsonl")
}

/// Appends an entry to the chain and to the file.
///
/// Deliberately append only, never rewrite: a file that is completely replaced
/// on every step is half written exactly when the power goes out — and half an
/// entry is a broken proof.
fn record(state: &mut State, kind: Kind, payload: String) -> Result<(), String> {
    let entry = state
        .journal
        .append(kind, payload)
        .map_err(|b| format!("chain broken: {b}"))?;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&state.journal_path)
    {
        let line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| format!("journal not writable: {e}"))?;
        Ok(())
    } else {
        Err(format!(
            "journal {} not writable",
            state.journal_path.display()
        ))
    }
}

impl State {
    fn handle(&mut self, pid: i32) -> Result<&AppHandle, String> {
        self.tick += 1;
        let tick = self.tick;

        // A grip on a reused pid is worse than no grip: it points at a foreign
        // program and carries our permission.
        let veraltet = self
            .handles
            .get(&pid)
            .is_some_and(|g| !rustdive_mac::proc::is_same_instance(pid, g.start));
        if veraltet {
            self.handles.remove(&pid);
        }

        if !self.handles.contains_key(&pid) {
            // First the instance, then the grip. Whoever takes the grip first and
            // the start time afterwards holds the wrong thing in the error case.
            let start = rustdive_mac::proc::start_time(pid)
                .ok_or_else(|| format!("process {pid} is not running"))?;
            let handle = AppHandle::attach(pid, self.scale).map_err(|e| e.to_string())?;
            self.handles.insert(
                pid,
                Griff {
                    handle,
                    start,
                    used: tick,
                },
            );
            self.evict();
        }

        let g = self.handles.get_mut(&pid).expect("just inserted");
        g.used = tick;
        Ok(&g.handle)
    }

    /// Drop dead grips, keep the upper bound.
    fn evict(&mut self) {
        self.handles
            .retain(|pid, g| rustdive_mac::proc::is_same_instance(*pid, g.start));
        while self.handles.len() > MAX_HANDLES {
            let Some((&alt, _)) = self.handles.iter().min_by_key(|(_, g)| g.used) else {
                break;
            };
            self.handles.remove(&alt);
        }
    }

    fn embedder(&mut self) -> Result<&mut Embedder, String> {
        if self.embedder.is_none() {
            let ep = Endpoint::from_env();
            self.embedder = Some(Embedder::connect(ep).map_err(|e| e.to_string())?);
        }
        Ok(self.embedder.as_mut().expect("just set"))
    }
}

/// Starts the service and does not return while it runs.
pub fn serve() -> bool {
    let path = socket_path();

    // A leftover socket from a crashed service looks like a running one. Hence:
    // connect first. If that works, one is already running and we start no
    // second.
    if UnixStream::connect(&path).is_ok() {
        eprintln!("a service is already running on {}", path.display());
        return false;
    }
    let _ = std::fs::remove_file(&path);

    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("socket {} cannot be created: {e}", path.display());
            return false;
        }
    };

    // Only the own user may trigger clicks. If that fails, the service is not
    // started: a socket that accepts requests to press and whose permissions
    // nobody noticed is worse than a service that is not running.
    if let Err(e) =
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
    {
        eprintln!("permissions on {} cannot be set: {e}", path.display());
        eprintln!("The service does not start, because otherwise anyone could use the socket.");
        let _ = std::fs::remove_file(&path);
        return false;
    }

    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    println!("rustdive {} is running", env!("CARGO_PKG_VERSION"));
    println!("Socket   {}", path.display());
    println!("Stop     Ctrl-C or: rm {}", path.display());
    println!();

    // The chain must not break silently.
    //
    // Before: if the file was broken it was loaded together with the broken
    // entries, `append` then refused every entry, `record` swallowed the error —
    // and the service kept acting without a single proof. If the file was not
    // readable at all, it started again at seq 0 and appended to the old file,
    // which broke it for good. A proof that simply stops on a fault is none.
    let journal_path = journal_path();
    let loaded = std::fs::read_to_string(&journal_path).ok();
    let mut journal = Journal::new();
    let mut journal_state = "ok".to_string();

    if let Some(text) = loaded {
        match Journal::from_jsonl(&text) {
            Ok(j) if j.verify().is_ok() => journal = j,
            other => {
                // Do not reuse it, set it aside. An old chain survives as proof,
                // a new one starts clean.
                let aside = journal_path.with_extension(format!(
                    "broken-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                ));
                let _ = std::fs::rename(&journal_path, &aside);
                let reason = match other {
                    Ok(j) => match j.verify() {
                        Err(b) => b.to_string(),
                        Ok(()) => "unknown".into(),
                    },
                    Err(e) => e,
                };
                eprintln!("WARNING  The journal was not in order: {reason}");
                eprintln!("         Set aside as {}", aside.display());
                eprintln!("         A new chain starts empty. The old one stays readable.");
                journal_state = "rotated".to_string();
            }
        }
    }

    let state = Arc::new(Mutex::new(State {
        handles: HashMap::new(),
        tick: 0,
        embedder: None,
        scale,
        captures: 0,
        journal,
        journal_path,
        journal_state,
        warm_state: String::new(),
    }));

    // Warm path 2, but not on the start path.
    //
    // The service runs anyway, so it is the right place for it. It just must not
    // wait for it: the cold call costs a measured 618.6 ms more than the warm
    // successor, and a service that accepts no connection for half a second is
    // the same to the caller as no service.
    {
        let shared = Arc::clone(&state);
        std::thread::spawn(move || warm_embedder(shared));
    }

    // One connection per thread, the state behind a mutex.
    //
    // Before, the service accepted connections one after another and read up to
    // the end of the line with a 120 s timeout. A client that connects and sends
    // nothing thereby stalled the whole service for two minutes — `rustdive
    // status` would have reported "no answer" although nothing was broken. The
    // work itself stays serialized: two simultaneous clicks whose postconditions
    // mix would be worse than waiting.
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let shared = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(e) = handle_connection(stream, shared) {
                        eprintln!("request failed: {e}");
                    }
                });
            }
            Err(e) => eprintln!("connection not accepted: {e}"),
        }
    }

    let _ = std::fs::remove_file(&path);
    true
}

/// Warms path 2 in the background and makes the outcome visible.
///
/// Three rules, all three from the acceptance run:
///
/// - do not block: own thread, the service keeps accepting.
/// - no network: only an endpoint on this machine is warmed.
/// - no silent failure: the outcome shows in `status`, an error additionally on
///   stderr. The service keeps running without a warmed path 2 — but nobody has
///   to guess why the first goal costs 800 ms.
///
/// What the warm-up cannot do: Ollama unloads the model again after its own
/// deadline. This covers the start of the service, not an hour of idling.
/// Whoever wants to close that has to set a deadline and thereby hold memory —
/// a decision that is not made here.
fn warm_embedder(state: Arc<Mutex<State>>) {
    let endpoint = Endpoint::from_env();

    let outcome = if !endpoint.is_local() {
        format!("skipped: {} is not on this machine", endpoint.label())
    } else {
        let started = std::time::Instant::now();
        let ms = |t: &std::time::Instant| t.elapsed().as_secs_f64() * 1000.0;
        match Embedder::connect(endpoint) {
            Ok(mut embedder) => match embedder.warm() {
                Ok(dim) => format!("warm · {dim} dimensions · {:.0} ms", ms(&started)),
                Err(e) => format!("failed: {e}"),
            },
            Err(e) => format!("failed: {e}"),
        }
    };

    if outcome.starts_with("failed") {
        eprintln!("WARNING  Path 2 not warmed: {outcome}");
        eprintln!("         The first goal will be ranked cold. The service runs.");
    }

    if let Ok(mut s) = state.lock() {
        s.warm_state = outcome;
    }
}

fn handle_connection(stream: UnixStream, state: Arc<Mutex<State>>) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .map_err(|e| e.to_string())?;

    let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
    let reader = BufReader::new(stream);

    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }

        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => {
                // A panic in one request must not take the service with it:
                // otherwise cache, AppHandles and socket are gone, and the socket
                // stays behind as a corpse, because the cleanup at the end of
                // `serve()` no longer runs during unwinding.
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    dispatch(&req, &mut guard)
                })) {
                    Ok(v) => v,
                    Err(_) => json!({
                        "ok": false,
                        "error": "internal error in this request — the service keeps running",
                    }),
                }
            }
            Err(e) => json!({"ok": false, "error": format!("not JSON: {e}")}),
        };

        let mut text = reply.to_string();
        text.push('\n');
        writer
            .write_all(text.as_bytes())
            .map_err(|e| format!("reply not writable: {e}"))?;
        writer.flush().map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Risk of a node in the context of its tree.
fn fastdive_risk(nodes: &[rustdive_core::Node], n: &rustdive_core::Node) -> &'static str {
    let context = rustdive_core::tree_context(nodes);
    rustdive_core::classify(&rustdive_core::risk_input(n, context)).tag()
}

/// The surrounding app bundle, if there is one.
///
/// The distinction is not cosmetic. A process inside a bundle has an identity
/// the system knows: it shows up in System Settings, it can hold permissions,
/// and the usage descriptions from its Info.plist apply. A loose program has
/// none of that — it inherits whatever the terminal has and loses it as soon as
/// it is started differently.
pub fn bundle_root(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    exe.ancestors()
        .find(|a| a.extension().and_then(|e| e.to_str()) == Some("app"))
        .map(|a| a.to_path_buf())
}

/// The locale to speak, and where it came from.
///
/// Order: `RUSTDIVE_LOCALE`, then the system default, then "en-US". German is
/// not a fallback: a tool meant to be used anywhere speaks the language of the
/// machine it runs on, and a hard "de-DE" turns a French dictation into a
/// silently wrong transcript.
pub fn locale_choice() -> (String, &'static str) {
    if let Some(l) = std::env::var("RUSTDIVE_LOCALE")
        .ok()
        .and_then(|v| normalize_locale(&v))
    {
        return (l, "RUSTDIVE_LOCALE");
    }
    if let Some(l) = system_locale() {
        return (l, "system");
    }
    ("en-US".to_string(), "fallback")
}

/// The system default as a locale, or `None` if it cannot be read.
///
/// `AppleLocale` first, because it carries the region; `AppleLanguages` is the
/// fallback for machines where only the list is set. Both are the same source
/// the system itself uses, and neither needs a crate of its own.
fn system_locale() -> Option<String> {
    if let Some(l) = read_default("AppleLocale").and_then(|v| normalize_locale(&v)) {
        return Some(l);
    }
    read_default("AppleLanguages")
        .and_then(|raw| first_quoted(&raw))
        .and_then(|v| normalize_locale(&v))
}

/// One global default via `defaults read -g`, trimmed. `None` if the key is
/// missing — a machine without the key is not an error, just a fallback.
fn read_default(key: &str) -> Option<String> {
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The first quoted string of `defaults read -g AppleLanguages`, which prints a
/// list like `("de-DE", "en-US")`.
fn first_quoted(raw: &str) -> Option<String> {
    let start = raw.find('"')? + 1;
    let rest = &raw[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// `de_DE` becomes `de-DE`; anything that is not a locale becomes `None`.
///
/// The check lives here so that a bad `--locale` falls back to the system
/// instead of being handed to the helper, where it would fail without a word.
fn normalize_locale(raw: &str) -> Option<String> {
    let cut = raw.split(['@', '.']).next().unwrap_or("").trim();
    let cut = cut.trim_matches(|c: char| c == '"' || c == ',' || c == ';' || c == '\'');
    if cut.is_empty() {
        return None;
    }
    let s = cut.replace('_', "-");
    if has_locale_shape(&s) { Some(s) } else { None }
}

/// `xx` or `xx-YY`, nothing else.
fn has_locale_shape(s: &str) -> bool {
    let mut parts = s.split('-');
    let lang = parts.next().unwrap_or("");
    if lang.len() < 2 || lang.len() > 3 || !lang.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(region) => {
            region.len() == 2
                && region.chars().all(|c| c.is_ascii_alphanumeric())
                && parts.next().is_none()
        }
    }
}

fn dispatch(req: &Value, state: &mut State) -> Value {
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");

    match op {
        "hello" => {
            // The only op that does nothing but explain itself. It serves the
            // question "which service is actually answering me here", and it is
            // cheap enough to be called from `doctor`.
            json!({
                "ok": true,
                "proto": PROTO,
                "ops": OPS,
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
                "socket": socket_path().display().to_string(),
            })
        }

        "ping" => {
            let (hits, misses) = state
                .embedder
                .as_ref()
                .map(|e| e.cache_stats())
                .unwrap_or((0, 0));
            json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "captures": state.captures,
                "apps": state.handles.len(),
                "cache": {"hits": hits, "misses": misses},
                "model": state.embedder.as_ref().map(|e| e.endpoint.label()),
                "warm": &state.warm_state,
            })
        }

        // The permission state *this* process has — not the caller's.
        //
        // That is the whole reason for this branch. `rustdive doctor` from the
        // terminal reports the terminal's permission, because it hangs on the
        // signature of the calling program. For the service that does not hold:
        // it is a program of its own with its own signature and its own
        // permission. Whoever wants to know about the user must ask it, not
        // itself.
        "trust" => {
            let prompt = req.get("prompt").and_then(|v| v.as_bool()).unwrap_or(false);
            let status = rustdive_mac::tcc_status();
            let accessibility = if prompt {
                rustdive_mac::request_accessibility()
            } else {
                status.accessibility
            };
            // Both dialogs, not just one. The user should click once and not be
            // asked three times in a row.
            let screen_recording = if prompt && !status.screen_recording {
                rustdive_mac::request_screen_capture()
            } else {
                status.screen_recording
            };
            let exe = std::env::current_exe().ok();
            json!({
                "ok": true,
                "accessibility": accessibility,
                "screen_recording": screen_recording,
                "pid": std::process::id(),
                "path": exe.as_ref().map(|p| p.display().to_string()),
                "bundle": exe.as_deref().and_then(bundle_root).map(|b| b.display().to_string()),
            })
        }

        // Speech runs through the service and not through the caller.
        //
        // Not out of tidiness: a program started from a shell is liable under the
        // terminal. TCC then asks the terminal for a speech recognition
        // permission, and the terminal has no usage description for it — so macOS
        // terminates the process, with signal 6 and no dialog. The service, by
        // contrast, was started via LaunchServices, is RustDive.app, and its
        // Info.plist names both reasons. Only from here does it work.
        "speech" => {
            let file = req.get("file").and_then(|v| v.as_str()).unwrap_or("");
            // An empty or unusable locale means: ask the system. Assuming
            // German here would make every other language a silent error.
            let (locale, locale_source) =
                match normalize_locale(req.get("locale").and_then(|v| v.as_str()).unwrap_or("")) {
                    Some(l) => (l, "given"),
                    None => locale_choice(),
                };

            let Some(helper) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("rustdive-speech")))
            else {
                return json!({"ok": false, "error": "own path cannot be determined"});
            };
            if !helper.exists() {
                return json!({
                    "ok": false,
                    "error": "rustdive-speech is missing from the bundle",
                    "path": helper.display().to_string()
                });
            }

            let started = std::time::Instant::now();
            match std::process::Command::new(&helper)
                .arg(file)
                .arg(&locale)
                .output()
            {
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    json!({
                        "ok": out.status.success(),
                        "code": out.status.code(),
                        "locale": locale,
                        "locale_source": locale_source,
                        "raw": text,
                        "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                        "stderr": String::from_utf8_lossy(&out.stderr).trim().to_string(),
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }

        // Typing runs through the service, for the same reason as speech.
        //
        // A CGEvent is an input to the system, and the system asks for the
        // Accessibility permission for it — that of the *posting* program. A
        // rustdive started from a shell posts the event and never hears about
        // it: `CGEventPost` returns nothing, the event lands nowhere, and the
        // call reports success. That is exactly what happened on the first
        // attempt. The service is RustDive.app with its own signature and its own
        // permission; from there the event arrives.
        "type" => {
            if let Some(text) = req.get("text").and_then(|v| v.as_str()) {
                let t0 = std::time::Instant::now();
                let ok = rustdive_mac::input::type_text(text);
                return json!({
                    "ok": ok,
                    "chars": text.chars().count(),
                    "ms": t0.elapsed().as_secs_f64() * 1000.0,
                });
            }
            if let Some(name) = req.get("key").and_then(|v| v.as_str()) {
                let Some(key) = rustdive_mac::input::Key::from_name(name) else {
                    return json!({"ok": false, "error": format!("unknown key: {name}")});
                };
                let t0 = std::time::Instant::now();
                let ok = rustdive_mac::input::press_key(key);
                return json!({
                    "ok": ok,
                    "key": name,
                    "ms": t0.elapsed().as_secs_f64() * 1000.0,
                });
            }
            json!({"ok": false, "error": "neither text nor key"})
        }

        "capture" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid missing"});
            };

            let t0 = std::time::Instant::now();
            let tree = match state.handle(pid) {
                Ok(h) => h.capture(),
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let ms = t0.elapsed().as_secs_f64() * 1000.0;

            match tree {
                Ok(t) => {
                    state.captures += 1;
                    let snap = SceneSnapshot::seal_with(
                        Platform::MacOs,
                        rustdive_mac::display_info(),
                        t.nodes.clone(),
                        t.degraded || t.truncated,
                    );
                    json!({
                        "ok": true,
                        "nodes": t.nodes.len(),
                        "targets": t.nodes.iter().filter(|n| n.is_target()).count(),
                        "app": t.app_id,
                        "hash": snap.hash_hex(),
                        "intent": snap.intent_hex(),
                        "degraded": t.degraded || t.truncated,
                        "ms": ms,
                        "walk_ms": t.timings.walk_ms,
                        "windows_ms": t.timings.windows_ms,
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }

        "plan" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid missing"});
            };
            let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");
            let top = req.get("top").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
            // Two ways to want path 2:
            //   semantic             = always (for the display in `ask`)
            //   semantic_if_needed   = only when path 1 finds nothing
            // The difference is not cosmetic: path 2 costs 290 ms cold, and
            // `run` used to always ask for it first, even when path 1 had long
            // found the node.
            let semantic_always = req
                .get("semantic")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let semantic_if_needed = req
                .get("semantic_if_needed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let t0 = std::time::Instant::now();
            let mut nodes = match state
                .handle(pid)
                .and_then(|h| h.capture().map_err(|e| e.to_string()))
            {
                Ok(t) => t.nodes,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
            state.captures += 1;

            let t1 = std::time::Instant::now();
            let mut ranked = plan::rank(&nodes, goal);
            // A menu item stands in no window, so without the bar `ask` reported
            // "no literal match" for the command that `run` then pressed. Read
            // only on a miss, like everywhere else.
            //
            // The exact title is checked by hand because `rank` never surfaces a
            // menu item: those nodes carry no area on screen, and the scorer
            // ranks what it can point at.
            let mut menu_hit = None;
            if ranked.is_empty()
                && let Ok(menus) = state
                    .handle(pid)
                    .map(|h| h.menu_nodes().unwrap_or_default())
                && !menus.is_empty()
            {
                nodes.extend(menus);
                ranked = plan::rank(&nodes, goal);
                if ranked.is_empty() {
                    menu_hit = crate::task::exact_menu(&nodes, goal);
                }
            }
            let rank_us = t1.elapsed().as_secs_f64() * 1_000_000.0;
            let path1_empty = ranked.is_empty() && menu_hit.is_none();

            let mut out = json!({
                "ok": true,
                "capture_ms": capture_ms,
                "rank_us": rank_us,
                "path1": match menu_hit {
                    Some(n) => vec![json!({
                        "id": n.id.0,
                        "role": n.role,
                        "label": n.label,
                        "score": 100,
                        "risk": rustdive_core::classify(&rustdive_core::risk_input(
                            n,
                            rustdive_core::tree_context(&nodes),
                        ))
                        .tag(),
                        "reasons": ["menu bar", "title exact"],
                    })],
                    None => ranked.iter().take(top).map(|c| json!({
                        "id": c.node.id.0,
                        "role": c.node.role,
                        "label": c.node.label,
                        "score": c.score,
                        "risk": c.risk.tag(),
                        "reasons": c.reasons,
                    })).collect::<Vec<_>>(),
                },
            });

            let semantic = semantic_always || (semantic_if_needed && path1_empty);

            if semantic {
                let t2 = std::time::Instant::now();
                match state.embedder() {
                    Ok(emb) => {
                        let pool = plan::semantic_pool(&nodes, 48);
                        let texts: Vec<String> = pool.iter().map(|p| p.text.clone()).collect();
                        if texts.is_empty() {
                            out["path2"] = json!({"ok": false, "error": "no candidate with text"});
                        } else {
                            let pool_len = texts.len();
                            match emb.rank_against(goal, &texts, Default::default()) {
                                Ok(r) => {
                                    let hits: Vec<Value> = r
                                        .ranked
                                        .iter()
                                        .take(top)
                                        .map(|s| {
                                            let n = &nodes[pool[s.index].node_index];
                                            json!({
                                                "id": n.id.0,
                                                "role": n.role,
                                                "label": n.label,
                                                "text": pool[s.index].text,
                                                "score": s.score,
                                                // Without the risk the client would have to guess,
                                                // and the dry run of an irreversible target would
                                                // look like that of a harmless one.
                                                "risk": fastdive_risk(&nodes, n),
                                            })
                                        })
                                        .collect();
                                    out["path2"] = json!({
                                        "ok": true,
                                        "hits": hits,
                                        "best": r.confidence.best,
                                        "margin": r.confidence.margin,
                                        "confident": r.confidence.confident,
                                        "dim": r.dim,
                                        "pool": pool_len,
                                        "call_ms": r.call_ms,
                                    });
                                }
                                Err(e) => {
                                    out["path2"] = json!({"ok": false, "error": e.to_string()})
                                }
                            }
                        }
                    }
                    Err(e) => out["path2"] = json!({"ok": false, "error": e}),
                }
                out["semantic_total_ms"] = json!(t2.elapsed().as_secs_f64() * 1000.0);
            }

            out
        }

        // One goal in, one node out — the same function that `run` and the chain
        // use. The caller gets the result and not the ranking: otherwise it would
        // decide a second time who wins, and exactly that used to sit in
        // `run_via_daemon`.
        "resolve" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid missing"});
            };
            let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");

            let t0 = std::time::Instant::now();
            let mut nodes;
            let mut menus_read = 0usize;
            let capture_ms;
            {
                // The handle borrows `state`, so the capture counter is written
                // after this block, not inside it.
                let handle = match state.handle(pid).map_err(|e| e.to_string()) {
                    Ok(h) => h,
                    Err(e) => return json!({"ok": false, "error": e}),
                };
                nodes = match handle.capture().map_err(|e| e.to_string()) {
                    Ok(t) => t.nodes,
                    Err(e) => return json!({"ok": false, "error": e}),
                };
                capture_ms = t0.elapsed().as_secs_f64() * 1000.0;

                // Tree first, menu bar only if the tree has no answer — the
                // same order as `run` and the chain. Without this the service
                // answers "not found" for every menu command: a menu item
                // stands in no window, so a tree-only resolve cannot see it.
                if crate::task::resolve(&nodes, goal, false).is_err() {
                    let menus = handle.menu_nodes().unwrap_or_default();
                    menus_read = menus.len();
                    nodes.extend(menus);
                }
            }
            state.captures += 1;

            let t1 = std::time::Instant::now();
            let resolved = crate::task::resolve(&nodes, goal, true);
            let rank_us = t1.elapsed().as_secs_f64() * 1_000_000.0;

            match resolved {
                Ok(c) => json!({
                    "ok": true,
                    "capture_ms": capture_ms,
                    "rank_us": rank_us,
                    "menus_read": menus_read,
                    "target": {
                        "id": c.node.id.0,
                        "role": c.node.role_short(),
                        "label": c.node.label,
                        "source": c.source(),
                        "risk": c.risk.tag(),
                        "decision": c.decision.tag(),
                        // Data, not text: the client used to guess "disabled"
                        // out of the source string, which is exactly the
                        // text-matching this file warns about elsewhere.
                        "enabled": c.node.enabled,
                    },
                }),
                Err(miss) => json!({
                    "ok": true,
                    "capture_ms": capture_ms,
                    "rank_us": rank_us,
                    "menus_read": menus_read,
                    "target": null,
                    "miss": miss_json(&miss),
                }),
            }
        }

        "press" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid missing"});
            };
            let Some(id) = req.get("id").and_then(|v| v.as_u64()) else {
                return json!({"ok": false, "error": "id missing"});
            };

            // The gate belongs in the service, not only in the client.
            //
            // This check was missing at first, and that was a real hole:
            // `rustdive press` refuses without --confirm and asks the gate, but
            // the socket knew neither. Whoever reached the socket could press any
            // node — including "Delete all". A safety decision that only lives in
            // the caller is none.
            if req.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
                return json!({
                    "ok": false,
                    "error": "press needs \"confirm\": true — nothing is pressed without confirmation",
                });
            }

            // Postcondition: the service takes the hash before and after itself.
            // That is the only way to prove "it worked" without the caller
            // believing the caller.
            let before = match state
                .handle(pid)
                .and_then(|h| h.capture().map_err(|e| e.to_string()))
            {
                Ok(t) => t,
                Err(e) => return json!({"ok": false, "error": e}),
            };

            // A menu item stands in no window, so the tree never holds it: it
            // is looked up in the menu bar when the tree has no answer. Only for
            // the lookup — the snapshot before and after stays the tree's,
            // because that is what the postcondition compares.
            //
            // Without a node of that ID there is nothing to classify, and then
            // nothing is pressed either: an ID nobody sees any more could point
            // at something else by now.
            let mut nodes = before.nodes.clone();
            if !nodes.iter().any(|n| n.id.0 == id) {
                let menus = match state.handle(pid) {
                    Ok(h) => h.menu_nodes().unwrap_or_default(),
                    Err(e) => return json!({"ok": false, "error": e.to_string()}),
                };
                nodes.extend(menus);
            }
            let Some(node) = nodes.iter().find(|n| n.id.0 == id) else {
                return json!({
                    "ok": false,
                    "error": "node not in the current tree — nothing pressed",
                });
            };

            // One classification for all: whoever wants to press a node asks
            // `task::assess`. Before, the same line stood here, in `run` and in
            // the chain — three places that had to agree.
            let (risk, decision) = crate::task::assess(node, &nodes);
            if !node.enabled {
                return json!({
                    "ok": false,
                    "performed": false,
                    "error": "node is disabled — AXPress would be a silent no-op",
                });
            }

            // Two windows of the same app with the same title yield the same node
            // IDs. `find` would then take the first occurrence, not necessarily
            // the one the ranker saw.
            let matches = nodes.iter().filter(|n| n.id.0 == id).count();
            if matches > 1 {
                return json!({
                    "ok": false,
                    "performed": false,
                    "matches": matches,
                    "error": format!(
                        "{matches} nodes carry this ID (windows with the same name) — \
                         I press none of them"
                    ),
                });
            }

            // `Preview` and `Ask` both stop. `Ask` is the question to the human
            // when the heuristic does not understand the node; answering it via
            // `"confirm": true` would be the same blank cheque as `--confirm` on
            // the command line.
            if decision == rustdive_core::Decision::Preview
                || decision == rustdive_core::Decision::Ask
            {
                let asks = decision == rustdive_core::Decision::Ask;
                return json!({
                    "ok": false,
                    "risk": risk.tag(),
                    "asked": asks,
                    "error": if asks {
                        format!(
                            "gate: {} is unknown — I ask instead of guessing",
                            risk.tag()
                        )
                    } else {
                        format!(
                            "gate: {} is not speculative — nothing pressed",
                            risk.tag()
                        )
                    },
                });
            }
            let snap_before = SceneSnapshot::seal_with(
                Platform::MacOs,
                rustdive_mac::display_info(),
                before.nodes.clone(),
                before.degraded || before.truncated,
            );

            let front_before = rustdive_mac::ax::frontmost_pid();

            // The same grip as in `run`: the tree was read for this request, the
            // element lies in it. Searching for it again here would be the second
            // walk.
            let Some(element) = state
                .handle(pid)
                .ok()
                .and_then(|h| h.element(rustdive_core::NodeId(id)))
            else {
                return json!({"ok": false, "error": "element no longer in the tree — nothing pressed"});
            };

            let t0 = std::time::Instant::now();
            let outcome = match state.handle(pid).and_then(|h| {
                h.press_resolved(&nodes, node, &element)
                    .map_err(|e| e.to_string())
            }) {
                Ok(o) => o,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let act_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let settle = req
                .get("settle_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(180)
                .min(3000);

            // The same postcondition as on the direct path — one definition, two
            // callers. Before, it stood here a second time, and the comment below
            // already warned that the same click can turn out differently on the
            // two paths. A postcondition that depends on the call path is none.
            let verdict = {
                let handle = match state.handle(pid) {
                    Ok(h) => h,
                    Err(e) => {
                        return json!({
                            "ok": false, "error": e, "performed": outcome.performed
                        });
                    }
                };
                // Without an expectation: the service gets a free target ID and
                // no target state. Which state would have had to occur is known
                // only to a plan — and there is none here.
                match crate::postcondition::check(
                    handle,
                    &snap_before,
                    rustdive_core::NodeId(id),
                    front_before,
                    settle,
                    None,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        return json!({
                            "ok": false, "error": e, "performed": outcome.performed
                        });
                    }
                }
            };

            let intent_changed = verdict.intent_changed;
            let exact_changed = verdict.exact_changed;
            let node_gone = verdict.node_gone;
            let focus_changed = verdict.focus_changed;
            let changed = verdict.ok();

            // The proof: what was seen, what was pressed, what was measured
            // afterwards. Three entries, because three different statements — a
            // summarized line could no longer be taken apart.
            let mut journal_problem: Option<String> = None;
            // An error is remembered, a success is not.
            //
            // Before, this stood here as `Some(r.err().unwrap_or_default())`: on
            // success `err()` is None, `unwrap_or_default()` turns that into the
            // empty string, and the first successful entry therefore reported
            // "journal: missing:" with an empty reason. The proof was there and
            // was shown as missing — the worst case for a journal, because
            // nobody believes it afterwards.
            let mut merke = |r: Result<(), String>| {
                if journal_problem.is_none() {
                    if let Err(e) = r {
                        journal_problem = Some(e);
                    }
                }
            };
            merke(record(
                state,
                Kind::Capture,
                format!(
                    "pid={pid} nodes={} hash={} intent={}",
                    before.nodes.len(),
                    snap_before.hash_hex(),
                    snap_before.intent_hex()
                ),
            ));
            merke(record(
                state,
                Kind::Act,
                format!(
                    "pid={pid} id={id} action={} posted={}",
                    outcome.action, outcome.performed
                ),
            ));
            merke(record(
                state,
                Kind::Verify,
                format!(
                    "pid={pid} intent={intent_changed} exact={exact_changed} gone={node_gone} green={changed} attempts={} read={:.1}ms",
                    verdict.attempts, verdict.read_ms
                ),
            ));
            let head = state.journal.head();
            json!({
                "ok": outcome.performed && changed,
                "performed": outcome.performed,
                "action": outcome.action,
                "act_ms": act_ms,
                "intent_changed": intent_changed,
                "exact_changed": exact_changed,
                "node_gone": node_gone,
                "focus_changed": focus_changed,
                "verify_attempts": verdict.attempts,
                "verify_read_ms": verdict.read_ms,
                "verify_waited_ms": verdict.waited_ms,
                "green": outcome.performed && changed,
                "journal_head": head,
                "journal": match &journal_problem {
                    None => state.journal_state.clone(),
                    Some(e) => format!("missing: {e}"),
                },
            })
        }

        other => json!({
            "ok": false,
            "error": format!("unknown operation: {other}"),
            // The error carries the answer to the question one asks afterwards:
            // which service runs here, and what can it do? Before, only the name
            // of the op stood here — that sounds like a typo and was in truth a
            // service from yesterday.
            "err": "unknown_op",
            "op": other,
            "proto": PROTO,
            "ops": OPS,
            "pid": std::process::id(),
        }),
    }
}

/// Why no node was chosen, as data.
///
/// Not as a finished sentence: the caller builds the sentence, and `run` says
/// the same thing differently than `run_via_daemon`. What is shared is the
/// decision.
fn miss_json(miss: &crate::task::Miss) -> Value {
    use crate::task::Miss;

    match miss {
        Miss::NotAsked => json!({"kind": "not_asked"}),
        Miss::Nothing => json!({"kind": "nothing"}),
        Miss::Unavailable(e) => json!({"kind": "unavailable", "error": e}),
        Miss::Insecure {
            best,
            score,
            margin,
            hits,
        } => json!({
            "kind": "insecure",
            "best": best,
            "score": score,
            "margin": margin,
            "hits": hits
                .iter()
                .map(|(label, score)| json!({"label": label, "score": score}))
                .collect::<Vec<_>>(),
        }),
    }
}

/// The reason in the wording that `run` shows over the service.
fn miss_note(miss: &Value) -> String {
    match miss.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
        "insecure" => {
            let namen: Vec<String> = miss["hits"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|h| {
                            format!(
                                "{}={:.3}",
                                h["label"].as_str().unwrap_or(""),
                                h["score"].as_f64().unwrap_or(0.0)
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            format!(
                "path 2 was unsure: margin {:.3} — I do not act. Candidates: {}",
                miss["margin"].as_f64().unwrap_or(0.0),
                namen.join(", ")
            )
        }
        "unavailable" => format!(
            "path 2 not available: {}",
            miss["error"].as_str().unwrap_or("unknown")
        ),
        "nothing" => "path 2 returned no candidate.".to_string(),
        _ => "path 2 was not asked.".to_string(),
    }
}

// ------------------------------------------------------------------ Client

/// A request to the service, or `None` if none is running.
pub fn request(req: &Value) -> Option<Value> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .ok()?;

    let mut text = req.to_string();
    text.push('\n');
    stream.write_all(text.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

/// Is a service running?
pub fn status() -> Option<Value> {
    request(&json!({"op": "ping"}))
}

/// Typing via the service.
pub fn type_text(text: &str) -> Option<Value> {
    request(&json!({"op": "type", "text": text}))
}

/// One key via the service.
pub fn press_key(name: &str) -> Option<Value> {
    request(&json!({"op": "type", "key": name}))
}

/// Speech recognition via the service.
pub fn speech(file: &str, locale: &str) -> Option<Value> {
    request(&json!({"op": "speech", "file": file, "locale": locale}))
}

/// `rustdive speech` — an audio file to text locally, with timing.
pub fn speech_cmd(file: &str, locale: &str) -> bool {
    match speech(file, locale) {
        Some(v) => {
            let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
            // The language belongs in the output: without it a transcript that
            // came back wrong looks like a broken model and not like the wrong
            // locale.
            if let Some(loc) = v.get("locale").and_then(Value::as_str) {
                let src = v.get("locale_source").and_then(Value::as_str).unwrap_or("");
                println!("Language {loc} ({src})");
            }
            if let Some(raw) = v.get("raw").and_then(Value::as_str) {
                println!("{raw}");
            }
            if let Some(err) = v.get("stderr").and_then(Value::as_str) {
                if !err.is_empty() {
                    eprintln!("{err}");
                }
            }
            // The service reports why it could not (helper missing, file
            // unreadable, recognizer refused). That field was never read, so
            // `speech --file` exited 1 with zero bytes on both streams — a
            // failure a user cannot see is worse than one that is loud.
            if let Some(err) = v.get("error").and_then(Value::as_str) {
                eprintln!("{err}");
            }
            if !ok
                && v.get("error").is_none()
                && v.get("raw")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
            {
                eprintln!("Speech failed and the service gave no reason. Reply: {v}");
            }
            ok
        }
        None => {
            eprintln!("No service reachable.");
            eprintln!("Speech only works via the service — it is the program with");
            eprintln!("the identity macOS asks for microphone and recognition.");
            eprintln!("    open -a RustDive.app");
            false
        }
    }
}

/// The permission state of the service, not the own one.
pub fn trust(prompt: bool) -> Option<Value> {
    request(&json!({"op": "trust", "prompt": prompt}))
}

/// `rustdive trust` — what the service may do, and what it lacks.
///
/// The command is called `trust` and not `permissions`, because the question is
/// not which rights exist but whether one trusts this program. The answer is in
/// the system, not here — this command only reads it and says what to do when
/// it is missing.
pub fn trust_cmd(prompt: bool) -> bool {
    let Some(v) = trust(prompt) else {
        eprintln!("No service reachable.");
        eprintln!("Start:     open -a RustDive.app");
        eprintln!("Without bundle: rustdive serve &");
        return false;
    };

    let ax = v
        .get("accessibility")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let screen = v
        .get("screen_recording")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let path = v.get("path").and_then(Value::as_str).unwrap_or("?");
    let pid = v.get("pid").and_then(Value::as_i64).unwrap_or(0);
    let bundle = v.get("bundle").and_then(Value::as_str);

    match bundle {
        Some(b) => println!("Service  {b}  (pid {pid})"),
        None => println!("Service  {path}  (pid {pid}, no bundle)"),
    }
    println!();
    println!(
        "Accessibility      {}",
        if ax { "granted" } else { "missing" }
    );
    println!(
        "Screen recording   {}",
        if screen { "granted" } else { "missing" }
    );

    if ax && screen {
        return true;
    }

    println!();
    if bundle.is_some() && !prompt {
        println!("The service runs in a bundle. So it asks itself:");
        println!("    rustdive trust --ask");
        println!("That shows the system dialog. Without it the program waits for a");
        println!("permission that was never requested.");
    } else if bundle.is_none() {
        println!("The service runs without a bundle. Then its permission hangs on the");
        println!("program that started it — from a terminal, that means the terminal,");
        println!("not RustDive. A permission of its own needs the bundle:");
        println!("    scripts/package.sh");
        println!("    open -a RustDive.app");
    } else {
        println!("The dialog was shown. If the permission is still missing, it is");
        println!("now to be granted in System Settings:");
        println!("    Privacy & Security > Accessibility > RustDive");
        println!();
        println!("Then restart the service — a running process does not notice the");
        println!("permission by itself:");
        println!("    pkill -f 'RustDive.app/Contents/MacOS/RustDive' && open -a RustDive.app");
    }

    false
}

/// `rustdive ask` — a request to the service, with a measured round trip.
///
/// This command is the proof that the service is worth something: it does
/// exactly what `plan` can do, but without a process start and without a new
/// connection. The time shown here is the one that counts in operation.
pub fn ask(pid: i32, goal: &str, semantic: bool, top: usize) -> bool {
    if status().is_none() {
        eprintln!("No service. Start: rustdive serve");
        eprintln!("(Without a service this also works: rustdive plan --pid {pid} {goal:?})");
        return false;
    }

    let t0 = std::time::Instant::now();
    let reply = request(&json!({
        "op": "plan", "pid": pid, "goal": goal, "semantic": semantic, "top": top
    }));
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let Some(reply) = reply else {
        eprintln!("The service did not answer.");
        return false;
    };
    if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        eprintln!(
            "Service reports: {}",
            reply
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
        );
        return false;
    }

    println!(
        "Round trip {round_ms:.1} ms · of that seeing {:.1} ms · ranking {:.0} µs",
        reply["capture_ms"].as_f64().unwrap_or(0.0),
        reply["rank_us"].as_f64().unwrap_or(0.0)
    );
    println!();

    if let Some(p1) = reply.get("path1").and_then(|v| v.as_array()) {
        if p1.is_empty() {
            println!("Path 1   no literal match");
        } else {
            println!("Path 1   heuristic");
            for (i, c) in p1.iter().enumerate() {
                println!(
                    "{}. [{:>3}] {} {:?} · {}",
                    i + 1,
                    c["score"].as_i64().unwrap_or(0),
                    c["role"].as_str().unwrap_or("").trim_start_matches("AX"),
                    c["label"].as_str().unwrap_or(""),
                    c["risk"].as_str().unwrap_or("")
                );
                println!("        id {}", c["id"].as_u64().unwrap_or(0));
            }
        }
    }

    if let Some(p2) = reply.get("path2") {
        println!();
        if p2["ok"].as_bool() == Some(true) {
            println!(
                "Path 2   {} candidates · {:.1} ms · dimension {}",
                p2["pool"].as_u64().unwrap_or(0),
                p2["call_ms"].as_f64().unwrap_or(0.0),
                p2["dim"].as_u64().unwrap_or(0)
            );
            for (i, h) in p2["hits"].as_array().into_iter().flatten().enumerate() {
                println!(
                    "{}. [{:.3}] {} {:?}",
                    i + 1,
                    h["score"].as_f64().unwrap_or(0.0),
                    h["role"].as_str().unwrap_or("").trim_start_matches("AX"),
                    h["label"].as_str().unwrap_or("")
                );
                println!("        id {}", h["id"].as_u64().unwrap_or(0));
            }
            println!(
                "Confidence margin {:.3} · {}",
                p2["margin"].as_f64().unwrap_or(0.0),
                if p2["confident"].as_bool() == Some(true) {
                    "confident"
                } else {
                    "too close — I do not act"
                }
            );
        } else {
            println!(
                "Path 2   not available: {}",
                p2["error"].as_str().unwrap_or("unknown")
            );
        }
    }

    true
}

/// `rustdive status` — is the service running, and what does it know.
pub fn status_cmd() -> bool {
    match status() {
        Some(v) => {
            println!(
                "Service  running · version {}",
                v["version"].as_str().unwrap_or("?")
            );
            println!("Socket   {}", socket_path().display());
            println!("Apps     {} attached", v["apps"].as_u64().unwrap_or(0));
            println!(
                "Captures {} since start",
                v["captures"].as_u64().unwrap_or(0)
            );
            match v.get("model").and_then(|m| m.as_str()) {
                Some(m) => println!("Model    {m}"),
                None => println!("Model    none loaded yet"),
            }
            // The warm-up is a state, not a success message. "still warming" is
            // something else than "warm", and both are something else than
            // "skipped".
            let warm = v.get("warm").and_then(|w| w.as_str()).unwrap_or("");
            println!(
                "Path 2   {}",
                if warm.is_empty() {
                    "still warming"
                } else {
                    warm
                }
            );
            if let Some(c) = v.get("cache") {
                println!(
                    "Cache    {} hits · {} misses",
                    c["hits"].as_u64().unwrap_or(0),
                    c["misses"].as_u64().unwrap_or(0)
                );
            }
            true
        }
        None => {
            println!("Service  not running ({})", socket_path().display());
            println!();
            println!("Start: rustdive serve");
            println!("Without a service, dump, plan, press and run keep working,");
            println!("only with one connection setup per call instead of once.");
            false
        }
    }
}

/// Pressing via the service, with the gate.
///
/// Separate from `ask`, because one asks and the other acts. Whoever calls
/// `ask` instead of `press` by mistake has broken nothing.
pub fn press(pid: i32, id: u64, confirm: bool) -> Option<Value> {
    request(&json!({
        "op": "press", "pid": pid, "id": id, "confirm": confirm
    }))
}

// ------------------------------------------------- run via the service

/// Runs `run` via the service.
///
/// `None` means: no service reachable, the caller should take the direct path.
/// `Some(result)` means: done, green or red.
///
/// Why this is necessary: `run` is the only command that completes a task, and
/// it was the only one that went past the service. Measured, a snapshot costs
/// 3 to 8 ms in the service and 37 ms from the CLI — the difference is the
/// connection setup to each app, which the service pays once. A proof that only
/// holds for `ask` does not hold for the tool.
pub fn run_via_daemon(pid: i32, goal: &str, confirm: bool, settle_ms: u64) -> Option<bool> {
    // Transport, no ranking of its own: the service resolves, the caller
    // displays. Before, a second selection stood here (first path 1 hit,
    // otherwise path 2 on confidence) — the same rule as in `run`, only written
    // a second time and over JSON instead of over nodes.
    let t0 = std::time::Instant::now();
    let antwort = request(&json!({
        "op": "resolve",
        "pid": pid,
        "goal": goal,
    }))?;
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;

    if antwort.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        eprintln!(
            "Service reports: {}",
            antwort
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
        );
        return Some(false);
    }

    println!(
        "Seeing  {:.1} ms (service) · ranking {:.0} µs · round trip {round_ms:.1} ms",
        antwort["capture_ms"].as_f64().unwrap_or(0.0),
        antwort["rank_us"].as_f64().unwrap_or(0.0),
    );

    let ziel = antwort.get("target").filter(|t| !t.is_null());

    let Some(target) = ziel else {
        println!("Target not found: {goal:?}");
        match antwort.get("miss") {
            Some(miss) => println!("{}", miss_note(miss)),
            None => println!("path 2 was not asked."),
        }
        return Some(false);
    };

    let id = target["id"].as_u64().unwrap_or(0);
    let risk = target["risk"].as_str().unwrap_or("unknown");
    let decision = target["decision"].as_str().unwrap_or("ask");

    println!(
        "Target   {} {:?}",
        target["role"].as_str().unwrap_or(""),
        target["label"].as_str().unwrap_or("")
    );
    println!("Source   {}", target["source"].as_str().unwrap_or(""));
    println!("Risk     {risk}");

    // The gate stands before the dry run, not behind it. Before, the same
    // command ended with exit 1 directly and with exit 0 via the service — an
    // automation watching the exit code would never have noticed the difference.
    //
    // The decision is made on the verdict, not on the text: here stood
    // `risk == "irreversible"` against a tag that used to be called "irreversibel" —
    // the condition was never true for irreversible targets, and only the
    // service one level deeper stopped them. The verdict now comes finished
    // from `task::resolve` and is the same on both paths.
    if decision == "preview" || decision == "ask" {
        // Three different reasons used to share one sentence, so "Drucken …"
        // read as "not speculative" although it was simply greyed out.
        if target["enabled"].as_bool() == Some(false) {
            eprintln!("Gate: the item is disabled — pressing it would do nothing.");
        } else if decision == "ask" {
            eprintln!("Gate: {risk} is unknown — I ask instead of guessing.");
        } else {
            eprintln!("Gate: preview — {risk} is not reversible.");
        }
        if confirm {
            eprintln!("--confirm does not lift this.");
        } else {
            eprintln!("Without --confirm nothing happens.");
        }
        return Some(false);
    }

    if !confirm {
        println!();
        println!("Dry run. With --confirm it presses.");
        return Some(true);
    }

    // ---- Acting, with the postcondition in the service
    let t1 = std::time::Instant::now();
    let reply = request(&json!({
        "op": "press",
        "pid": pid,
        "id": id,
        "confirm": true,
        "settle_ms": settle_ms,
    }));
    let total_ms = t1.elapsed().as_secs_f64() * 1000.0;

    // If the reply is lost, the outcome is unknown — and then it must NOT fall
    // back to the direct path. The service has already pressed at this point; a
    // second attempt would be a second message, sent twice. Better an honest
    // "do not know" than a double effect.
    let Some(done) = reply else {
        eprintln!("The service received the order and then did not answer.");
        eprintln!("Whether it pressed is unknown. I do not repeat it,");
        eprintln!("because a second press would be a second effect.");
        eprintln!("Check with: rustdive replay");
        return Some(false);
    };

    // `ok` means "it worked". An action that was sent and changed nothing is
    // not the same as one that never went out — and both are not the same as
    // one the gate refused. Whoever summarizes the three as "error" has lost
    // the interesting case.
    if let Some(err) = done.get("error").and_then(|v| v.as_str()) {
        eprintln!("Nothing pressed: {err}");
        return Some(false);
    }

    println!(
        "Action   {} in {:.1} ms · posted {}",
        done["action"].as_str().unwrap_or(""),
        done["act_ms"].as_f64().unwrap_or(0.0),
        done["performed"].as_bool().unwrap_or(false),
    );
    println!(
        "  Intent {} · exact {} · target node {} · focus {}",
        if done["intent_changed"].as_bool() == Some(true) {
            "changed"
        } else {
            "equal"
        },
        if done["exact_changed"].as_bool() == Some(true) {
            "changed"
        } else {
            "equal"
        },
        if done["node_gone"].as_bool() == Some(true) {
            "gone"
        } else {
            "still there"
        },
        if done["focus_changed"].as_bool() == Some(true) {
            "changed"
        } else {
            "equal"
        },
    );
    if let Some(j) = done.get("journal").and_then(|v| v.as_str()) {
        if j != "ok" {
            eprintln!("Journal: {j} — this step is not proven.");
        }
    }

    if done["green"].as_bool() == Some(true) {
        println!("Result green — the action took effect. ({total_ms:.1} ms total)");
        Some(true)
    } else {
        println!(
            "Result red — silent no-op. That is the case a click without a \
             postcondition does not notice. ({total_ms:.1} ms total)"
        );
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_lives_in_the_user_directory_not_in_tmp() {
        let p = socket_path();
        let s = p.to_string_lossy();
        assert!(s.ends_with("rustdive.sock"), "{s}");
        // A fixed path in /tmp would be reachable for other accounts. The old
        // test let exactly that through, because it accepted "or /tmp" — it
        // claimed the opposite of what it checked.
        assert!(!s.starts_with("/tmp/"), "not in /tmp: {s}");
    }

    #[test]
    fn unknown_operation_is_reported_not_swallowed() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        };
        let r = dispatch(&json!({"op": "doesnotexist"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("doesnotexist"));
    }

    /// The branch must exist and answer cleanly without pid — otherwise `run`
    /// via the service fails on an unknown operation.
    #[test]
    fn resolve_without_pid_is_an_error_and_no_crash() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        };
        let r = dispatch(&json!({"op": "resolve"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("pid"));
    }

    #[test]
    fn missing_pid_is_an_error_and_no_crash() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        };
        let r = dispatch(&json!({"op": "capture"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("pid"));
    }

    fn leerer_zustand() -> State {
        State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        }
    }

    #[test]
    fn ein_toter_prozess_bekommt_keinen_griff() {
        // The check stands BEFORE the attach. Earlier, it attached first and
        // never checked whether the number still means the same process: a
        // reused pid would have yielded a grip on a foreign program, with our
        // permission.
        let mut state = leerer_zustand();
        let r = state.handle(999_999);
        assert!(r.is_err());
        assert!(r.err().unwrap().contains("is not running"));
        assert!(state.handles.is_empty(), "no grip for a dead process");
    }

    #[test]
    fn hello_reports_version_and_all_ops() {
        let mut state = leerer_zustand();
        let r = dispatch(&json!({"op": "hello"}), &mut state);
        assert_eq!(r["ok"], json!(true));
        assert_eq!(r["proto"], json!(PROTO));
        let ops: Vec<&str> = r["ops"]
            .as_array()
            .expect("ops is a list")
            .iter()
            .map(|v| v.as_str().unwrap_or(""))
            .collect();
        assert_eq!(ops, OPS.to_vec());
        assert_eq!(r["pid"], json!(std::process::id()));
    }

    #[test]
    fn unknown_op_names_version_and_op_list() {
        // The actual purpose: a message from which one can read the state of the
        // service, instead of reading "unknown operation" and believing a typo.
        // The error carries its answer itself.
        let mut state = leerer_zustand();
        let r = dispatch(&json!({"op": "doesnotexist"}), &mut state);
        assert_eq!(r["err"], json!("unknown_op"));
        assert_eq!(r["op"], json!("doesnotexist"));
        assert_eq!(r["proto"], json!(PROTO));
        assert_eq!(r["ops"].as_array().map(|a| a.len()), Some(OPS.len()));
        assert_eq!(r["pid"], json!(std::process::id()));
    }

    #[test]
    fn ops_are_sorted_and_unique() {
        // Sorted, so the list stays readable in a message; unique, so that one
        // entry does not claim two truths.
        let mut sorted = OPS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, OPS.to_vec());
        assert!(!OPS.is_empty());
        assert!(OPS.contains(&"hello"));
    }

    #[test]
    fn locale_accepts_both_spellings_and_rejects_the_rest() {
        assert_eq!(normalize_locale("de_DE").as_deref(), Some("de-DE"));
        assert_eq!(normalize_locale("  en-US ").as_deref(), Some("en-US"));
        assert_eq!(normalize_locale("fr"), Some("fr".to_string()));
        assert_eq!(normalize_locale(""), None);
        assert_eq!(normalize_locale("deutsch"), None);
        assert_eq!(normalize_locale("de-DE-x"), None);
    }

    #[test]
    fn language_list_is_read_from_the_first_entry() {
        let raw = "(\n    \"fr-FR\",\n    \"en-US\"\n)";
        assert_eq!(first_quoted(raw).as_deref(), Some("fr-FR"));
        assert_eq!(first_quoted("(\n)"), None);
    }

    #[test]
    fn locale_choice_always_answers_with_a_usable_locale() {
        // Reads the real system default on purpose, so the assertion stays
        // weak: what matters is that there is always a usable answer.
        let (locale, source) = locale_choice();
        assert!(has_locale_shape(&locale), "{locale}");
        assert!(matches!(source, "system" | "fallback" | "RUSTDIVE_LOCALE"));
    }

    #[test]
    fn every_op_does_not_hit_the_unknown_branch() {
        // The drift test that a JSON schema does not do better either: an op
        // that is in OPS but missing from the match must stand out.
        //
        // `type` is not called. It types into the frontmost window, and a test
        // that types into a real window is no test any more. The price is that
        // exactly this one op is not covered — that is better than a test that
        // can do damage when it runs.
        let mut state = leerer_zustand();
        let geprueft: Vec<&str> = OPS.iter().copied().filter(|o| *o != "type").collect();
        assert_eq!(geprueft.len(), OPS.len() - 1);
        for op in geprueft {
            let r = dispatch(&json!({"op": op}), &mut state);
            assert_ne!(
                r["err"],
                json!("unknown_op"),
                "op missing from the match: {op}"
            );
        }
    }
}
