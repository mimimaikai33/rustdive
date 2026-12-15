//! The window.
//!
//! What this program is: a page in a WKWebView, fed by the service. It shows
//! what the tool is doing — reachable, how fast, which brake, which models — the
//! last thing the journal recorded, and it takes a goal: the person names an app
//! and a sentence, and `run` does the rest through the same gate the command line
//! uses. The window makes no decision of its own; it asks the service.
//!
//! The goal comes back as a URL fragment rather than through a script message
//! handler, and `objc.rs::Fenster::adresse` is where it is read. See the comment
//! there for why.
//!
//! The thread split is the same as in the menu bar: `serve::request` waits up to
//! 120 s, so it never runs on the thread that owns the window. A closed window
//! ends the process — the one thing the loop must not survive.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The window is macOS only. The command line is not.");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod objc;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::sync::mpsc;
    use std::time::Duration;

    let page = seite();
    let fenster = match objc::Fenster::neu("RustDive", &page, 1040.0, 700.0) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("No window: {e}");
            return std::process::ExitCode::from(1);
        }
    };

    // What the last goal did. Written by the worker, read by the poll: a run
    // takes seconds, and a window that freezes for them is a window nobody
    // trusts twice.
    let bericht = std::sync::Arc::new(std::sync::Mutex::new(String::new()));

    // The change stream of the app the picker points at. Its producer is a child
    // process on a thread of its own, so the window never waits on a tree read.
    let stream = live::Stream::new();
    live::supervise(stream.clone());

    // The poll runs off the main thread: a service that does not answer must not
    // freeze the window, and it must not delay the first paint either.
    let (tx, rx) = mpsc::channel::<String>();
    let bericht_fuer_poll = std::sync::Arc::clone(&bericht);
    let stream_fuer_poll = stream.clone();
    std::thread::spawn(move || {
        loop {
            let snapshot = zustand(&bericht_fuer_poll, &stream_fuer_poll);
            if tx.send(snapshot).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });

    // First paint, before the first answer: a page that says "reading" instead of
    // one that shows zeros for facts it does not have.
    fenster.js("window.rd && window.rd.loading()");

    let mut ticks = 0u32;
    loop {
        if !fenster.offen() {
            // Before anything else: a producer must not outlive the window that
            // shows it. The one exit that cannot do this is the process being
            // killed outright, which no cleanup in here could survive either.
            stream.shutdown();
            return std::process::ExitCode::SUCCESS;
        }
        while let Ok(state) = rx.try_recv() {
            fenster.js(&format!("window.rd && window.rd.update({state})"));
        }
        if let Some(url) = fenster.adresse() {
            if let Some((pid, goal)) = auftrag(&url) {
                // Cleared before the run starts, so the same goal cannot be read
                // twice from a URL that is still there on the next tick.
                fenster.js("history.replaceState(null, '', location.pathname)");
                // A goal is aimed at the app in the picker, so the stream follows
                // it: the panel then shows the changes that led to the run.
                stream.choose(pid);
                let bericht = std::sync::Arc::clone(&bericht);
                std::thread::spawn(move || {
                    let ok = rustdive::run::run(pid, &goal, true, 180);
                    let mut slot = bericht.lock().unwrap_or_else(|e| e.into_inner());
                    *slot = if ok {
                        format!("done · {goal}")
                    } else {
                        format!("not done · {goal} — see the journal")
                    };
                });
            } else if let Some(pid) = live::asked(&url) {
                // The picker moved. The old producer dies here, on this thread,
                // because the supervisor may be blocked reading its pipe.
                fenster.js("history.replaceState(null, '', location.pathname)");
                stream.choose(pid);
            }
        }
        // 50 ms: fast enough that a click feels immediate, slow enough that an
        // idle window costs nothing measurable.
        fenster.takt(0.05);
        ticks = ticks.wrapping_add(1);
        if ticks % 20 == 0 && !fenster.offen() {
            stream.shutdown();
            return std::process::ExitCode::SUCCESS;
        }
    }
}

/// The page: in the bundle's Resources, or the source tree when run from `cargo`.
#[cfg(target_os = "macos")]
fn seite() -> String {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("../Resources/ui.html"));
            candidates.push(dir.join("ui.html"));
        }
    }
    candidates.push(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/index.html"));
    for c in candidates {
        if c.exists() {
            return c.to_string_lossy().to_string();
        }
    }
    // Nothing found: the window would be blank, which looks like a bug in the
    // page and is in truth a bug in the packaging. Say so on the terminal.
    eprintln!("ui.html not found next to the program or in the source tree.");
    String::from("/dev/null")
}

/// The goal a page submitted, if its address carries one.
///
/// Splitting is deliberate: the fragment is `rd-run:` + URL-encoded JSON. A
/// plain string would break on the first `#` or `&` in a sentence, and sentences
/// have those.
#[cfg(target_os = "macos")]
fn auftrag(url: &str) -> Option<(i32, String)> {
    let fragment = url.split_once("#rd-run:")?.1;
    let json = serde_json::from_str::<serde_json::Value>(&entkodiere(fragment)).ok()?;
    let pid = json.get("pid")?.as_i64()? as i32;
    let goal = json.get("goal")?.as_str()?.trim().to_string();
    if pid <= 0 || goal.is_empty() {
        return None;
    }
    Some((pid, goal))
}

