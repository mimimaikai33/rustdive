//! The floating composer: an orb at the top of the screen that listens first
//! and answers or acts on what it heard. When a sentence starts it blooms open
//! into a glass card: the live transcript appears while the words are still
//! being spoken, then the answer replaces it.
//!
//! The window asks the service; the composer is its voice-first sibling and
//! makes no decision of its own either. Speech comes from `rustdive listen
//! --json --follow`, one child process whose NDJSON lines are read on a thread:
//! partial results while a sentence is forming, a final result when it settles.
//! A final result is classified here — stop, help, question or action — and
//! either answered by `llm::answer` or run through `run::run`, the same gate
//! the command line and the window use.
//!
//! The microphone is closed while the composer works or speaks, so the
//! recognizer never hears the answer it gave. When the work is done the stream
//! is opened again — unless the person paused it on purpose.

use std::io::{BufRead, BufReader};
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

use rustdive::intent::{self, Done, Plan, Route};
use serde_json::{Value, json};

/// Panel size while only the orb and its pill are visible.
const COL_W: f64 = 136.0;
const COL_H: f64 = 136.0;
/// Panel size while the card is open: the orb on top, the card beneath it.
const OPEN_W: f64 = 560.0;
const OPEN_H: f64 = 252.0;

/// One line from `rustdive listen --json`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The microphone is attached and recording. Before this line the helper's
    /// recognizer is still starting and early words would be lost.
    Ready,
    Partial(String),
    Final(String),
    Error(String),
}

/// Reads one NDJSON line of the speech stream. Anything else is `None` — a
/// child printing a warning on stdout must not become a sentence.
pub fn parse_event(line: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    match v.get("event")?.as_str()? {
        "ready" => Some(Event::Ready),
        "partial" => Some(Event::Partial(
            v.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        )),
        "final" => Some(Event::Final(
            v.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        )),
        "error" => Some(Event::Error(
            v.get("error")
                .and_then(Value::as_str)
                .unwrap_or("speech failed")
                .to_string(),
        )),
        _ => None,
    }
}

/// The note under the composer while idle: names the app in front and gives
/// one thing to try, so the panel is never just an empty field.
pub fn suggestion(front: Option<&str>) -> String {
    match front {
        Some(name) => format!("In {name} — say what to do, or ask a question."),
        None => "No app in front — ask a question, or switch to an app and say what to do.".into(),
    }
}

/// Proactive chips for what is in front: one tap sends the goal through the
/// same router a spoken sentence takes. Kept short — three chips at most.
pub fn suggestions_for(front: Option<&str>) -> Vec<(String, String)> {
    let Some(name) = front else {
        return vec![];
    };
    let low = name.to_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| low.contains(k));
    let mut out: Vec<(String, String)> = Vec::new();
    if has(&[
        "safari", "chrome", "firefox", "arc", "edge", "browser", "opera",
    ]) {
        out.push(("New tab".into(), "neuer Tab".into()));
        out.push(("Reload".into(), "Seite neu laden".into()));
        out.push(("Find".into(), "suchen".into()));
    } else if has(&["notes", "notizen"]) {
        out.push(("New note".into(), "neues Fenster".into()));
        out.push(("Save".into(), "speichern".into()));
        out.push(("Find".into(), "suchen".into()));
    } else if has(&["finder"]) {
        out.push(("New window".into(), "neues Fenster".into()));
        out.push(("Close window".into(), "Fenster schließen".into()));
    } else if has(&["mail"]) {
        out.push(("New mail".into(), "neues Fenster".into()));
        out.push(("Find".into(), "suchen".into()));
        out.push(("Undo".into(), "rückgängig".into()));
    } else if has(&["messages", "nachrichten"]) {
        out.push(("New message".into(), "neues Fenster".into()));
        out.push(("Find".into(), "suchen".into()));
    } else if has(&[
        "textedit", "pages", "word", "numbers", "keynote", "docs", "notion",
    ]) {
        out.push(("New".into(), "neues Fenster".into()));
        out.push(("Save".into(), "speichern".into()));
        out.push(("Undo".into(), "rückgängig".into()));
    } else if has(&["music", "musik", "spotify"]) {
        out.push(("Reload".into(), "Seite neu laden".into()));
        out.push(("Fullscreen".into(), "vollbild".into()));
    } else if has(&["calendar", "kalender", "reminders", "erinnerungen"]) {
        out.push(("New".into(), "neues Fenster".into()));
        out.push(("Find".into(), "suchen".into()));
    } else {
        out.push(("Minimize".into(), "minimiere".into()));
        out.push(("Fullscreen".into(), "vollbild".into()));
        out.push(("Close window".into(), "Fenster schließen".into()));
    }
    out
}

