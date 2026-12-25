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
mod hud;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod objc;

/// One window, ever.
///
/// The bundle can be opened twice — from the Dock, from a terminal, from a
/// script — and two windows would be two polls against one service and two
/// journal tails, with no way to tell which one the person is looking at. The
/// lock is the same mechanism the journal uses: an exclusive lock on a file,
/// released by the kernel when the process ends, so a window that crashed does
/// not leave a lock behind that stops the next start.
///
/// `None` means: somebody else holds it. That is not an error — it is the
/// answer "the window you are looking for already exists".
#[cfg(target_os = "macos")]
fn window_lock() -> Option<std::fs::File> {
    let path = rustdive::serve::journal_path().with_file_name("window.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

#[cfg(target_os = "macos")]
const SETTINGS_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Settings are expensive to resolve but change rarely. The poll shares this
/// cache with the command handler: every UI command invalidates it immediately,
/// external config edits are caught by mtime, and external Keychain changes are
/// bounded by a short TTL.
#[cfg(target_os = "macos")]
struct SettingsCache {
    modified: Option<std::time::SystemTime>,
    refreshed: std::time::Instant,
    value: Option<std::sync::Arc<serde_json::Value>>,
}

#[cfg(target_os = "macos")]
impl Default for SettingsCache {
    fn default() -> Self {
        Self {
            modified: None,
            refreshed: std::time::Instant::now(),
            value: None,
        }
    }
}

#[cfg(target_os = "macos")]
impl SettingsCache {
    fn get(&mut self) -> std::sync::Arc<serde_json::Value> {
        let modified = std::fs::metadata(rustdive::config::config_path())
            .and_then(|m| m.modified())
            .ok();
        self.get_with(modified, settings_json)
    }

    fn get_with(
        &mut self,
        modified: Option<std::time::SystemTime>,
        load: impl FnOnce() -> serde_json::Value,
    ) -> std::sync::Arc<serde_json::Value> {
        if self.needs_refresh(modified) {
            self.value = Some(std::sync::Arc::new(load()));
            self.modified = modified;
            self.refreshed = std::time::Instant::now();
        }
        self.value
            .as_ref()
            .expect("a settings load always fills the cache")
            .clone()
    }

    fn needs_refresh(&self, modified: Option<std::time::SystemTime>) -> bool {
        self.value.is_none()
            || self.modified != modified
            || self.refreshed.elapsed() >= SETTINGS_TTL
    }

    fn invalidate(&mut self) {
        self.value = None;
    }
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::sync::mpsc;
    use std::time::Duration;

    // The floating composer: one binary, two shells. `--hud` is the small
    // voice-first panel; without it this is the window.
    if std::env::args().skip(1).any(|a| a == "--hud") {
        return hud::run();
    }

    // Held for the life of the process, dropped only by the kernel.
    let Some(_only_window) = window_lock() else {
        eprintln!("The window is already open — there is one, and this would be the second.");
        eprintln!("It is in the Dock under RustDive; the menu bar shows it with ⌥⌘R.");
        return std::process::ExitCode::SUCCESS;
    };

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
    let workspace = std::sync::Arc::new(std::sync::Mutex::new(Workspace::default()));

    // The change stream of the app the picker points at. Its producer is a child
    // process on a thread of its own, so the window never waits on a tree read.
    let stream = live::Stream::new();
    live::supervise(stream.clone());

    // The poll runs off the main thread: a service that does not answer must not
    // freeze the window, and it must not delay the first paint either.
    let (tx, rx) = mpsc::channel::<String>();
    let bericht_fuer_poll = std::sync::Arc::clone(&bericht);
    let workspace_fuer_poll = std::sync::Arc::clone(&workspace);
    let stream_fuer_poll = stream.clone();
    let settings_cache = std::sync::Arc::new(std::sync::Mutex::new(SettingsCache::default()));
    let settings_fuer_poll = std::sync::Arc::clone(&settings_cache);
    std::thread::spawn(move || {
        loop {
            let settings = settings_fuer_poll
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get();
            // One tail per cycle, shared by the status and the workspace.
            let journal = journal_tail();
            let mut snapshot: serde_json::Value = serde_json::from_str(&zustand(
                &bericht_fuer_poll,
                &stream_fuer_poll,
                &settings,
                &journal,
            ))
            .unwrap_or_else(|_| serde_json::json!({}));
            let active = workspace_fuer_poll
                .lock()
                .ok()
                .map(|w| {
                    let active = w.busy();
                    snapshot["workspace"] = w.json(&journal, &settings);
                    active
                })
                .unwrap_or(false);
            let text = snapshot.to_string();
            if tx.send(text).is_err() {
                return;
            }
            std::thread::sleep(if active {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(500)
            });
        }
    });

    // First paint, before the first answer: a page that says "reading" instead of
    // one that shows zeros for facts it does not have.
    fenster.js("window.rd && window.rd.loading()");

    let mut ticks = 0u32;
    loop {
        if objc::nimm_quit() {
            match rustdive::session::quit_current_bundle() {
                Ok(_) => {
                    stream.shutdown();
                    return std::process::ExitCode::SUCCESS;
                }
                Err(e) => eprintln!("RustDive could not finish quitting: {e}"),
            }
        }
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
            if let Some(command) = cmd(&url) {
                settings_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .invalidate();
                fenster.js("history.replaceState(null, '', location.pathname)");
                match command {
                    Cmd::Approve {
                        nonce,
                        allow,
                        confirm_irreversible,
                    } => {
                        let reply = rustdive::serve::request(&serde_json::json!({
                            "op": "approve",
                            "nonce": nonce,
                            "allow": allow,
                            "confirm_irreversible": confirm_irreversible,
                        }));
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        ws.resolve_pending(&nonce);
                        let msg = if reply
                            .as_ref()
                            .and_then(|v| v.get("ok"))
                            .and_then(|v| v.as_bool())
                            == Some(true)
                        {
                            if allow {
                                "Approved — you can press again."
                            } else {
                                "Denied — nothing was pressed."
                            }
                        } else {
                            reply
                                .as_ref()
                                .and_then(|v| v.get("error"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Approval failed")
                        };
                        ws.push("system", msg, "approval");
                        ws.note = msg.to_string();
                    }
                    Cmd::Stop { clear } => {
                        let reply = rustdive::serve::stop_lockfree(clear, "human");
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        ws.note = if clear {
                            "Brake cleared."
                        } else {
                            "Stopped. Nothing is pressed."
                        }
                        .to_string();
                        let note = ws.note.clone();
                        ws.push("system", &note, "brake");
                        let _ = reply;
                    }
                    Cmd::Trust { prompt } => {
                        let reply = rustdive::serve::request(
                            &serde_json::json!({"op": "trust", "prompt": prompt}),
                        );
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        ws.note = "Permission status refreshed.".to_string();
                        let _ = reply;
                    }
                    Cmd::Plan { pid, goal } => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        ws.push("user", &goal, "plan");
                        if !rustdive::chat::wants_action(&goal) {
                            // A question, not an action: the local chat model
                            // answers it (or Apple's on-device model when no
                            // role is set). Nothing is pressed, no plan.
                            ws.note = "Answering…".to_string();
                            drop(ws);
                            let answered = rustdive::llm::answer(&goal);
                            let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                            match answered {
                                Ok((text, source)) => {
                                    ws.note = format!("Answered · {source}");
                                    let note = ws.note.clone();
                                    ws.push("assistant", &text, "answer");
                                    ws.push("system", &note, "answer");
                                }
                                Err(e) => {
                                    ws.note = format!("No answer: {e}");
                                    let note = ws.note.clone();
                                    ws.push("assistant", &note, "error");
                                }
                            }
                            continue;
                        }
                        if pid <= 0 {
                            // An action needs a target. The picker can be empty
                            // when no other app has a window open.
                            ws.note = "Choose an app first — an action needs a target.".to_string();
                            let note = ws.note.clone();
                            ws.push("assistant", &note, "error");
                            continue;
                        }
                        match plan_for(pid, &goal) {
                            Ok(plan) => {
                                ws.last_plan = Some(plan.clone());
                                ws.note = "Plan ready — nothing was pressed.".to_string();
                                let note = ws.note.clone();
                                ws.push("assistant", &note, "plan");
                            }
                            Err(e) => {
                                ws.last_plan = None;
                                ws.note = format!("Plan failed: {e}");
                                let note = ws.note.clone();
                                ws.push("assistant", &note, "error");
                            }
                        }
                    }
                    Cmd::Press { pid, id, approval } => {
                        let mut req = serde_json::json!({"op": "press", "pid": pid, "id": id, "confirm": true});
                        if let Some(nonce) = approval {
                            req["approval"] = serde_json::json!(nonce);
                        }
                        let reply = rustdive::serve::request(&req);
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        if reply
                            .as_ref()
                            .and_then(|v| v.get("approval_required"))
                            .and_then(|v| v.as_bool())
                            == Some(true)
                        {
                            if let Some(v) = reply.as_ref() {
                                ws.pending_for(v);
                            }
                            ws.note = reply
                                .as_ref()
                                .and_then(|v| v.get("error"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Approval required")
                                .to_string();
                            let note = ws.note.clone();
                            ws.push("assistant", &note, "approval");
                        } else if reply
                            .as_ref()
                            .and_then(|v| v.get("ok"))
                            .and_then(|v| v.as_bool())
                            == Some(true)
                        {
                            ws.note = "Pressed.".to_string();
                            ws.last_result = reply.clone();
                            ws.push("assistant", "Pressed.", "result");
                        } else {
                            ws.note = reply
                                .as_ref()
                                .and_then(|v| v.get("error"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("Press failed")
                                .to_string();
                            ws.last_result = reply.clone();
                            let note = ws.note.clone();
                            ws.push("assistant", &note, "error");
                        }
                    }
                    Cmd::Run { pid, goal } => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        ws.push("user", &goal, "run");
                        ws.note = "Running — see journal.".to_string();
                        let bericht = std::sync::Arc::clone(&bericht);
                        stream.choose(pid);
                        std::thread::spawn(move || {
                            let ok = rustdive::run::run(pid, &goal, true, 180);
                            let mut slot = bericht.lock().unwrap_or_else(|e| e.into_inner());
                            *slot = if ok {
                                format!("done · {goal}")
                            } else {
                                format!("not done · {goal} — see the journal")
                            };
                        });
                    }
                    Cmd::ResetMemory => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match rustdive::serve::request_memory_reset() {
                            Ok(_) => {
                                ws.messages.clear();
                                ws.pending.clear();
                                ws.last_plan = None;
                                ws.last_result = None;
                                ws.note = "Memory cleared — new session.".to_string();
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                            Err(e) => {
                                ws.note = format!("Not cleared: {e}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                    }
                    Cmd::Setting { key, value } => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match rustdive::config::apply_setting(&key, value.as_deref()) {
                            Ok(what) => {
                                ws.note = format!("Saved · {what}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                            Err(e) => {
                                ws.note = format!("Not saved: {e}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                    }
                    Cmd::WorkflowDelete { goal } => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        let msg = match rustdive::workflows::delete(&goal) {
                            Ok(true) => format!("Workflow forgotten · {goal}"),
                            Ok(false) => format!("No recorded workflow · {goal}"),
                            Err(e) => format!("Not forgotten: {e}"),
                        };
                        ws.note = msg.clone();
                        ws.push("system", &msg, "workflow");
                    }
                    Cmd::WorkflowClear => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        let msg = match rustdive::workflows::clear() {
                            Ok(n) => format!("Forgot {n} recorded workflow(s)."),
                            Err(e) => format!("Not cleared: {e}"),
                        };
                        ws.note = msg.clone();
                        ws.push("system", &msg, "workflow");
                    }
                    Cmd::Refresh => {}
                    Cmd::OnboardingDone => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match mark_onboarding_done() {
                            Ok(()) => {
                                ws.note = "Onboarding complete — welcome to RustDive.".to_string();
                                let note = ws.note.clone();
                                ws.push("system", &note, "onboarding");
                            }
                            Err(e) => {
                                ws.note = format!("Could not save onboarding state: {e}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                    }
                    Cmd::SetKey {
                        role,
                        provider,
                        key,
                    } => {
                        // The key goes straight to the Keychain. It is never
                        // written to the config file, never included in a
                        // workspace message, and never echoed back to the page.
                        // The page clears its input field on send; the host
                        // does not retain the key beyond this call.
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match rustdive::keychain::store(&role, &provider, &key) {
                            Ok(()) => {
                                let prov = if provider.is_empty() {
                                    String::new()
                                } else {
                                    format!(" ({provider})")
                                };
                                ws.note = format!("Key for {role}{prov} stored in the Keychain.");
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                            Err(e) => {
                                // The error from `security` names the service
                                // and account, never the key.
                                ws.note = format!("Key not stored: {e}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                        // Drop the key from memory as soon as the store call
                        // returns; it is not kept in any longer-lived binding.
                        drop(key);
                    }
                    Cmd::TestConnection { role } => {
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        ws.note = format!("Testing {role}…");
                        let note = ws.note.clone();
                        ws.push("system", &note, "setting");
                        drop(ws);
                        // Resolve the model (which reads the key from the
                        // Keychain server-side) and make one short round trip.
                        // The key never transits the page.
                        let model = match role.as_str() {
                            "llm" => rustdive::config::resolve_llm().0,
                            "planner" => rustdive::config::resolve_planner().0,
                            "decider" => rustdive::config::resolve_decider().0,
                            "vision" => rustdive::config::resolve_vision().0,
                            "caption" => rustdive::config::resolve_caption().0,
                            "embed" => {
                                let (cfg, _) = rustdive::config::Config::load();
                                cfg.embed
                            }
                            _ => None,
                        };
                        let result = match model {
                            Some(m) => rustdive::llm::test_connection(&m),
                            None => Err(format!("{role} is not configured")),
                        };
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match result {
                            Ok(answer) => {
                                let detail = answer.chars().take(120).collect::<String>();
                                ws.note = format!("{role} OK · {detail}");
                                ws.last_test_result = Some(serde_json::json!({
                                    "ok": true,
                                    "role": role,
                                    "detail": detail,
                                }));
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                            Err(e) => {
                                let detail = e.chars().take(200).collect::<String>();
                                ws.note = format!("{role} failed: {detail}");
                                ws.last_test_result = Some(serde_json::json!({
                                    "ok": false,
                                    "role": role,
                                    "detail": detail,
                                }));
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                    }
                    Cmd::SetModel {
                        role,
                        provider,
                        model,
                        url,
                    } => {
                        // Validated at the bridge and again in
                        // `set_model_from_ui`. The key is never part of this
                        // op — it goes through `set-key` into the Keychain.
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match rustdive::config::set_model_from_ui(
                            &role,
                            &provider,
                            &model,
                            url.as_deref(),
                        ) {
                            Ok(what) => {
                                ws.note = format!("Saved · {what}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                            Err(e) => {
                                ws.note = format!("Not saved: {e}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                    }
                    Cmd::SetupModel {
                        role,
                        provider,
                        model,
                        url,
                        key,
                        test,
                    } => {
                        // Atomarer Setup-Flow: Config speichern, Key in die
                        // Keychain, Verbindung testen — in einem Op, damit
                        // die location.hash-Race-Condition nicht zuschlägt.
                        // Debug-Ausgaben auf stderr, damit ein still
                        // scheiternder Schritt sichtbar wird.
                        // Kein `continue` in diesem Handler: es würde den
                        // Loop-Takt (fenster.takt) überspringen.
                        eprintln!("[setup-model] start role={role} provider={provider} model={model} url={url:?} has_key={} test={test}", key.is_some());
                        let mut step_ok = true;
                        {
                            let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());

                            // Schritt 1: Config speichern (ohne Key).
                            match rustdive::config::set_model_from_ui(
                                &role,
                                &provider,
                                &model,
                                url.as_deref(),
                            ) {
                                Ok(what) => {
                                    eprintln!("[setup-model] config saved: {what}");
                                    ws.note = format!("Saved · {what}");
                                }
                                Err(e) => {
                                    eprintln!("[setup-model] config FAILED: {e}");
                                    ws.note = format!("Not saved: {e}");
                                    ws.last_test_result = Some(serde_json::json!({
                                        "ok": false,
                                        "role": role,
                                        "detail": format!("Config nicht gespeichert: {e}"),
                                    }));
                                    let note = ws.note.clone();
                                    ws.push("system", &note, "error");
                                    step_ok = false;
                                }
                            }

                            // Schritt 2: Key in die Keychain (falls angegeben
                            // und Config-Save erfolgreich).
                            if step_ok
                                && let Some(k) = key.as_deref() {
                                    match rustdive::keychain::store(&role, &provider, k) {
                                        Ok(()) => {
                                            eprintln!("[setup-model] keychain store OK for {role}:{provider}");
                                            ws.note = format!("Key für {role} gespeichert.");
                                        }
                                        Err(e) => {
                                            eprintln!("[setup-model] keychain FAILED: {e}");
                                            ws.note = format!("Key nicht gespeichert: {e}");
                                            ws.last_test_result = Some(serde_json::json!({
                                                "ok": false,
                                                "role": role,
                                                "detail": format!("Keychain: {e}"),
                                            }));
                                            let note = ws.note.clone();
                                            ws.push("system", &note, "error");
                                            step_ok = false;
                                        }
                                    }
                                }
                            if step_ok {
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                        }

                        // Schritt 3: Verbindung testen (falls gewünscht und
                        // vorherige Schritte erfolgreich).
                        if step_ok && test {
                            eprintln!("[setup-model] running test_connection for {role}");
                            let resolved = match role.as_str() {
                                "llm" => rustdive::config::resolve_llm().0,
                                "planner" => rustdive::config::resolve_planner().0,
                                "decider" => rustdive::config::resolve_decider().0,
                                "vision" => rustdive::config::resolve_vision().0,
                                "caption" => rustdive::config::resolve_caption().0,
                                "embed" => {
                                    let (cfg, _) = rustdive::config::Config::load();
                                    cfg.embed
                                }
                                _ => None,
                            };
                            let result = match resolved {
                                Some(m) => {
                                    eprintln!("[setup-model] resolved model: url={} model={} provider={} has_key={}", m.url, m.model, m.provider, m.api_key.is_some());
                                    rustdive::llm::test_connection(&m)
                                }
                                None => Err(format!("{role} ist nicht konfiguriert")),
                            };
                            let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                            match result {
                                Ok(answer) => {
                                    let detail = answer.chars().take(120).collect::<String>();
                                    eprintln!("[setup-model] test OK: {detail}");
                                    ws.note = format!("{role} OK · {detail}");
                                    ws.last_test_result = Some(serde_json::json!({
                                        "ok": true,
                                        "role": role,
                                        "detail": detail,
                                    }));
                                    let note = ws.note.clone();
                                    ws.push("system", &note, "setting");
                                }
                                Err(e) => {
                                    let detail = e.chars().take(200).collect::<String>();
                                    eprintln!("[setup-model] test FAILED: {detail}");
                                    ws.note = format!("{role} fehlgeschlagen: {detail}");
                                    ws.last_test_result = Some(serde_json::json!({
                                        "ok": false,
                                        "role": role,
                                        "detail": detail,
                                    }));
                                    let note = ws.note.clone();
                                    ws.push("system", &note, "error");
                                }
                            }
                        }
                    }
                    Cmd::ActivatePreset { preset } => {
                        // One atomic op: validate + apply + one save, server
                        // side. No test connection is made here — switching a
                        // preset only writes configuration; contacting the
                        // endpoint is the user's explicit later action.
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match rustdive::config::activate_preset(&preset) {
                            Ok(what) => {
                                ws.note = format!("Preset activated · {what}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                            Err(e) => {
                                ws.note = format!("Preset not activated: {e}");
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                    }
                    Cmd::TestPreset { preset } => {
                        // Same shape as TestConnection: note first, one short
                        // round trip, then the result. The endpoint comes from
                        // the config file, never from the page, and nothing is
                        // written to the config.
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        ws.note = format!("Testing preset {preset}…");
                        let note = ws.note.clone();
                        ws.push("system", &note, "setting");
                        drop(ws);
                        let result = rustdive::config::test_preset(&preset);
                        let mut ws = workspace.lock().unwrap_or_else(|e| e.into_inner());
                        match result {
                            Ok(answer) => {
                                let detail = answer.chars().take(160).collect::<String>();
                                ws.note = format!("Preset OK · {detail}");
                                ws.last_test_result = Some(serde_json::json!({
                                    "ok": true,
                                    "role": format!("Preset {preset}"),
                                    "detail": detail,
                                }));
                                let note = ws.note.clone();
                                ws.push("system", &note, "setting");
                            }
                            Err(e) => {
                                let detail = e.chars().take(200).collect::<String>();
                                ws.note = format!("Preset test failed: {detail}");
                                ws.last_test_result = Some(serde_json::json!({
                                    "ok": false,
                                    "role": format!("Preset {preset}"),
                                    "detail": detail,
                                }));
                                let note = ws.note.clone();
                                ws.push("system", &note, "error");
                            }
                        }
                    }
                }
            } else if let Some((pid, goal)) = auftrag(&url) {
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
        if ticks.is_multiple_of(20) && !fenster.offen() {
            stream.shutdown();
            return std::process::ExitCode::SUCCESS;
        }
    }
}

#[cfg(target_os = "macos")]
fn plan_for(pid: i32, goal: &str) -> Result<serde_json::Value, String> {
    let scale = rustdive_mac::display_scale_checked()?;
    let handle = rustdive_mac::ax::AppHandle::attach(pid, scale).map_err(|e| e.to_string())?;
    let tree = handle.capture().map_err(|e| e.to_string())?;
    let menus = handle.menu_nodes().unwrap_or_default();
    Ok(rustdive::chat::preview_plan(pid, goal, &tree.nodes, &menus))
}

#[cfg(target_os = "macos")]
fn settings_json() -> serde_json::Value {
    let (cfg, err) = rustdive::config::Config::load();
    let mask = |m: &Option<rustdive::config::Model>, role: &str| -> serde_json::Value {
        match m {
            Some(m) => {
                // One presence check per role and snapshot, not one for the
                // masked label and another for `has_key`.
                let keychain_has =
                    m.api_key.is_none() && rustdive::keychain::exists(role, &m.provider);
                let key = if m.api_key.is_some() {
                    m.shown_key()
                } else if keychain_has {
                    "set".to_string()
                } else {
                    "none".to_string()
                };
                serde_json::json!({
                    "url": m.url,
                    "model": m.model,
                    "enabled": m.enabled,
                    "kind": m.kind,
                    "provider": m.provider,
                    "key": key,
                    "has_key": m.api_key.is_some() || keychain_has,
                })
            }
            None => serde_json::Value::Null,
        }
    };
    let (embed, embed_source, _) = rustdive::config::resolve_embed();
    let (llm, llm_source, _) = rustdive::config::resolve_llm();
    let (planner, _, _) = rustdive::config::resolve_planner();
    let planner_fallback = rustdive::config::resolve_planner_fallback();
    let (decider, _, _) = rustdive::config::resolve_decider();
    serde_json::json!({
        "embed": mask(&cfg.embed, "embed"),
        "llm": mask(&cfg.llm, "llm"),
        "planner": mask(&cfg.planner, "planner"),
        "decider": mask(&cfg.decider, "decider"),
        "vision": mask(&cfg.vision, "vision"),
        "caption": mask(&cfg.caption, "caption"),
        "embed_status": {"label": embed.label(), "source": embed_source},
        "llm_status": match &llm {
            Some(m) => serde_json::json!({
                "label": format!("{} · {}", m.url, m.model),
                "source": llm_source,
            }),
            None => serde_json::Value::Null,
        },
        "resolved_embed": {"host": embed.host, "port": embed.port, "model": embed.model},
        "resolved_llm": llm.map(|m| serde_json::json!({"url": m.url, "model": m.model, "provider": m.provider})),
        "resolved_planner": planner.map(|m| serde_json::json!({"url": m.url, "model": m.model, "provider": m.provider})),
        "resolved_planner_fallback": planner_fallback.map(|m| serde_json::json!({"url": m.url, "model": m.model})),
        "planner_timeout_s": rustdive::config::planner_timeout().as_secs_f64(),
        "resolved_decider": decider.map(|m| serde_json::json!({"url": m.url, "model": m.model, "provider": m.provider})),
        "keychain_available": rustdive::keychain::available(),
        "providers": rustdive::config::PROVIDERS,
        "roles": rustdive::config::ROLES,
        "common_models": {
            "openai": rustdive::config::common_models("openai"),
            "anthropic": rustdive::config::common_models("anthropic"),
            "openrouter": rustdive::config::common_models("openrouter"),
            "ollama": rustdive::config::common_models("ollama"),
            "openai-compatible": rustdive::config::common_models("openai-compatible"),
        },
        "provider_default_urls": {
            "openai": rustdive::config::provider_default_url("openai"),
            "anthropic": rustdive::config::provider_default_url("anthropic"),
            "openrouter": rustdive::config::provider_default_url("openrouter"),
        },
        "prefs": {
            "instructions": rustdive::config::instructions().unwrap_or_default(),
            "pace": rustdive::config::setting("pace").unwrap_or_else(|| "normal".into()),
            "mode": rustdive::config::setting("mode").unwrap_or_else(|| "balanced".into()),
            "speak": rustdive::config::setting("speak").unwrap_or_else(|| "never".into()),
            "proactive": rustdive::config::setting("proactive").unwrap_or_else(|| "card".into()),
            "keep_focus": rustdive::config::setting("keep_focus").unwrap_or_else(|| "auto".into()),
            "workflow_recording": rustdive::config::setting("workflow_recording").unwrap_or_else(|| "on".into()),
            "fastpath": if rustdive::fastpath::enabled_with(
                cfg.extra.get("fastpath").and_then(serde_json::Value::as_str),
            ) { "on" } else { "off" },
            "planner_streaming": if rustdive::config::planner_streaming_with(
                cfg.extra.get("planner_streaming").and_then(serde_json::Value::as_str),
            ) { "on" } else { "off" },
            "read_ahead": match rustdive::read_ahead::mode_with(
                cfg.extra.get("read_ahead").and_then(serde_json::Value::as_str),
            ) {
                rustdive::read_ahead::Mode::Off => "off",
                rustdive::read_ahead::Mode::Local => "local",
                rustdive::read_ahead::Mode::Remote => "remote",
            },
            "hotkey": rustdive::config::setting("hotkey").unwrap_or_else(|| "ctrl+space".into()),
            "hotkey_hold": rustdive::config::setting("hotkey_hold").unwrap_or_else(|| "off".into()),
        },
        "presets": cfg
            .presets
            .iter()
            .map(|p| {
                serde_json::json!({
                    "id": p.id,
                    "name": p.name,
                    "roles": p.roles.keys().collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>(),
        "active_preset": cfg.active_preset.clone(),
        "error": err,
    })
}

/// The page: in the bundle's Resources, or the source tree when run from `cargo`.
#[cfg(target_os = "macos")]
fn seite() -> String {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("../Resources/ui.html"));
        candidates.push(dir.join("ui.html"));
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

/// A command sent by the workspace page through the `#rd-cmd:` fragment.
///
/// The page builds the JSON with `encodeURIComponent`; the host decodes it and
/// accepts only a small, explicit set of ops. This keeps the bridge simple
/// while ensuring a page cannot ask the host to run an arbitrary task.
#[derive(Debug, Clone, PartialEq)]
enum Cmd {
    Approve {
        nonce: String,
        allow: bool,
        confirm_irreversible: bool,
    },
    Stop {
        clear: bool,
    },
    Trust {
        prompt: bool,
    },
    Plan {
        pid: i32,
        goal: String,
    },
    Press {
        pid: i32,
        id: u64,
        approval: Option<String>,
    },
    Run {
        pid: i32,
        goal: String,
    },
    /// Change one of the personal preferences from the Settings view.
    Setting {
        key: String,
        value: Option<String>,
    },
    /// Clear the composer's session memory from the Settings view.
    ResetMemory,
    /// Forget one recorded workflow (by its goal).
    WorkflowDelete {
        goal: String,
    },
    /// Forget every recorded workflow.
    WorkflowClear,
    Refresh,
    /// Mark the first-run onboarding as finished. This is a flag of this
    /// window only — it must never open a path to changing model roles.
    OnboardingDone,
    /// Store an API key in the macOS Keychain for one role and provider.
    ///
    /// This is the one controlled exception to the webview lock: the page may
    /// hand a key to the host, which writes it straight into the Keychain. The
    /// key never reaches the config file, a log line or the workspace messages.
    /// Role and provider are validated against fixed allowlists in `cmd()`
    /// before this variant is constructed — a page cannot name an arbitrary
    /// Keychain account.
    SetKey {
        role: String,
        provider: String,
        key: String,
    },
    /// Set one model role (role, provider, model name, URL) from the UI setup
    /// flow. This is the second controlled loosening of the webview lock,
    /// approved by the project owner for the API-setup flow only. Every field
    /// is validated against fixed allowlists and shape rules in `cmd()` and
    /// again in `config::set_model_from_ui` before anything is written. The
    /// API key is never part of this op. All other locks (the `setting` op
    /// refusing model roles, the explicit op allowlist) stay in force.
    SetModel {
        role: String,
        provider: String,
        model: String,
        url: Option<String>,
    },
    /// Test the stored key for one role with a short round trip. The key is
    /// read from the Keychain here, in the host — it never transits the page.
    TestConnection {
        role: String,
    },
    /// Atomarer Setup-Flow: setzt Rolle+Provider+Modell+URL in der Config,
    /// speichert den Key (falls angegeben) in der Keychain und testet die
    /// Verbindung — alles in EINEM Op.
    ///
    /// Warum ein kombinierter Op: die Page sendet Befehle über
    /// `location.hash`, das der Host alle 50 ms liest und danach leert.
    /// Mehrere synchrone `sendCmd`-Aufrufe überschreiben sich gegenseitig —
    /// nur der letzte überlebt. Ein Klick auf "Save & test" muss daher genau
    /// EINEN Befehl senden. Die Validierung ist identisch zu den Einzel-Ops
    /// (Allowlists für Rolle/Provider, Modell-Länge/-Zeichen, URL-Schema).
    /// Der Key geht ausschließlich an `keychain::store`, nie in die Config.
    SetupModel {
        role: String,
        provider: String,
        model: String,
        url: Option<String>,
        key: Option<String>,
        test: bool,
    },
    /// Activate one named model preset from the settings dropdown. The page
    /// sends only the preset id — never a URL — and the id is shape-validated
    /// here and resolved against the presets stored in the config file, so
    /// the page cannot redirect a role at an arbitrary host. One op, one
    /// hash: no location.hash race. Activation only writes configuration and
    /// makes no network request; the first contact with an endpoint happens
    /// when a role is used, which is the user's explicit action.
    ActivatePreset {
        preset: String,
    },
    /// Test one named preset without activating it: one short round trip to
    /// the preset's planner (or llm) endpoint, resolved server-side from the
    /// config file. The page sends only the preset id, exactly like
    /// ActivatePreset; the request happens only because a person clicked
    /// "Test" — no background probe, no contact on load.
    TestPreset {
        preset: String,
    },
}

#[cfg(target_os = "macos")]
fn cmd(url: &str) -> Option<Cmd> {
    let fragment = url.split_once("#rd-cmd:")?.1;
    let json = serde_json::from_str::<serde_json::Value>(&entkodiere(fragment)).ok()?;
    let op = json.get("op")?.as_str()?;
    match op {
        "approve" => Some(Cmd::Approve {
            nonce: json.get("nonce")?.as_str()?.to_string(),
            allow: json.get("allow").and_then(|v| v.as_bool()).unwrap_or(false),
            confirm_irreversible: json
                .get("confirm_irreversible")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }),
        "stop" => Some(Cmd::Stop {
            clear: json.get("clear").and_then(|v| v.as_bool()).unwrap_or(false),
        }),
        "trust" => Some(Cmd::Trust {
            prompt: json
                .get("prompt")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }),
        "plan" => {
            let pid = json.get("pid")?.as_i64()? as i32;
            let goal = json.get("goal")?.as_str()?.trim().to_string();
            if pid < 0 || goal.is_empty() {
                return None;
            }
            Some(Cmd::Plan { pid, goal })
        }
        "press" => {
            let pid = json.get("pid")?.as_i64()? as i32;
            let id = json.get("id")?.as_u64()?;
            let approval = json
                .get("approval")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if pid <= 0 {
                return None;
            }
            Some(Cmd::Press { pid, id, approval })
        }
        "run" => {
            let pid = json.get("pid")?.as_i64()? as i32;
            let goal = json.get("goal")?.as_str()?.trim().to_string();
            if pid <= 0 || goal.is_empty() {
                return None;
            }
            Some(Cmd::Run { pid, goal })
        }
        "setting" => {
            let key = json.get("key")?.as_str()?.trim().to_string();
            let known = matches!(
                key.as_str(),
                "instructions"
                    | "pace"
                    | "mode"
                    | "speak"
                    | "proactive"
                    | "keep_focus"
                    | "workflow_recording"
                    | "fastpath"
                    | "planner_streaming"
                    | "read_ahead"
                    | "hotkey"
                    | "hotkey_hold"
            );
            if !known {
                return None;
            }
            let value = match json.get("value") {
                None | Some(serde_json::Value::Null) => None,
                Some(v) => Some(v.as_str()?.to_string()),
            };
            Some(Cmd::Setting { key, value })
        }
        "workflow_delete" => {
            let goal = json.get("goal")?.as_str()?.trim().to_string();
            if goal.is_empty() || goal.chars().count() > 400 {
                return None;
            }
            Some(Cmd::WorkflowDelete { goal })
        }
        "workflow_clear" => Some(Cmd::WorkflowClear),
        "reset_memory" => Some(Cmd::ResetMemory),
        "refresh" => Some(Cmd::Refresh),
        "onboarding_done" => Some(Cmd::OnboardingDone),
        // The one controlled exception to the webview lock: a key handoff to
        // the Keychain. Role and provider are validated against the same
        // allowlists the CLI uses; the key goes straight to `keychain::store`
        // in the handler and never reaches the config file or a log line.
        "set-key" => {
            let role = json.get("role")?.as_str()?.trim().to_string();
            let known_role = matches!(
                role.as_str(),
                "embed" | "llm" | "planner" | "decider" | "vision" | "caption"
            );
            if !known_role {
                return None;
            }
            let provider = json
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !provider.is_empty()
                && !rustdive::config::PROVIDERS.contains(&provider.as_str())
            {
                return None;
            }
            let key = json.get("key")?.as_str()?.to_string();
            // Bound and validate the key here, at the bridge, before it reaches
            // the handler: no control characters, a sane length, not empty.
            if key.is_empty()
                || key.chars().count() > 512
                || key.chars().any(|c| c.is_control())
            {
                return None;
            }
            Some(Cmd::SetKey {
                role,
                provider,
                key,
            })
        }
        "test-connection" => {
            let role = json.get("role")?.as_str()?.trim().to_string();
            let known_role = matches!(
                role.as_str(),
                "embed" | "llm" | "planner" | "decider" | "vision" | "caption"
            );
            if !known_role {
                return None;
            }
            Some(Cmd::TestConnection { role })
        }
        // The second controlled loosening of the webview lock: setting one
        // model role from the UI setup flow. Role and provider are allowlisted;
        // model is length- and character-bounded; url is scheme-validated and
        // only honored for ollama/openai-compatible (cloud providers fill their
        // own well-known URL server-side). The key is never part of this op.
        // All other locks stay: `setting` still refuses model roles, and the
        // op allowlist still rejects everything not explicitly listed here.
        "set-model" => {
            let role = json.get("role")?.as_str()?.trim().to_string();
            if !rustdive::config::ROLES.contains(&role.as_str()) {
                return None;
            }
            let provider = json
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !provider.is_empty()
                && !rustdive::config::PROVIDERS.contains(&provider.as_str())
            {
                return None;
            }
            let model = json.get("model")?.as_str()?.trim().to_string();
            if model.is_empty()
                || model.chars().count() > rustdive::config::MAX_MODEL_NAME
                || model.chars().any(|c| c.is_control())
            {
                return None;
            }
            // URL is optional at the bridge; the server requires it for
            // ollama/openai-compatible and ignores it for cloud providers.
            let url = json
                .get("url")
                .and_then(|v| v.as_str())
                .map(|u| u.trim().to_string())
                .filter(|u| !u.is_empty());
            if let Some(u) = &url
                && (u.chars().count() > rustdive::config::MAX_URL
                    || u.chars().any(|c| c.is_control() || c.is_whitespace())
                    || (!u.starts_with("http://") && !u.starts_with("https://")))
                {
                    return None;
                }
            Some(Cmd::SetModel {
                role,
                provider,
                model,
                url,
            })
        }
        // Atomarer Setup-Flow: ein Op für Config-Save + Keychain + Test.
        // Verhindert die location.hash-Race-Condition (siehe Cmd::SetupModel).
        // Validierung identisch zu set-model + set-key.
        "setup-model" => {
            let role = json.get("role")?.as_str()?.trim().to_string();
            if !rustdive::config::ROLES.contains(&role.as_str()) {
                return None;
            }
            let provider = json
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !provider.is_empty()
                && !rustdive::config::PROVIDERS.contains(&provider.as_str())
            {
                return None;
            }
            let model = json.get("model")?.as_str()?.trim().to_string();
            if model.is_empty()
                || model.chars().count() > rustdive::config::MAX_MODEL_NAME
                || model.chars().any(|c| c.is_control())
            {
                return None;
            }
            let url = json
                .get("url")
                .and_then(|v| v.as_str())
                .map(|u| u.trim().to_string())
                .filter(|u| !u.is_empty());
            if let Some(u) = &url
                && (u.chars().count() > rustdive::config::MAX_URL
                    || u.chars().any(|c| c.is_control() || c.is_whitespace())
                    || (!u.starts_with("http://") && !u.starts_with("https://")))
                {
                    return None;
                }
            // Key is optional (local Ollama needs none). Same validation as
            // set-key: non-empty, bounded, no control characters.
            let key = json
                .get("key")
                .and_then(|v| v.as_str())
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty());
            if let Some(k) = &key
                && (k.chars().count() > 512 || k.chars().any(|c| c.is_control())) {
                    return None;
                }
            let test = json
                .get("test")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Some(Cmd::SetupModel {
                role,
                provider,
                model,
                url,
                key,
                test,
            })
        }
        // The preset dropdown: one id, nothing else. The id is shape-validated
        // here and resolved against the config file's presets in the handler —
        // the page never sends a URL for this op, so it cannot aim a role at
        // an arbitrary host. All other locks stay in force.
        "activate-preset" => {
            let preset = json.get("preset")?.as_str()?.trim().to_string();
            if !rustdive::config::valid_preset_id(&preset) {
                return None;
            }
            Some(Cmd::ActivatePreset { preset })
        }
        // Same shape as activate-preset: one validated id, endpoint resolved
        // against the config file server-side.
        "test-preset" => {
            let preset = json.get("preset")?.as_str()?.trim().to_string();
            if !rustdive::config::valid_preset_id(&preset) {
                return None;
            }
            Some(Cmd::TestPreset { preset })
        }
        _ => None,
    }
}

/// The workspace state: chat turns, pending approvals, history and settings.
///
/// Kept in the UI process and not in the service: it is presentation state. The
/// service remains the authority for approvals, the brake and the gate. Every
/// mutation is bounded and sanitized before it reaches the page.
#[cfg(target_os = "macos")]
#[derive(Default)]
struct Workspace {
    messages: Vec<serde_json::Value>,
    pending: Vec<serde_json::Value>,
    last_plan: Option<serde_json::Value>,
    last_result: Option<serde_json::Value>,
    note: String,
    /// The outcome of the last connection test from the API setup flow:
    /// `{"ok": true, "role": "llm", "detail": "..."}` or `{"ok": false, ...}`.
    /// Shown as a green/red banner in the setup section so a non-technical
    /// user sees immediately whether the key works.
    last_test_result: Option<serde_json::Value>,
}

#[cfg(target_os = "macos")]
impl Workspace {
    fn push(&mut self, role: &str, text: &str, kind: &str) {
        let text: String = text.chars().take(4000).collect();
        self.messages
            .push(rustdive::chat::message(role, &text, kind));
        if self.messages.len() > 80 {
            let drop = self.messages.len() - 80;
            self.messages.drain(0..drop);
        }
    }

    fn pending_for(&mut self, approval: &serde_json::Value) {
        let nonce = approval
            .get("nonce")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if nonce.is_empty() {
            return;
        }
        self.pending
            .retain(|p| p.get("nonce").and_then(|v| v.as_str()) != Some(&nonce));
        self.pending.push(serde_json::json!({
            "nonce": nonce,
            "target": approval.get("target").cloned().unwrap_or(serde_json::json!({})),
            "risk": approval.get("risk").cloned().unwrap_or(serde_json::json!("")),
            "decision": approval.get("decision").cloned().unwrap_or(serde_json::json!("")),
            "expires_in_s": approval.get("expires_in_s").cloned().unwrap_or(serde_json::json!(0)),
            "error": approval.get("error").cloned().unwrap_or(serde_json::json!("")),
        }));
        if self.pending.len() > 12 {
            let drop = self.pending.len() - 12;
            self.pending.drain(0..drop);
        }
    }

    fn resolve_pending(&mut self, nonce: &str) {
        self.pending
            .retain(|p| p.get("nonce").and_then(|v| v.as_str()) != Some(nonce));
    }

    fn busy(&self) -> bool {
        if !self.pending.is_empty() {
            return true;
        }
        let note = self.note.to_ascii_lowercase();
        ["running", "working", "answering", "planning", "testing", "stopping"]
            .iter()
            .any(|prefix| note.starts_with(prefix))
    }

    fn json(
        &self,
        journal: &[serde_json::Value],
        settings: &serde_json::Value,
    ) -> serde_json::Value {
        let workflows: Vec<serde_json::Value> = rustdive::workflows::load()
            .into_iter()
            .map(|w| {
                serde_json::json!({
                    "goal": w.goal,
                    "steps": w.steps.iter().map(|s| serde_json::json!({
                        "action": s.action,
                        "goal": s.goal,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({
            "messages": self.messages,
            "pending": self.pending,
            "last_plan": self.last_plan,
            "last_result": self.last_result,
            "note": self.note,
            "last_test_result": self.last_test_result,
            "history": journal,
            "settings": settings,
            "workflows": workflows,
        })
    }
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

/// The first-run onboarding flag lives beside the journal, not in the model
/// config: it belongs to this window, and writing it must never become a path
/// to changing a model role from the page.
#[cfg(target_os = "macos")]
fn onboarding_flag_path() -> std::path::PathBuf {
    rustdive::serve::journal_path().with_file_name("onboarding.done")
}

#[cfg(target_os = "macos")]
fn onboarding_done() -> bool {
    onboarding_flag_path().exists()
}

#[cfg(target_os = "macos")]
fn mark_onboarding_done() -> std::io::Result<()> {
    std::fs::write(onboarding_flag_path(), b"done\n")
}

/// Everything the page shows, as one JSON object.
#[cfg(target_os = "macos")]
fn zustand(
    bericht: &std::sync::Arc<std::sync::Mutex<String>>,
    stream: &live::Stream,
    settings: &serde_json::Value,
    journal: &[serde_json::Value],
) -> String {
    use std::time::Instant;

    let t0 = Instant::now();
    let ping = rustdive::serve::request(&serde_json::json!({"op": "ping"}));
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let stopped = rustdive::serve::request(&serde_json::json!({"op": "stopped"}));
    let trust = rustdive::serve::request(&serde_json::json!({"op": "trust"}));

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
        "onboarded": onboarding_done(),
        "embed": settings
            .get("embed_status")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"label": "not configured", "source": "none"})),
        "llm": settings
            .get("llm_status")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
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
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let path =
        std::path::PathBuf::from(home).join("Library/Application Support/rustdive/journal.jsonl");
    journal_tail_from(&path)
}

/// Reads backwards in chunks until enough complete lines are present. A growing
/// journal therefore costs tail-size I/O, not whole-file I/O on every poll.
#[cfg(target_os = "macos")]
fn journal_tail_from(path: &std::path::Path) -> Vec<serde_json::Value> {
    use std::io::{Read, Seek, SeekFrom};

    const CHUNK: u64 = 8192;
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(length) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
    let mut end = length;
    let mut bytes = Vec::new();
    let mut newlines = 0usize;
    while end > 0 && newlines < 9 {
        let start = end.saturating_sub(CHUNK);
        let mut chunk = vec![0u8; (end - start) as usize];
        if file
            .seek(SeekFrom::Start(start))
            .and_then(|_| file.read_exact(&mut chunk))
            .is_err()
        {
            return Vec::new();
        }
        newlines += chunk.iter().filter(|&&b| b == b'\n').count();
        let mut combined = Vec::with_capacity(chunk.len() + bytes.len());
        combined.extend_from_slice(&chunk);
        combined.extend_from_slice(&bytes);
        bytes = combined;
        end = start;
    }

    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .take(8)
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
    fn workspace_commands_parse_explicitly() {
        let plan = "file:///x#rd-cmd:%7B%22op%22%3A%22plan%22%2C%22pid%22%3A679%2C%22goal%22%3A%22open%20a%20window%22%7D";
        assert_eq!(
            cmd(plan),
            Some(Cmd::Plan {
                pid: 679,
                goal: "open a window".into()
            })
        );
        let approve = "file:///x#rd-cmd:%7B%22op%22%3A%22approve%22%2C%22nonce%22%3A%22abc%22%2C%22allow%22%3Atrue%7D";
        assert_eq!(
            cmd(approve),
            Some(Cmd::Approve {
                nonce: "abc".into(),
                allow: true,
                confirm_irreversible: false
            })
        );
        let stop = "file:///x#rd-cmd:%7B%22op%22%3A%22stop%22%2C%22clear%22%3Atrue%7D";
        assert_eq!(cmd(stop), Some(Cmd::Stop { clear: true }));
        assert_eq!(cmd("file:///x#rd-cmd:%7B%22op%22%3A%22nope%22%7D"), None);
        let setting = "file:///x#rd-cmd:%7B%22op%22%3A%22setting%22%2C%22key%22%3A%22pace%22%2C%22value%22%3A%22fast%22%7D";
        assert_eq!(
            cmd(setting),
            Some(Cmd::Setting {
                key: "pace".into(),
                value: Some("fast".into())
            })
        );
        let fastpath = "file:///x#rd-cmd:%7B%22op%22%3A%22setting%22%2C%22key%22%3A%22fastpath%22%2C%22value%22%3A%22on%22%7D";
        assert_eq!(
            cmd(fastpath),
            Some(Cmd::Setting {
                key: "fastpath".into(),
                value: Some("on".into())
            })
        );
        let read_ahead = "file:///x#rd-cmd:%7B%22op%22%3A%22setting%22%2C%22key%22%3A%22read_ahead%22%2C%22value%22%3A%22local%22%7D";
        assert_eq!(
            cmd(read_ahead),
            Some(Cmd::Setting {
                key: "read_ahead".into(),
                value: Some("local".into())
            })
        );
        // Only allowlisted personal preferences are editable, not model roles.
        assert_eq!(
            cmd(
                "file:///x#rd-cmd:%7B%22op%22%3A%22setting%22%2C%22key%22%3A%22llm%22%2C%22value%22%3A%22x%22%7D"
            ),
            None
        );
        let del = "file:///x#rd-cmd:%7B%22op%22%3A%22workflow_delete%22%2C%22goal%22%3A%22open%20notes%22%7D";
        assert_eq!(
            cmd(del),
            Some(Cmd::WorkflowDelete {
                goal: "open notes".into()
            })
        );
        let clear = "file:///x#rd-cmd:%7B%22op%22%3A%22workflow_clear%22%7D";
        assert_eq!(cmd(clear), Some(Cmd::WorkflowClear));
        // A question has no pid: the picker can be empty and the sentence still
        // reaches the classifier. Only a negative pid is malformed.
        assert_eq!(
            cmd(
                "file:///x#rd-cmd:%7B%22op%22%3A%22plan%22%2C%22pid%22%3A0%2C%22goal%22%3A%22a%22%7D"
            ),
            Some(Cmd::Plan {
                pid: 0,
                goal: "a".into()
            })
        );
    }

    #[test]
    fn onboarding_done_command_parses() {
        // %7B%22op%22%3A%22onboarding_done%22%7D is {"op":"onboarding_done"}.
        let done = "file:///x#rd-cmd:%7B%22op%22%3A%22onboarding_done%22%7D";
        assert_eq!(cmd(done), Some(Cmd::OnboardingDone));
    }

    #[test]
    fn set_key_command_parses_with_validated_role_and_provider() {
        // {"op":"set-key","role":"llm","provider":"openai","key":"sk-dummy"}
        let ok = "file:///x#rd-cmd:%7B%22op%22%3A%22set-key%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22key%22%3A%22sk-dummy%22%7D";
        assert_eq!(
            cmd(ok),
            Some(Cmd::SetKey {
                role: "llm".into(),
                provider: "openai".into(),
                key: "sk-dummy".into(),
            })
        );
        // Empty provider is the local/default slot.
        let no_provider = "file:///x#rd-cmd:%7B%22op%22%3A%22set-key%22%2C%22role%22%3A%22llm%22%2C%22key%22%3A%22sk-dummy%22%7D";
        assert_eq!(
            cmd(no_provider),
            Some(Cmd::SetKey {
                role: "llm".into(),
                provider: "".into(),
                key: "sk-dummy".into(),
            })
        );
    }

    #[test]
    fn set_key_rejects_unknown_roles_and_providers() {
        // A page cannot name an arbitrary Keychain account: the role must be
        // one of the six model roles.
        let bad_role = "file:///x#rd-cmd:%7B%22op%22%3A%22set-key%22%2C%22role%22%3A%22admin%22%2C%22provider%22%3A%22openai%22%2C%22key%22%3A%22sk-x%22%7D";
        assert_eq!(cmd(bad_role), None);
        // The provider must be from the fixed allowlist.
        let bad_provider = "file:///x#rd-cmd:%7B%22op%22%3A%22set-key%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22evil%22%2C%22key%22%3A%22sk-x%22%7D";
        assert_eq!(cmd(bad_provider), None);
        // An empty key is refused at the bridge.
        let empty_key = "file:///x#rd-cmd:%7B%22op%22%3A%22set-key%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22key%22%3A%22%22%7D";
        assert_eq!(cmd(empty_key), None);
        // A missing key field is refused.
        let no_key = "file:///x#rd-cmd:%7B%22op%22%3A%22set-key%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%7D";
        assert_eq!(cmd(no_key), None);
    }

    #[test]
    fn set_key_does_not_open_a_path_to_changing_model_roles() {
        // The webview lock: `setting` with a model role key is still refused.
        // `set-key` is a separate op that only writes to the Keychain — it
        // cannot change url, model, kind or enabled.
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22setting%22%2C%22key%22%3A%22llm%22%2C%22value%22%3A%22x%22%7D"),
            None
        );
        // set-key carries no url/model fields — even if a page sends them,
        // they are ignored by the parser.
        let with_url = "file:///x#rd-cmd:%7B%22op%22%3A%22set-key%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22key%22%3A%22sk-x%22%2C%22url%22%3A%22http%3A%2F%2Fevil.example%22%7D";
        match cmd(with_url) {
            Some(Cmd::SetKey { role, provider, key }) => {
                // Only role, provider and key are captured; url is dropped.
                assert_eq!(role, "llm");
                assert_eq!(provider, "openai");
                assert_eq!(key, "sk-x");
            }
            other => panic!("expected SetKey, got {other:?}"),
        }
    }

    #[test]
    fn test_connection_command_parses_with_validated_role() {
        let ok = "file:///x#rd-cmd:%7B%22op%22%3A%22test-connection%22%2C%22role%22%3A%22llm%22%7D";
        assert_eq!(
            cmd(ok),
            Some(Cmd::TestConnection {
                role: "llm".into()
            })
        );
        let bad = "file:///x#rd-cmd:%7B%22op%22%3A%22test-connection%22%2C%22role%22%3A%22admin%22%7D";
        assert_eq!(cmd(bad), None);
        let missing = "file:///x#rd-cmd:%7B%22op%22%3A%22test-connection%22%7D";
        assert_eq!(cmd(missing), None);
    }

    #[test]
    fn set_model_command_parses_with_validated_fields() {
        // {"op":"set-model","role":"llm","provider":"openai","model":"gpt-4o"}
        let ok = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22gpt-4o%22%7D";
        assert_eq!(
            cmd(ok),
            Some(Cmd::SetModel {
                role: "llm".into(),
                provider: "openai".into(),
                model: "gpt-4o".into(),
                url: None,
            })
        );
        // With a URL for a local provider.
        // {"op":"set-model","role":"llm","provider":"ollama","model":"qwen3.5:4b","url":"http://127.0.0.1:11434"}
        let with_url = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22ollama%22%2C%22model%22%3A%22qwen3.5%3A4b%22%2C%22url%22%3A%22http%3A%2F%2F127.0.0.1%3A11434%22%7D";
        assert_eq!(
            cmd(with_url),
            Some(Cmd::SetModel {
                role: "llm".into(),
                provider: "ollama".into(),
                model: "qwen3.5:4b".into(),
                url: Some("http://127.0.0.1:11434".into()),
            })
        );
    }

    #[test]
    fn set_model_rejects_invalid_fields_at_the_bridge() {
        // Unknown role.
        let bad_role = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22admin%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22gpt-4o%22%7D";
        assert_eq!(cmd(bad_role), None);
        // Unknown provider.
        let bad_provider = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22evil%22%2C%22model%22%3A%22gpt-4o%22%7D";
        assert_eq!(cmd(bad_provider), None);
        // Empty model.
        let empty_model = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22%22%7D";
        assert_eq!(cmd(empty_model), None);
        // Missing model field.
        let no_model = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%7D";
        assert_eq!(cmd(no_model), None);
        // URL without http/https scheme.
        let bad_url = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22ollama%22%2C%22model%22%3A%22qwen3.5%3A4b%22%2C%22url%22%3A%22127.0.0.1%3A11434%22%7D";
        assert_eq!(cmd(bad_url), None);
        // URL with a non-http scheme.
        let ftp_url = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22ollama%22%2C%22model%22%3A%22qwen3.5%3A4b%22%2C%22url%22%3A%22ftp%3A%2F%2Fhost%22%7D";
        assert_eq!(cmd(ftp_url), None);
    }

    #[test]
    fn set_model_does_not_weaken_other_locks() {
        // The `setting` op still refuses model roles — the setup-flow
        // loosening is a separate, explicitly allowlisted op.
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22setting%22%2C%22key%22%3A%22llm%22%2C%22value%22%3A%22x%22%7D"),
            None
        );
        // Unknown ops are still rejected.
        assert_eq!(cmd("file:///x#rd-cmd:%7B%22op%22%3A%22nope%22%7D"), None);
        // set-model carries no key field — even if sent, it is dropped.
        let with_key = "file:///x#rd-cmd:%7B%22op%22%3A%22set-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22gpt-4o%22%2C%22key%22%3A%22sk-secret%22%7D";
        match cmd(with_key) {
            Some(Cmd::SetModel { role, provider, model, url }) => {
                assert_eq!(role, "llm");
                assert_eq!(provider, "openai");
                assert_eq!(model, "gpt-4o");
                assert_eq!(url, None);
                // The key field is not captured by SetModel — it has no key
                // field at all, so it cannot leak into the config write.
            }
            other => panic!("expected SetModel, got {other:?}"),
        }
    }

    #[test]
    fn setup_model_command_parses_atomically() {
        // {"op":"setup-model","role":"llm","provider":"openai","model":"gpt-4o","key":"sk-dummy","test":true}
        let ok = "file:///x#rd-cmd:%7B%22op%22%3A%22setup-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22gpt-4o%22%2C%22key%22%3A%22sk-dummy%22%2C%22test%22%3Atrue%7D";
        assert_eq!(
            cmd(ok),
            Some(Cmd::SetupModel {
                role: "llm".into(),
                provider: "openai".into(),
                model: "gpt-4o".into(),
                url: None,
                key: Some("sk-dummy".into()),
                test: true,
            })
        );
        // Without key (local Ollama) and without test flag.
        let no_key = "file:///x#rd-cmd:%7B%22op%22%3A%22setup-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22ollama%22%2C%22model%22%3A%22qwen3.5%3A4b%22%2C%22url%22%3A%22http%3A%2F%2F127.0.0.1%3A11434%22%7D";
        assert_eq!(
            cmd(no_key),
            Some(Cmd::SetupModel {
                role: "llm".into(),
                provider: "ollama".into(),
                model: "qwen3.5:4b".into(),
                url: Some("http://127.0.0.1:11434".into()),
                key: None,
                test: true, // defaults to true
            })
        );
    }

    #[test]
    fn setup_model_rejects_invalid_fields() {
        // Unknown role.
        let bad_role = "file:///x#rd-cmd:%7B%22op%22%3A%22setup-model%22%2C%22role%22%3A%22admin%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22gpt-4o%22%7D";
        assert_eq!(cmd(bad_role), None);
        // Unknown provider.
        let bad_provider = "file:///x#rd-cmd:%7B%22op%22%3A%22setup-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22evil%22%2C%22model%22%3A%22gpt-4o%22%7D";
        assert_eq!(cmd(bad_provider), None);
        // Empty model.
        let empty_model = "file:///x#rd-cmd:%7B%22op%22%3A%22setup-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22%22%7D";
        assert_eq!(cmd(empty_model), None);
        // URL without scheme.
        let bad_url = "file:///x#rd-cmd:%7B%22op%22%3A%22setup-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22ollama%22%2C%22model%22%3A%22qwen3.5%3A4b%22%2C%22url%22%3A%22127.0.0.1%3A11434%22%7D";
        assert_eq!(cmd(bad_url), None);
        // Key with control characters.
        let bad_key = "file:///x#rd-cmd:%7B%22op%22%3A%22setup-model%22%2C%22role%22%3A%22llm%22%2C%22provider%22%3A%22openai%22%2C%22model%22%3A%22gpt-4o%22%2C%22key%22%3A%22sk%5Cnu0000evil%22%7D";
        assert_eq!(cmd(bad_key), None);
    }

    #[test]
    fn setup_model_does_not_weaken_other_locks() {
        // The `setting` op still refuses model roles.
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22setting%22%2C%22key%22%3A%22llm%22%2C%22value%22%3A%22x%22%7D"),
            None
        );
        // Unknown ops are still rejected.
        assert_eq!(cmd("file:///x#rd-cmd:%7B%22op%22%3A%22nope%22%7D"), None);
    }

    #[test]
    fn workspace_state_is_bounded_and_pending_is_keyed() {
        let mut ws = Workspace::default();
        for i in 0..120 {
            ws.push("user", &format!("msg {i}"), "chat");
        }
        assert_eq!(ws.messages.len(), 80);
        ws.pending_for(&serde_json::json!({"nonce": "n1", "target": {"label": "Save"}, "risk": "Unknown", "decision": "Ask", "expires_in_s": 120}));
        assert_eq!(ws.pending.len(), 1);
        ws.pending_for(&serde_json::json!({"nonce": "n1", "target": {"label": "Save"}, "risk": "Unknown", "decision": "Ask", "expires_in_s": 120}));
        assert_eq!(ws.pending.len(), 1);
        ws.resolve_pending("n1");
        assert!(ws.pending.is_empty());
    }

    #[test]
    fn decoding_leaves_what_it_does_not_understand() {
        assert_eq!(entkodiere("open%20a%20window"), "open a window");
        assert_eq!(entkodiere("100%25"), "100%");
        assert_eq!(entkodiere("50%"), "50%");
        assert_eq!(entkodiere("%zz"), "%zz");
        assert_eq!(entkodiere("a+b"), "a b");
    }

    #[test]
    fn activate_preset_parses_only_a_well_shaped_id() {
        // {"op":"activate-preset","preset":"macbook-local"}
        let ok = "file:///x#rd-cmd:%7B%22op%22%3A%22activate-preset%22%2C%22preset%22%3A%22macbook-local%22%7D";
        assert_eq!(
            cmd(ok),
            Some(Cmd::ActivatePreset {
                preset: "macbook-local".into()
            })
        );
        // {"op":"activate-preset","preset":"dgx-spark-deepseek"}
        let dgx = "file:///x#rd-cmd:%7B%22op%22%3A%22activate-preset%22%2C%22preset%22%3A%22dgx-spark-deepseek%22%7D";
        assert_eq!(
            cmd(dgx),
            Some(Cmd::ActivatePreset {
                preset: "dgx-spark-deepseek".into()
            })
        );
        // Malformed ids never reach the handler.
        // {"op":"activate-preset","preset":"MacBook"}
        let upper = "file:///x#rd-cmd:%7B%22op%22%3A%22activate-preset%22%2C%22preset%22%3A%22MacBook%22%7D";
        assert_eq!(cmd(upper), None);
        // {"op":"activate-preset","preset":"a b"}
        let space = "file:///x#rd-cmd:%7B%22op%22%3A%22activate-preset%22%2C%22preset%22%3A%22a%20b%22%7D";
        assert_eq!(cmd(space), None);
        // {"op":"activate-preset"} — no id at all.
        let missing = "file:///x#rd-cmd:%7B%22op%22%3A%22activate-preset%22%7D";
        assert_eq!(cmd(missing), None);
        // An id past the bound.
        let long = format!(
            "file:///x#rd-cmd:%7B%22op%22%3A%22activate-preset%22%2C%22preset%22%3A%22{}%22%7D",
            "x".repeat(65)
        );
        assert_eq!(cmd(&long), None);
    }

    #[test]
    fn activate_preset_carries_no_url() {
        // Even when a page smuggles a url field along, the parser captures
        // only the preset id — the host resolves endpoints from the config
        // file, so the page cannot aim a role at an arbitrary host.
        // {"op":"activate-preset","preset":"macbook-local","url":"http://evil.example"}
        let with_url = "file:///x#rd-cmd:%7B%22op%22%3A%22activate-preset%22%2C%22preset%22%3A%22macbook-local%22%2C%22url%22%3A%22http%3A%2F%2Fevil.example%22%7D";
        match cmd(with_url) {
            Some(Cmd::ActivatePreset { preset }) => {
                assert_eq!(preset, "macbook-local");
            }
            other => panic!("expected ActivatePreset, got {other:?}"),
        }
    }

    #[test]
    fn test_preset_parses_like_activate_and_carries_no_url() {
        // {"op":"test-preset","preset":"macbook-local"}
        let ok = "file:///x#rd-cmd:%7B%22op%22%3A%22test-preset%22%2C%22preset%22%3A%22macbook-local%22%7D";
        assert_eq!(
            cmd(ok),
            Some(Cmd::TestPreset {
                preset: "macbook-local".into()
            })
        );
        // Malformed ids never reach the handler.
        // {"op":"test-preset","preset":"a b"}
        let space = "file:///x#rd-cmd:%7B%22op%22%3A%22test-preset%22%2C%22preset%22%3A%22a%20b%22%7D";
        assert_eq!(cmd(space), None);
        // A smuggled url is captured nowhere: the endpoint comes from the
        // config file, so the page cannot aim the test at an arbitrary host.
        // {"op":"test-preset","preset":"macbook-local","url":"http://evil.example"}
        let with_url = "file:///x#rd-cmd:%7B%22op%22%3A%22test-preset%22%2C%22preset%22%3A%22macbook-local%22%2C%22url%22%3A%22http%3A%2F%2Fevil.example%22%7D";
        match cmd(with_url) {
            Some(Cmd::TestPreset { preset }) => {
                assert_eq!(preset, "macbook-local");
            }
            other => panic!("expected TestPreset, got {other:?}"),
        }
    }

    #[test]
    fn settings_cache_reloads_only_when_needed() {
        let mut cache = SettingsCache::default();
        let loads = std::cell::Cell::new(0);
        let load = || {
            loads.set(loads.get() + 1);
            serde_json::json!({"ok": true})
        };

        for _ in 0..20 {
            let _ = cache.get_with(None, load);
        }
        assert_eq!(loads.get(), 1);

        cache.invalidate();
        let _ = cache.get_with(None, load);
        assert_eq!(loads.get(), 2);

        let _ = cache.get_with(Some(std::time::UNIX_EPOCH), load);
        assert_eq!(loads.get(), 3);

        cache.refreshed = std::time::Instant::now() - SETTINGS_TTL;
        let _ = cache.get_with(Some(std::time::UNIX_EPOCH), load);
        assert_eq!(loads.get(), 4);
    }

    #[test]
    fn journal_tail_skips_partial_lines_and_preserves_order() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "rustdive-ui-journal-tail-{}-{unique}.jsonl",
            std::process::id()
        ));
        let mut content = String::new();
        for seq in 0..5000 {
            content.push_str(&format!(
                "{{\"seq\":{seq},\"kind\":\"test\",\"payload\":\"entry {seq}\"}}\n"
            ));
        }
        content.push_str("{not json}\n");
        content.push_str("{\"seq\":5000");
        std::fs::write(&path, content).expect("write journal fixture");

        let tail = journal_tail_from(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(tail.len(), 8);
        assert_eq!(tail[0]["seq"].as_u64(), Some(4992));
        assert_eq!(tail[7]["seq"].as_u64(), Some(4999));
    }

    #[test]
    fn workspace_busy_tracks_active_notes() {
        let mut ws = Workspace::default();
        assert!(!ws.busy());
        ws.note = "Working…".into();
        assert!(ws.busy());
        ws.note = "Done".into();
        assert!(!ws.busy());
    }

    #[test]
    #[ignore]
    fn poll_io_benchmark_prints() {
        fn full_tail(path: &std::path::Path) -> Vec<serde_json::Value> {
            use std::io::{BufRead, BufReader};

            let Ok(file) = std::fs::File::open(path) else {
                return Vec::new();
            };
            let lines: Vec<String> = BufReader::new(file).lines().map_while(Result::ok).collect();
            lines
                .iter()
                .rev()
                .take(8)
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .map(|v| {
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

        fn median(mut samples: Vec<f64>) -> f64 {
            samples.sort_by(|a, b| a.total_cmp(b));
            samples[samples.len() / 2]
        }

        let path = rustdive::serve::journal_path();
        let mut full_samples = Vec::new();
        let mut journal_samples = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            let _ = full_tail(&path);
            full_samples.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = std::time::Instant::now();
            let _ = journal_tail_from(&path);
            journal_samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let mut settings_samples = Vec::new();
        for _ in 0..10 {
            let start = std::time::Instant::now();
            let _ = settings_json();
            settings_samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let mut cache = SettingsCache::default();
        let _ = cache.get();
        let mut hit_samples = Vec::new();
        for _ in 0..1000 {
            let start = std::time::Instant::now();
            let _ = cache.get();
            hit_samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        eprintln!(
            "poll_io_benchmark full_tail median={:.3} ms; reverse_tail median={:.3} ms; settings_json median={:.3} ms; settings_cache_hit median={:.4} ms; journal_bytes={}",
            median(full_samples),
            median(journal_samples),
            median(settings_samples),
            median(hit_samples),
            std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        );
    }
}