/// `%20` and `+` back to what was typed. Only what `encodeURIComponent` produces
/// is decoded, so a literal `%` in the JSON cannot be mangled by accident.
#[cfg(target_os = "macos")]
fn entkodiere(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Everything the page shows, as one JSON object.
#[cfg(target_os = "macos")]
fn zustand(bericht: &std::sync::Arc<std::sync::Mutex<String>>, stream: &live::Stream) -> String {
    use std::time::Instant;

    let t0 = Instant::now();
    let ping = rustdive::serve::request(&serde_json::json!({"op": "ping"}));
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let stopped = rustdive::serve::request(&serde_json::json!({"op": "stopped"}));
    let trust = rustdive::serve::request(&serde_json::json!({"op": "trust"}));

    let (embed, embed_source, _) = rustdive::config::resolve_embed();
    let (llm, llm_source, _) = rustdive::config::resolve_llm();

    let bremse = stopped
        .as_ref()
        .and_then(|v| v.get("stopped"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let bremsgrund = stopped
        .as_ref()
        .and_then(|v| v.get("reason"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let erreichbar = ping.is_some();
    let version = ping
        .as_ref()
        .and_then(|v| v.get("version"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let captures = ping
        .as_ref()
        .and_then(|v| v.get("captures"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let ax = trust
        .as_ref()
        .and_then(|v| v.get("accessibility"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let screen = trust
        .as_ref()
        .and_then(|v| v.get("screen_recording"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let journal = journal_tail();

    // Which app a goal would go to. From the same window list `run` uses when it
    // is given no pid, so the picker cannot offer an app the tool would not pick.
    let apps = rustdive::serve::request(&serde_json::json!({"op": "apps"}));
    let own = std::process::id() as i64;
    let apps = apps
        .as_ref()
        .and_then(|v| v.get("apps"))
        .and_then(|v| v.as_array())
        .map(|list| {
            // This window is an app with a window like any other, and the service
            // can only filter itself. Aiming a goal at the tool's own window is
            // the one target that can never be right — so it goes, here, where
            // the own pid is known.
            list.iter()
                .filter(|a| a.get("pid").and_then(|p| p.as_i64()) != Some(own))
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let report = bericht
        .lock()
        .map(|s| s.clone())
        .unwrap_or_else(|e| e.into_inner().clone());

    // The stream names the app the picker chose, from that same list, so the
    // panel cannot show a name the picker would not offer.
    let stream = stream.json(
        apps.iter()
            .find(|a| a.get("pid").and_then(|p| p.as_i64()) == stream.pid().map(i64::from))
            .and_then(|a| a.get("name"))
            .and_then(|n| n.as_str()),
    );

    serde_json::json!({
        "reachable": erreichbar,
        "version": version,
        "round_ms": (round_ms * 10.0).round() / 10.0,
        "captures": captures,
        "brake": bremse,
        "brake_reason": bremsgrund,
        "permissions": { "accessibility": ax, "screen": screen },
        "embed": { "label": embed.label(), "source": embed_source },
        "llm": match llm {
            Some(m) => serde_json::json!({
                "label": format!("{} · {}", m.url, m.model),
                "source": llm_source,
            }),
            None => serde_json::json!(null),
        },
        "journal": journal,
        "apps": apps,
        "stream": stream,
        "report": report,
    })
    .to_string()
}

/// The last few journal entries, oldest first.
///
/// Read from the file, not from the service: a window that shows nothing when the
/// service hangs is the one moment the journal is worth most.
#[cfg(target_os = "macos")]
fn journal_tail() -> Vec<serde_json::Value> {
    use std::io::{BufRead, BufReader};

    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let path =
        std::path::PathBuf::from(home).join("Library/Application Support/rustdive/journal.jsonl");
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let lines: Vec<String> = BufReader::new(file).lines().map_while(Result::ok).collect();
    lines
        .iter()
        .rev()
        .take(8)
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| {
            // The journal has no timestamp: `seq`, `kind`, `payload`, the two
            // hashes. A window that invented a time would be the only place in
            // this project that shows a number it does not have.
            serde_json::json!({
                "kind": v.get("kind").and_then(|k| k.as_str()).unwrap_or("?"),
                "seq": v.get("seq").and_then(|s| s.as_u64()).unwrap_or(0),
                "note": v
                    .get("payload")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(96)
                    .collect::<String>(),
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn a_submitted_goal_survives_encoding() {
        // What the page builds with encodeURIComponent, from
        // {"pid":679,"goal":"open a window & save"}
        let url = "file:///Users/x/ui.html#rd-run:%7B%22pid%22%3A679%2C%22goal%22%3A%22open%20a%20window%20%26%20save%22%7D";
        assert_eq!(
            auftrag(url),
            Some((679, "open a window & save".to_string()))
        );
    }

    #[test]
    fn an_address_without_a_goal_is_no_goal() {
        assert_eq!(auftrag("file:///Users/x/ui.html"), None);
        assert_eq!(auftrag("file:///Users/x/ui.html#rd-run:"), None);
        // A pid of zero or a missing goal must not reach `run`.
        assert_eq!(
            auftrag("file:///x#rd-run:%7B%22pid%22%3A0%2C%22goal%22%3A%22a%22%7D"),
            None
        );
        assert_eq!(
            auftrag("file:///x#rd-run:%7B%22pid%22%3A679%2C%22goal%22%3A%22%20%22%7D"),
            None
        );
    }

    #[test]
    fn decoding_leaves_what_it_does_not_understand() {
        assert_eq!(entkodiere("open%20a%20window"), "open a window");
        assert_eq!(entkodiere("100%25"), "100%");
        assert_eq!(entkodiere("50%"), "50%");
        assert_eq!(entkodiere("%zz"), "%zz");
        assert_eq!(entkodiere("a+b"), "a b");
    }
}