/// Should the card be open for this state? The orb alone is the resting
/// shape; anything to read opens the card, the way the orb "opens" on the
/// first spoken word. The same rule the host sizes the window by.
pub fn wants_card(mode: &str, transcript: &str, text: &str, typing: bool) -> bool {
    typing
        || mode == "working"
        || mode == "speaking"
        || !transcript.trim().is_empty()
        || !text.trim().is_empty()
}

/// A running `rustdive listen --json --follow` child. `serial` tells events of
/// one listener from the next: a stopped child's last lines arrive after its
/// successor has started and must not be read as the successor's.
struct Listener {
    pid: u32,
    serial: u64,
    started: std::time::Instant,
}

impl Listener {
    fn stop(&mut self) {
        if self.pid == 0 {
            return;
        }
        // SIGTERM, not Child::kill: the reader thread owns the Child and may be
        // blocked in a read; a signal ends the producer itself.
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
            fn getpid() -> i32;
        }
        const SIGTERM: i32 = 15;
        let own = unsafe { getpid() } as u32;
        if self.pid != own {
            unsafe {
                kill(self.pid as i32, SIGTERM);
            }
        }
        self.pid = 0;
    }
}

enum Msg {
    Speech(u64, Event),
    /// stderr of the listener, or its end.
    SpeechNote(u64, String),
    SpeechEnded(u64),
    /// What the worker produced: the sentence to show, the note under it,
    /// whether the system voice should read it out, and the step trace.
    Work {
        text: String,
        note: String,
        speak: bool,
        trace: Vec<String>,
    },
    /// The voice has finished; the microphone may open again.
    Spoke,
    /// The answer card has been visible long enough; fold back to the orb.
    Expire(u64),
    Reachable(bool),
}

fn spawn_listener(serial: u64, tx: mpsc::Sender<Msg>) -> Option<Listener> {
    let cli = crate::live::producer()?;
    let mut child = std::process::Command::new(cli)
        .args(["listen", "--json", "--follow"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take()?;
    let pid = child.id();
    let tx2 = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Some(ev) = parse_event(&line) {
                let _ = tx.send(Msg::Speech(serial, ev));
            }
        }
        // Reap the child here: a process that ends without a wait stays a
        // zombie for as long as the composer runs, and a listener that is
        // restarted often would leave one per restart.
        let _ = child.wait();
        let _ = tx.send(Msg::SpeechEnded(serial));
    });
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            let line = line.trim().to_string();
            if !line.is_empty() {
                let _ = tx2.send(Msg::SpeechNote(serial, line));
            }
        }
    });
    Some(Listener {
        pid,
        serial,
        started: std::time::Instant::now(),
    })
}

fn spawn_pinger(tx: mpsc::Sender<Msg>) {
    std::thread::spawn(move || {
        loop {
            let ok = rustdive::serve::request(&json!({"op": "ping"})).is_some();
            if tx.send(Msg::Reachable(ok)).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// State the page shows. Kept beside the loop, pushed on every change.
#[derive(Clone)]
struct Show {
    mode: &'static str,
    transcript: String,
    text: String,
    note: String,
    reachable: bool,
    suggestions: Vec<(String, String)>,
    trace: Vec<String>,
}

fn push(fenster: &crate::objc::Fenster, s: &Show) {
    let v = json!({
        "mode": s.mode,
        "transcript": s.transcript,
        "text": s.text,
        "note": s.note,
        "reachable": s.reachable,
        "suggestions": s.suggestions.iter().map(|(label, goal)| json!({"label": label, "goal": goal})).collect::<Vec<_>>(),
        "trace": s.trace,
    });
    fenster.js(&format!("window.rd && window.rd.update({v})"));
}

fn patch(fenster: &crate::objc::Fenster, state: &Mutex<Show>, f: impl FnOnce(&mut Show)) {
    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut s);
    push(fenster, &s);
}

/// The name of the app in front, when the window list knows it.
fn front_name() -> Option<String> {
    let pid = rustdive_mac::ax::frontmost_pid()?;
    rustdive_mac::ax::apps()
        .into_iter()
        .find(|(p, _)| *p == pid)
        .map(|(_, name)| name)
}

/// One composer, ever — the same exclusive lock the window uses. A second
/// start says so instead of stacking a second orb on the screen.
fn hud_lock() -> Option<std::fs::File> {
    let path = rustdive::serve::journal_path().with_file_name("hud.lock");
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

/// How long a partial transcript must stay unchanged before a complete fast
/// command in it is executed while the person is still speaking.
const EARLY_STABLE: Duration = Duration::from_millis(240);

fn trace_lines(trace: &[Done]) -> Vec<String> {
    trace
        .iter()
        .map(|d| format!("{} {}", if d.ok { "✓" } else { "✗" }, d.label))
        .collect()
}

/// Reads `rustdive do --json` output: step lines and the summary line.
fn parse_planner_json(stdout: &str) -> Option<(String, String, Vec<String>)> {
    let mut steps: Vec<String> = Vec::new();
    let mut summary: Option<Value> = None;
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v.get("summary").and_then(Value::as_bool) == Some(true) {
            summary = Some(v);
        } else if let Some(goal) = v.get("goal").and_then(Value::as_str) {
            let result = v.get("result").and_then(Value::as_str).unwrap_or("");
            let mark = if result == "green" { "✓" } else { "✗" };
            steps.push(format!("{mark} {goal}"));
        }
    }
    let summary = summary?;
    let stop = summary.get("stop").and_then(Value::as_str).unwrap_or("?");
    let count = summary.get("steps").and_then(Value::as_u64).unwrap_or(0);
    let green = summary.get("green").and_then(Value::as_u64).unwrap_or(0);
    let ms = summary.get("ms").and_then(Value::as_f64).unwrap_or(0.0);
    let trips = summary
        .get("model_round_trips")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let (text, note) = if stop == "done" {
        (
            format!("Planned and done — {green} of {count} step(s)."),
            format!("Planned · {trips} model call(s) · {ms:.0} ms"),
        )
    } else {
        (
            format!("Plan stopped at {stop} — {green} of {count} step(s)."),
            format!("Planner · {stop} · {ms:.0} ms"),
        )
    };
    Some((text, note, steps))
}

/// Runs the deeper LLM planner (`rustdive do`) for an open-ended goal that
/// neither the router nor the single-step ranker could complete. The planner
/// presses only through the same gate, brake and journal as everything else.
fn planner_fallback(goal: &str) -> Option<(String, String, Vec<String>)> {
    let pid = rustdive_mac::ax::frontmost_pid()?;
    let (model, _) = rustdive::llm::configured();
    model?;
    let cli = crate::live::producer()?;
    let out = std::process::Command::new(cli)
        .args([
            "do",
            "--pid",
            &pid.to_string(),
            "--confirm",
            "--json",
            "--max-steps",
            "5",
            "--settle",
            "2500",
            goal,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_planner_json(&stdout)
}

/// Handles one sentence on its own thread so the card keeps drawing and keeps
/// taking "stop". With `pre`, the plan's leading steps already ran while the
/// person was still speaking; only the remaining steps execute here.
fn spawn_work(goal: String, pre: Option<(Plan, Vec<Done>)>, tx: mpsc::Sender<Msg>) {
    std::thread::spawn(move || {
        let mut text: String;
        let mut note: String;
        let mut speak: bool;
        let mut trace: Vec<String> = Vec::new();
        if let Some((plan, prefix)) = pre {
            let outcome = intent::execute_steps(&plan.steps, &plan.summary, prefix);
            trace = trace_lines(&outcome.trace);
            text = outcome.text;
            note = outcome.note;
            speak = outcome.ok;
            if !outcome.ok
                && let Some((ptext, pnote, ptrace)) = planner_fallback(&goal)
            {
                text = ptext;
                note = pnote;
                trace.extend(ptrace);
                speak = true;
            }
        } else {
            match intent::route(&goal) {
                Route::Empty => {
                    text = String::new();
                    note = String::new();
                    speak = false;
                }
                Route::Help => {
                    text = intent::help_answer();
                    note = "Help · no model".into();
                    speak = true;
                }
                Route::Answer(q) => {
                    // On-device screen text gives a question about "what
                    // is on screen" something to look at. Best effort: a
                    // missing permission costs one failed capture, nothing
                    // else.
                    let screen = rustdive::stream::read_once_text(None);
                    let lined = match screen {
                        Some(ctx) if !ctx.is_empty() => {
                            format!("Visible text on screen right now: {ctx}\n\nQuestion: {q}")
                        }
                        _ => q,
                    };
                    match rustdive::llm::answer(&lined) {
                        Ok((a, source)) => {
                            text = a;
                            note = format!("Answered · {source}");
                            speak = true;
                        }
                        Err(e) => {
                            text = format!("No answer: {e}");
                            note = "No chat model and no on-device answer".into();
                            speak = false;
                        }
                    }
                }
                Route::Act(plan) => {
                    let outcome = intent::execute(&plan);
                    trace = trace_lines(&outcome.trace);
                    text = outcome.text;
                    note = outcome.note;
                    speak = outcome.ok;
                    if !outcome.ok
                        && let Some((ptext, pnote, ptrace)) = planner_fallback(&goal)
                    {
                        text = ptext;
                        note = pnote;
                        trace.extend(ptrace);
                        speak = true;
                    }
                }
                Route::Stop => {
                    let _ = rustdive::serve::stop_once();
                    text = "Stopped.".into();
                    note = String::new();
                    speak = false;
                }
            }
        }
        let _ = tx.send(Msg::Work {
            text,
            note,
            speak,
            trace,
        });
    });
}

/// Runs the composer. Returns when the panel is closed.
pub fn run() -> std::process::ExitCode {
    let Some(_only_one) = hud_lock() else {
        eprintln!("The composer is already open.");
        return std::process::ExitCode::SUCCESS;
    };
    let page = hud_seite();
    let fenster = match crate::objc::Fenster::hud(&page, COL_W, COL_H) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("No composer window: {e}");
            return std::process::ExitCode::from(1);
        }
    };

    let front0 = front_name();
    let state = Mutex::new(Show {
        mode: "idle",
        transcript: String::new(),
        text: String::new(),
        note: String::new(),
        reachable: false,
        suggestions: suggestions_for(front0.as_deref()),
        trace: Vec::new(),
    });

    // Load the local natural voices now, while the orb is idle: the first
    // answer then speaks without paying the model load.
    rustdive::voice::prewarm();

    let (tx, rx) = mpsc::channel::<Msg>();
    spawn_pinger(tx.clone());

    // Auto-listen: the panel opens with the microphone on, so the first thing
    // a person does is talk. `live` remembers whether they want that.
    let mut live = true;
    let mut listener: Option<Listener> = None;
    let mut mode: &'static str = "idle";
    let mut typing = false;
    let mut prev_front: Option<i32> = None;
    let mut serial: u64 = 0;
    let mut fit_h: f64 = OPEN_H;
    let mut last_front: Option<String> = front0.clone();

    patch(&fenster, &state, |s| {
        s.note = suggestion(front0.as_deref());
    });

    let mut start_listen = |listener: &mut Option<Listener>, tx: &mpsc::Sender<Msg>| -> bool {
        if listener.is_some() {
            return true;
        }
        serial += 1;
        match spawn_listener(serial, tx.clone()) {
            Some(l) => {
                *listener = Some(l);
                true
            }
            None => false,
        }
    };

    // The panel opens with the microphone on: the first thing a person does is
    // talk. The state says "starting" until the helper reports the microphone
    // attached, so the orb never says "Listening" while the recognizer is
    // still cold and the first words would be lost.
    if start_listen(&mut listener, &tx) {
        mode = "starting";
        patch(&fenster, &state, |s| s.mode = "starting");
    } else {
        patch(&fenster, &state, |s| {
            s.note = "No speech helper — type below.".into();
        });
    }

    // Early execution while the person is still speaking: the latest partial
    // transcript and when it last changed, plus what already ran for the
    // current listener (serial, executed plan, outcome with cumulative trace).
    let mut partial_text = String::new();
    let mut partial_at = std::time::Instant::now();
    let mut early_fired: Option<(u64, Plan, intent::Outcome)> = None;

    // The window size follows the card, not the other way round: every tick
    // moves the frame a step toward the size this state asks for, so the panel
    // unfolds around the orb instead of jumping between two rectangles.
    let mut w = COL_W;
    let mut h = COL_H;
    let mut ticks: u32 = 0;

    loop {
        if !fenster.offen() {
            if let Some(mut l) = listener.take() {
                l.stop();
            }
            return std::process::ExitCode::SUCCESS;
        }

        // A sentence is handled on its own thread: answering may talk to a model
        // for a second and acting may take longer, and the panel must keep
        // drawing and keep taking "stop".
        let start_work = |goal: String,
                          pre: Option<(Plan, Vec<Done>)>,
                          listener: &mut Option<Listener>,
                          tx: &mpsc::Sender<Msg>,
                          mode: &mut &'static str| {
            if let Some(mut l) = listener.take() {
                l.stop();
            }
            *mode = "working";
            spawn_work(goal, pre, tx.clone());
        };

        while let Ok(msg) = rx.try_recv() {
            let current = listener.as_ref().map(|l| l.serial);
            match msg {
                Msg::Reachable(ok) => patch(&fenster, &state, |s| s.reachable = ok),
                Msg::SpeechNote(g, line) if Some(g) == current => {
                    // Only a hint; a running session prints statistics on stderr.
                    if line.to_lowercase().contains("no service")
                        || line.to_lowercase().contains("permission")
                    {
                        patch(&fenster, &state, |s| s.note = line.clone());
                    }
                }
                Msg::SpeechEnded(g) if Some(g) == current => {
                    if mode == "listening" || mode == "starting" {
                        let lived = listener
                            .take()
                            .map(|l| l.started.elapsed())
                            .unwrap_or_default();
                        // A stream that dies within two seconds died of a
                        // reason that will not go away by starting it again —
                        // a refused permission, a missing helper. Restarting
                        // would be a fork loop; one attempt is enough.
                        if live && lived >= Duration::from_secs(2) {
                            if !start_listen(&mut listener, &tx) {
                                live = false;
                                mode = "idle";
                                patch(&fenster, &state, |s| {
                                    s.mode = "idle";
                                    s.note = "Speech helper is not next to the composer.".into();
                                });
                            }
                        } else {
                            live = false;
                            mode = "idle";
                            patch(&fenster, &state, |s| s.mode = "idle");
                        }
                    }
                }
                Msg::Speech(g, Event::Ready) if Some(g) == current => {
                    partial_text.clear();
                    partial_at = std::time::Instant::now();
                    early_fired = None;
                    if mode == "starting" {
                        mode = "listening";
                        patch(&fenster, &state, |s| s.mode = "listening");
                    }
                }
                Msg::Speech(g, Event::Partial(t)) if Some(g) == current => {
                    if mode == "listening" || mode == "starting" {
                        if mode == "starting" {
                            mode = "listening";
                            patch(&fenster, &state, |s| s.mode = "listening");
                        }
                        let shown = t.trim().to_string();
                        if shown != partial_text {
                            partial_text = shown.clone();
                            partial_at = std::time::Instant::now();
                        }
                        patch(&fenster, &state, |s| {
                            s.transcript = shown.clone();
                        });
                    }
                }
                Msg::Speech(g, Event::Error(e)) if Some(g) == current => {
                    let hint = if e.to_lowercase().contains("not allowed")
                        || e.to_lowercase().contains("notdetermined")
                        || e.to_lowercase().contains("permission")
                    {
                        format!("Speech: {e} — run `rustdive trust --ask` once")
                    } else {
                        format!("Speech: {e}")
                    };
                    patch(&fenster, &state, |s| s.note = hint);
                }
                Msg::Speech(g, Event::Final(t)) if Some(g) == current => {
                    let t = t.trim().to_string();
                    if t.is_empty() {
                        continue;
                    }
                    partial_text.clear();
                    patch(&fenster, &state, |s| {
                        s.transcript = t.clone();
                        s.text.clear();
                        s.trace.clear();
                    });
                    // Words heard while already working: only "stop" is acted
                    // on, everything else waits (the mic is normally shut then).
                    if mode == "working" || mode == "speaking" {
                        if intent::route(&t) == Route::Stop {
                            let _ = rustdive::serve::stop_once();
                            patch(&fenster, &state, |s| s.note = "Stopped.".into());
                        }
                        continue;
                    }
                    // Some steps may already have run while the sentence was
                    // still being spoken. If the final sentence names the same
                    // prefix, only the rest is left to do; if it is identical,
                    // nothing runs twice.
                    if let Some((_, early_plan_done, early_outcome)) = early_fired.take()
                        && let Route::Act(full) = intent::route(&t)
                        && let Some(rest) = intent::steps_after(&early_plan_done.steps, &full.steps)
                    {
                        if rest.is_empty() {
                            if let Some(mut l) = listener.take() {
                                l.stop();
                            }
                            let _ = tx.send(Msg::Work {
                                text: early_outcome.text,
                                note: format!("{} · acted while listening", early_outcome.note),
                                speak: early_outcome.ok,
                                trace: trace_lines(&early_outcome.trace),
                            });
                            continue;
                        }
                        let pre_plan = Plan {
                            steps: rest,
                            summary: full.summary,
                        };
                        let early_lines = trace_lines(&early_outcome.trace);
                        start_work(
                            t,
                            Some((pre_plan, early_outcome.trace)),
                            &mut listener,
                            &tx,
                            &mut mode,
                        );
                        patch(&fenster, &state, |s| {
                            s.mode = "working";
                            s.note = "Working…".into();
                            s.trace = early_lines;
                        });
                        continue;
                    }
                    start_work(t, None, &mut listener, &tx, &mut mode);
                    patch(&fenster, &state, |s| {
                        s.mode = "working";
                        s.note = "Working…".into();
                        s.text.clear();
                        s.trace.clear();
                    });
                }
                Msg::Work {
                    text,
                    note,
                    speak,
                    trace,
                } => {
                    patch(&fenster, &state, |s| {
                        s.mode = if speak { "speaking" } else { "idle" };
                        s.text = text.clone();
                        s.note = note.clone();
                        s.trace = trace.clone();
                        s.transcript.clear();
                    });
                    mode = if speak { "speaking" } else { "idle" };
                    if speak && rustdive::voice::available() {
                        // The voice runs on its own thread: the answer is on
                        // screen before the first word is spoken, and the
                        // microphone stays shut until `Spoke` comes back.
                        let tx = tx.clone();
                        std::thread::spawn(move || {
                            let short: String = text.chars().take(600).collect();
                            let _ = rustdive::voice::speak(&short);
                            let _ = tx.send(Msg::Spoke);
                        });
                    } else if live && start_listen(&mut listener, &tx) {
                        // Nothing to speak: the answer stays on the card and
                        // the microphone opens again at once.
                        mode = "starting";
                        patch(&fenster, &state, |s| s.mode = "starting");
                    } else {
                        mode = "idle";
                        patch(&fenster, &state, |s| s.mode = "idle");
                    }
                }
                Msg::Spoke if mode == "speaking" => {
                    if live && start_listen(&mut listener, &tx) {
                        mode = "starting";
                        let front = front_name();
                        patch(&fenster, &state, |s| {
                            s.mode = "starting";
                            // The answer stays on the card with its suggestion
                            // chips for a few seconds while the microphone
                            // re-opens; Expire folds the card back to the orb.
                            s.suggestions = suggestions_for(front.as_deref());
                            s.note = suggestion(front.as_deref());
                        });
                        let g = listener.as_ref().map(|l| l.serial).unwrap_or(0);
                        let tx2 = tx.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(5500));
                            let _ = tx2.send(Msg::Expire(g));
                        });
                    } else {
                        mode = "idle";
                        patch(&fenster, &state, |s| s.mode = "idle");
                    }
                }
                Msg::Expire(g) if current == Some(g) && mode == "listening" => {
                    patch(&fenster, &state, |s| {
                        if s.transcript.trim().is_empty() {
                            s.text.clear();
                            s.trace.clear();
                        }
                    });
                }
                // Events of a listener that has already been replaced.
                _ => {}
            }
        }

        if let Some(url) = fenster.adresse()
            && let Some(cmd) = cmd(&url)
        {
            fenster.js("history.replaceState(null, '', location.pathname)");
            match cmd {
                Cmd::Fit(h) => {
                    fit_h = h.clamp(150.0, 460.0);
                }
                Cmd::Talk => {
                    if mode != "working" && mode != "speaking" {
                        typing = false;
                        live = true;
                        let front = front_name();
                        if start_listen(&mut listener, &tx) {
                            mode = "starting";
                            patch(&fenster, &state, |s| {
                                s.mode = "starting";
                                s.text.clear();
                                s.transcript.clear();
                                s.trace.clear();
                                s.suggestions = suggestions_for(front.as_deref());
                                s.note = suggestion(front.as_deref());
                            });
                        } else {
                            patch(&fenster, &state, |s| {
                                s.note = "Speech helper is not next to the composer.".into()
                            });
                        }
                    }
                }
                Cmd::Halt => {
                    if mode == "listening" || mode == "starting" {
                        live = false;
                        if let Some(mut l) = listener.take() {
                            l.stop();
                        }
                        mode = "idle";
                        patch(&fenster, &state, |s| {
                            s.mode = "idle";
                            s.note = "Paused — click the orb or type.".into();
                        });
                    }
                }
                Cmd::Send(goal) => {
                    if mode != "working" && mode != "speaking" {
                        typing = false;
                        live = true;
                        // Hand the keyboard back before acting: a typed
                        // "click Save" acts on the app the person was in,
                        // not on this panel.
                        if let Some(p) = prev_front.take() {
                            crate::objc::app_aktivieren(p);
                            std::thread::sleep(Duration::from_millis(150));
                        }
                        patch(&fenster, &state, |s| s.transcript = goal.clone());
                        start_work(goal, None, &mut listener, &tx, &mut mode);
                        patch(&fenster, &state, |s| {
                            s.mode = "working";
                            s.text.clear();
                            s.trace.clear();
                            s.note = "Working…".into();
                        });
                    }
                }
                Cmd::Stop => {
                    if mode == "listening" || mode == "starting" {
                        live = false;
                        if let Some(mut l) = listener.take() {
                            l.stop();
                        }
                        mode = "idle";
                        patch(&fenster, &state, |s| {
                            s.mode = "idle";
                            s.note = "Paused — click the orb or type.".into();
                        });
                    } else {
                        let _ = rustdive::serve::stop_once();
                        patch(&fenster, &state, |s| s.note = "Stopped.".into());
                    }
                }
                Cmd::Compose(open) => {
                    typing = open;
                    if open {
                        // Typing needs keystrokes, and only the active
                        // app has a key window: the composer takes the
                        // keyboard for as long as the field is open and
                        // remembers whom to hand it back to.
                        let own = std::process::id() as i32;
                        if let Some(p) = rustdive_mac::ax::frontmost_pid()
                            && p != own
                        {
                            prev_front = Some(p);
                        }
                        fenster.aktivieren();
                        // Give the front switch a moment before the page
                        // focuses the field, so a typed goal acts after
                        // the keyboard really arrived here.
                        std::thread::sleep(Duration::from_millis(120));
                        fenster.fokus_eingabe();
                    } else if let Some(p) = prev_front.take() {
                        crate::objc::app_aktivieren(p);
                    }
                }
                Cmd::Dismiss => {
                    typing = false;
                    if let Some(p) = prev_front.take() {
                        crate::objc::app_aktivieren(p);
                    }
                    if mode == "listening" || mode == "starting" {
                        live = false;
                        if let Some(mut l) = listener.take() {
                            l.stop();
                        }
                        mode = "idle";
                    }
                    let front = front_name();
                    patch(&fenster, &state, |s| {
                        s.mode = "idle";
                        s.text.clear();
                        s.transcript.clear();
                        s.trace.clear();
                        s.suggestions = suggestions_for(front.as_deref());
                        s.note = suggestion(front.as_deref());
                    });
                }
                Cmd::Hide => {
                    if let Some(mut l) = listener.take() {
                        l.stop();
                    }
                    return std::process::ExitCode::SUCCESS;
                }
            }
        }

        // The app in front changes what is worth suggesting. Checked twice a
        // second is cheap (one pid and a list) and keeps the chips honest.
        if ticks.is_multiple_of(90) {
            let f = front_name();
            if f != last_front {
                last_front = f.clone();
                patch(&fenster, &state, |s| {
                    s.suggestions = suggestions_for(f.as_deref());
                    if s.mode == "idle" || s.mode == "listening" || s.mode == "starting" {
                        s.note = suggestion(f.as_deref());
                    }
                });
            }
        }

        // Live execution while speaking: the moment a partial transcript has
        // contained a complete fast command long enough to be stable, it runs —
        // without closing the microphone. A sentence that keeps growing runs
        // only the newly added steps; the final result then repeats nothing.
        if mode == "listening" && !partial_text.trim().is_empty() {
            let serial_now = listener.as_ref().map(|l| l.serial).unwrap_or(0);
            if let Some(plan) = intent::early_plan(&partial_text) {
                let already = early_fired
                    .as_ref()
                    .filter(|(g, _, _)| *g == serial_now)
                    .map(|(_, p, _)| p.clone());
                match already {
                    None => {
                        if partial_at.elapsed() >= EARLY_STABLE {
                            let outcome =
                                intent::execute_steps(&plan.steps, &plan.summary, Vec::new());
                            let lines = trace_lines(&outcome.trace);
                            let note = format!("Acted while listening · {}", outcome.note);
                            patch(&fenster, &state, |s| {
                                s.trace = lines;
                                s.note = note;
                            });
                            early_fired = Some((serial_now, plan, outcome));
                        }
                    }
                    Some(done) if done.steps != plan.steps => {
                        if let Some(rest) = intent::steps_after(&done.steps, &plan.steps)
                            && !rest.is_empty()
                            && let Some((_, _, prev)) = early_fired.take()
                        {
                            let more =
                                intent::execute_steps(&rest, &plan.summary, prev.trace.clone());
                            let merged = intent::Outcome {
                                ok: prev.ok && more.ok,
                                text: more.text,
                                note: more.note,
                                trace: more.trace,
                                ms: prev.ms + more.ms,
                            };
                            let lines = trace_lines(&merged.trace);
                            let note = format!("Acted while listening · {}", merged.note);
                            patch(&fenster, &state, |s| {
                                s.trace = lines;
                                s.note = note;
                            });
                            early_fired = Some((serial_now, plan, merged));
                        }
                    }
                    Some(_) => {}
                }
            }
        }

        // Window geometry: one step toward the size this state asks for.
        let open = {
            let s = state.lock().unwrap_or_else(|e| e.into_inner());
            wants_card(s.mode, &s.transcript, &s.text, typing)
        };
        let (tw, th) = if open {
            (OPEN_W, fit_h.max(188.0))
        } else {
            (COL_W, COL_H)
        };
        let nw = w + (tw - w) * 0.42;
        let nh = h + (th - h) * 0.42;
        let nw = if (tw - nw).abs() < 0.4 { tw } else { nw };
        let nh = if (th - nh).abs() < 0.4 { th } else { nh };
        if (nw - w).abs() > 0.01 || (nh - h).abs() > 0.01 {
            w = nw;
            h = nh;
            fenster.groesse(w, h);
        }

        // 16 ms: a click or a spoken syllable lands on the next frame instead
        // of up to three frames later, and an idle panel costs no measurable
        // CPU.
        fenster.takt(0.016);
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(60) && !fenster.offen() {
            if let Some(mut l) = listener.take() {
                l.stop();
            }
            return std::process::ExitCode::SUCCESS;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Cmd {
    Talk,
    Halt,
    Send(String),
    Stop,
    Compose(bool),
    Dismiss,
    Hide,
    Fit(f64),
}

fn cmd(url: &str) -> Option<Cmd> {
    let fragment = url.split_once("#rd-cmd:")?.1;
    let decoded = crate::entkodiere(fragment);
    let v: Value = serde_json::from_str(&decoded).ok()?;
    match v.get("op")?.as_str()? {
        "talk" => Some(Cmd::Talk),
        "halt" => Some(Cmd::Halt),
        "stop" => Some(Cmd::Stop),
        "hide" => Some(Cmd::Hide),
        "dismiss" => Some(Cmd::Dismiss),
        "fit" => Some(Cmd::Fit(
            v.get("h").and_then(Value::as_f64).unwrap_or(252.0),
        )),
        "compose" => Some(Cmd::Compose(
            v.get("open").and_then(Value::as_bool).unwrap_or(true),
        )),
        "send" => {
            let goal = v.get("goal")?.as_str()?.trim().to_string();
            (!goal.is_empty()).then_some(Cmd::Send(goal))
        }
        _ => None,
    }
}

/// The composer page: in the bundle's Resources, or the source tree.
fn hud_seite() -> String {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("../Resources/hud.html"));
        candidates.push(dir.join("hud.html"));
        candidates.push(dir.join("ui/hud.html"));
    }
    candidates.push(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/hud.html"));
    for c in candidates {
        if c.exists() {
            return c.to_string_lossy().to_string();
        }
    }
    eprintln!("hud.html not found next to the program or in the source tree.");
    String::from("/dev/null")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planner_json_becomes_a_card_result() {
        let out = "{\"step\":1,\"goal\":\"Save\",\"result\":\"green\"}\n{\"summary\":true,\"goal\":\"x\",\"stop\":\"done\",\"steps\":1,\"green\":1,\"model_round_trips\":2,\"model_ms\":120.0,\"ms\":900.0}\n";
        let (text, note, trace) = parse_planner_json(out).expect("parsed");
        assert!(text.contains("Planned and done"), "{text}");
        assert!(note.contains("2 model call(s)"), "{note}");
        assert_eq!(trace, vec!["✓ Save".to_string()]);
    }

    #[test]
    fn listener_lines_become_events() {
        assert_eq!(
            parse_event(r#"{"event":"partial","text":"open a"}"#),
            Some(Event::Partial("open a".into()))
        );
        assert_eq!(
            parse_event(r#"{"event":"final","text":"open a new tab","segment":1,"ms":1200.0}"#),
            Some(Event::Final("open a new tab".into()))
        );
        assert_eq!(
            parse_event(r#"{"event":"error","error":"microphone denied"}"#),
            Some(Event::Error("microphone denied".into()))
        );
        assert_eq!(parse_event(r#"{"event":"ready"}"#), Some(Event::Ready));
        assert_eq!(parse_event("Listening …"), None);
        assert_eq!(parse_event(r#"{"event":"other"}"#), None);
    }

    #[test]
    fn spoken_sentences_route_to_actions_not_prose() {
        use rustdive::intent::{Route, Step, route};
        assert_eq!(route("stop"), Route::Stop);
        assert_eq!(route("help"), Route::Help);
        assert_eq!(route("  "), Route::Empty);
        assert!(matches!(route("Wie ist das Wetter?"), Route::Answer(_)));
        match route("Mach das Fenster zu") {
            Route::Act(p) => assert_eq!(
                p.steps,
                vec![Step::Key {
                    combo: "cmd+w".into()
                }]
            ),
            other => panic!("window close must be an action, got {other:?}"),
        }
        match route("open a new tab") {
            Route::Act(p) => assert_eq!(
                p.steps,
                vec![Step::Key {
                    combo: "cmd+t".into()
                }]
            ),
            other => panic!("new tab must be an action, got {other:?}"),
        }
        match route("Starte Notizen") {
            Route::Act(p) => assert!(matches!(p.steps[0], Step::Launch { .. })),
            other => panic!("app launch must be an action, got {other:?}"),
        }
    }

    #[test]
    fn suggestions_follow_the_app_in_front() {
        let browser = suggestions_for(Some("Safari"));
        assert!(browser.iter().any(|(_, goal)| goal == "neuer Tab"));
        let notes = suggestions_for(Some("Notes"));
        assert!(notes.iter().any(|(_, goal)| goal == "speichern"));
        assert!(suggestions_for(None).is_empty());
    }

    #[test]
    fn the_card_opens_on_words_and_closes_when_empty() {
        assert!(!wants_card("idle", "", "", false));
        assert!(!wants_card("listening", "", "", false));
        assert!(wants_card("listening", "open a", "", false));
        assert!(wants_card("working", "", "", false));
        assert!(wants_card("speaking", "", "", false));
        assert!(wants_card("idle", "", "Done.", false));
        assert!(wants_card("idle", "", "", true));
    }

    #[test]
    fn options_are_read_from_the_fragment() {
        let send =
            "file:///x#rd-cmd:%7B%22op%22%3A%22send%22%2C%22goal%22%3A%22open%20a%20tab%22%7D";
        assert_eq!(cmd(send), Some(Cmd::Send("open a tab".into())));
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22talk%22%7D"),
            Some(Cmd::Talk)
        );
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22halt%22%7D"),
            Some(Cmd::Halt)
        );
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22stop%22%7D"),
            Some(Cmd::Stop)
        );
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22hide%22%7D"),
            Some(Cmd::Hide)
        );
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22dismiss%22%7D"),
            Some(Cmd::Dismiss)
        );
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22compose%22%2C%22open%22%3Atrue%7D"),
            Some(Cmd::Compose(true))
        );
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22fit%22%2C%22h%22%3A260%7D"),
            Some(Cmd::Fit(260.0))
        );
        assert_eq!(
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22send%22%2C%22goal%22%3A%22%20%22%7D"),
            None
        );
        assert_eq!(cmd("file:///x#rd-cmd:%7B%22op%22%3A%22nope%22%7D"), None);
    }
}
