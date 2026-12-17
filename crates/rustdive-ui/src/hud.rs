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
    Partial(String),
    Final(String),
    Error(String),
}

/// Reads one NDJSON line of the speech stream. Anything else is `None` — a
/// child printing a warning on stdout must not become a sentence.
pub fn parse_event(line: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    match v.get("event")?.as_str()? {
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

/// What a finished sentence asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    Stop,
    Help,
    Question(String),
    Action(String),
    Empty,
}

const STOP_WORDS: &[&str] = &[
    "stop", "stop it", "stop that", "halt", "cancel", "cancel that", "abort", "quiet",
    "stopp", "stoppe", "anhalten", "halt an", "halt stopp", "abbrechen", "abbruch", "ruhe",
];

const HELP_WORDS: &[&str] = &[
    "help",
    "what can you do",
    "what can you do?",
    "what can i say",
    "what do you do",
    "hilfe",
    "was kannst du",
    "was kannst du?",
    "was kann ich sagen",
    "wie funktioniert das",
];

/// Lowercase, trimmed, punctuation at the ends dropped — enough to compare a
/// spoken sentence with a fixed phrase without a parser.
fn plain(text: &str) -> String {
    let low = text.trim().to_lowercase();
    let trimmed = low.trim_end_matches(['.', '!', '?', '…', ',', ';', ':']);
    trimmed.trim().to_string()
}

/// Classifies a sentence. The action/question split is `chat::wants_action`,
/// the same classifier the window uses; everything else here is the small
/// vocabulary the composer itself answers.
pub fn classify(text: &str) -> Intent {
    let t = plain(text);
    if t.is_empty() {
        return Intent::Empty;
    }
    if STOP_WORDS.contains(&t.as_str()) {
        return Intent::Stop;
    }
    // "what can you do" with filler words around it: "hey, what can you do",
    // "was kannst du eigentlich machen"
    if HELP_WORDS.contains(&t.as_str())
        || t.starts_with("was kannst du")
        || t.starts_with("what can you do")
        || t.ends_with(" what can you do")
    {
        return Intent::Help;
    }
    if rustdive::chat::wants_action(text) {
        Intent::Action(text.trim().to_string())
    } else {
        Intent::Question(text.trim().to_string())
    }
}

/// The answer to "help" — no model, so it works on any Mac on the first run.
pub fn help_answer() -> String {
    "I can press buttons, open menus and type in the app that is in front of you, \
     and I can answer questions. Say what you want, like \"open a new tab\" or \
     \"scroll down\", or ask anything. I stop when you say stop, and anything \
     risky asks first."
    .into()
}

/// The note under the composer while idle: names the app in front and gives
/// one thing to try, so the panel is never just an empty field.
pub fn suggestion(front: Option<&str>) -> String {
    match front {
        Some(name) => format!("In {name} — say what to do, or ask a question."),
        None => "No app in front — ask a question, or switch to an app and say what to do.".into(),
    }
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
    /// What the worker produced: the sentence to show, the note under it, and
    /// whether the system voice should read it out.
    Work {
        text: String,
        note: String,
        speak: bool,
    },
    /// The voice has finished; the microphone may open again.
    Spoke,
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
}

fn push(fenster: &crate::objc::Fenster, s: &Show) {
    let v = json!({
        "mode": s.mode,
        "transcript": s.transcript,
        "text": s.text,
        "note": s.note,
        "reachable": s.reachable,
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

/// The app name after a launch verb: "open Safari" → "Safari", "starte
/// Notizen" → "Notizen". Pure text, so a test can hold it.
fn launch_words(goal: &str) -> Option<String> {
    let trimmed = goal.trim().trim_end_matches(['.', '!', '?', ',']);
    let mut words = trimmed.split_whitespace();
    let verb = words.next()?.to_lowercase();
    if !["open", "launch", "start", "starte", "öffne", "oeffne"].contains(&verb.as_str()) {
        return None;
    }
    let name = words.collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 40 {
        return None;
    }
    Some(name)
}

/// "open Safari": the name resolves to an installed application, through the
/// system's own app lookup. Launching is not a click and not a keystroke, so
/// the gate has nothing to gate — and the decision and the launch still go
/// into the journal like every other action. `None` when the words after the
/// verb are not an installed app: "open a new tab" stays an action in the app
/// in front.
fn launch_target(goal: &str) -> Option<std::path::PathBuf> {
    let name = launch_words(goal)?;
    let ws = crate::objc::s_id(crate::objc::klasse("NSWorkspace"), "sharedWorkspace");
    if ws.is_null() {
        return None;
    }
    let nsname = crate::objc::text(&name);
    if nsname.id().is_null() {
        return None;
    }
    let path = crate::objc::s_id_id(ws, "fullPathForApplication:", nsname.id());
    let path = crate::objc::s_string(path)?;
    let path = path.trim().to_string();
    (!path.is_empty()).then(|| std::path::PathBuf::from(path))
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

    let state = Mutex::new(Show {
        mode: "idle",
        transcript: String::new(),
        text: String::new(),
        note: String::new(),
        reachable: false,
    });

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

    patch(&fenster, &state, |s| {
        s.note = suggestion(front_name().as_deref());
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
    // talk.
    if start_listen(&mut listener, &tx) {
        mode = "listening";
        patch(&fenster, &state, |s| s.mode = "listening");
    } else {
        patch(&fenster, &state, |s| {
            s.note = "No speech helper — type below.".into();
        });
    }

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
        let handle_goal = |goal: String,
                           listener: &mut Option<Listener>,
                           tx: &mpsc::Sender<Msg>,
                           mode: &mut &'static str| {
            if let Some(mut l) = listener.take() {
                l.stop();
            }
            *mode = "working";
            let tx = tx.clone();
            std::thread::spawn(move || {
                let text: String;
                let note: String;
                let speak: bool;
                match classify(&goal) {
                    Intent::Empty => {
                        text = String::new();
                        note = String::new();
                        speak = false;
                    }
                    Intent::Help => {
                        text = help_answer();
                        note = "Help · no model".into();
                        speak = true;
                    }
                    Intent::Question(q) => match rustdive::llm::answer(&q) {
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
                    },
                    Intent::Action(a) => {
                        if let Some(app) = launch_target(&a) {
                            let shown = app
                                .file_stem()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| app.display().to_string());
                            let _ = rustdive::serve::journal_direct(
                                rustdive_core::journal::Kind::Decide,
                                format!("intent action=launch app={shown}"),
                            );
                            let opened = std::process::Command::new("/usr/bin/open")
                                .arg("-a")
                                .arg(&app)
                                .status()
                                .map(|s| s.success())
                                .unwrap_or(false);
                            if opened {
                                let _ = rustdive::serve::journal_direct(
                                    rustdive_core::journal::Kind::Act,
                                    format!("action=launch app={shown}"),
                                );
                            }
                            text = if opened {
                                format!("Opened {shown}.")
                            } else {
                                format!("{shown} did not open — nothing else was done.")
                            };
                            note = if opened {
                                format!("Launched · {shown}")
                            } else {
                                format!("Not launched · {shown}")
                            };
                            speak = opened;
                        } else {
                            let pid = rustdive_mac::ax::frontmost_pid();
                            match pid {
                                None => {
                                    text =
                                        "No app is in front — open the app you mean and say it again."
                                            .into();
                                    note = "No target".into();
                                    speak = true;
                                }
                                Some(pid) => {
                                    let ok = rustdive::run::run(pid, &a, true, 180);
                                    text = if ok {
                                        "Done.".into()
                                    } else {
                                        "That did not work — nothing more was pressed.".into()
                                    };
                                    note = if ok {
                                        format!("Done · {a}")
                                    } else {
                                        format!("Not done · {a}")
                                    };
                                    speak = true;
                                }
                            }
                        }
                    }
                    Intent::Stop => {
                        let _ = rustdive::serve::stop_once();
                        text = "Stopped.".into();
                        note = String::new();
                        speak = false;
                    }
                }
                let _ = tx.send(Msg::Work { text, note, speak });
            });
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
                    if mode == "listening" {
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
                Msg::Speech(_, Event::Partial(t)) if current.is_some() => {
                    if mode == "listening" {
                        let shown = t.trim().to_string();
                        patch(&fenster, &state, |s| {
                            s.transcript = shown.clone();
                        });
                    }
                }
                Msg::Speech(_, Event::Error(e)) if current.is_some() => {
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
                    patch(&fenster, &state, |s| {
                        s.transcript = t.clone();
                    });
                    // Words heard while already working: only "stop" is acted
                    // on, everything else waits (the mic is normally shut then).
                    if mode == "working" || mode == "speaking" {
                        if classify(&t) == Intent::Stop {
                            let _ = rustdive::serve::stop_once();
                            patch(&fenster, &state, |s| s.note = "Stopped.".into());
                        }
                        continue;
                    }
                    handle_goal(t, &mut listener, &tx, &mut mode);
                    patch(&fenster, &state, |s| {
                        s.mode = "working";
                        s.note = "Working…".into();
                    });
                }
                Msg::Work { text, note, speak } => {
                    patch(&fenster, &state, |s| {
                        s.mode = if speak { "speaking" } else { "idle" };
                        s.text = text.clone();
                        s.note = note.clone();
                        s.transcript.clear();
                    });
                    mode = if speak { "speaking" } else { "idle" };
                    if speak && rustdive::say::available() {
                        // The voice runs on its own thread: the answer is on
                        // screen before the first word is spoken, and the
                        // microphone stays shut until `Spoke` comes back.
                        let tx = tx.clone();
                        std::thread::spawn(move || {
                            let short: String = text.chars().take(240).collect();
                            let _ = rustdive::say::run(&short);
                            let _ = tx.send(Msg::Spoke);
                        });
                    } else if live && start_listen(&mut listener, &tx) {
                        mode = "listening";
                        patch(&fenster, &state, |s| s.mode = "listening");
                    } else {
                        mode = "idle";
                    }
                }
                Msg::Spoke => {
                    if mode == "speaking" {
                        if live && start_listen(&mut listener, &tx) {
                            mode = "listening";
                            patch(&fenster, &state, |s| s.mode = "listening");
                        } else {
                            mode = "idle";
                            patch(&fenster, &state, |s| s.mode = "idle");
                        }
                    }
                }
                // Events of a listener that has already been replaced.
                _ => {}
            }
        }

        if let Some(url) = fenster.adresse() {
            if let Some(cmd) = cmd(&url) {
                fenster.js("history.replaceState(null, '', location.pathname)");
                match cmd {
                    Cmd::Talk => {
                        if mode != "working" && mode != "speaking" {
                            typing = false;
                            live = true;
                            if start_listen(&mut listener, &tx) {
                                mode = "listening";
                                patch(&fenster, &state, |s| {
                                    s.mode = "listening";
                                    s.text.clear();
                                    s.transcript.clear();
                                    s.note = suggestion(front_name().as_deref());
                                });
                            } else {
                                patch(&fenster, &state, |s| {
                                    s.note = "Speech helper is not next to the composer.".into()
                                });
                            }
                        }
                    }
                    Cmd::Halt => {
                        if mode == "listening" {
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
                            handle_goal(goal, &mut listener, &tx, &mut mode);
                            patch(&fenster, &state, |s| {
                                s.mode = "working";
                                s.text.clear();
                                s.note = "Working…".into();
                            });
                        }
                    }
                    Cmd::Stop => {
                        if mode == "listening" {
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
                        if mode == "listening" {
                            live = false;
                            if let Some(mut l) = listener.take() {
                                l.stop();
                            }
                            mode = "idle";
                        }
                        patch(&fenster, &state, |s| {
                            s.mode = "idle";
                            s.text.clear();
                            s.transcript.clear();
                            s.note = suggestion(front_name().as_deref());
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
        }

        // Window geometry: one step toward the size this state asks for.
        let open = {
            let s = state.lock().unwrap_or_else(|e| e.into_inner());
            wants_card(s.mode, &s.transcript, &s.text, typing)
        };
        let (tw, th) = if open {
            (OPEN_W, OPEN_H)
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
        assert_eq!(parse_event("Listening …"), None);
        assert_eq!(parse_event(r#"{"event":"other"}"#), None);
    }

    #[test]
    fn sentences_are_classified() {
        assert_eq!(classify("stop"), Intent::Stop);
        assert_eq!(classify("Stop!"), Intent::Stop);
        assert_eq!(classify("Anhalten."), Intent::Stop);
        assert_eq!(classify("  "), Intent::Empty);
        assert_eq!(classify("help"), Intent::Help);
        assert_eq!(classify("what can you do?"), Intent::Help);
        assert_eq!(classify("was kannst du eigentlich machen"), Intent::Help);
        assert_eq!(
            classify("what is the capital of France?"),
            Intent::Question("what is the capital of France?".into())
        );
        assert_eq!(
            classify("open a new tab"),
            Intent::Action("open a new tab".into())
        );
    }

    #[test]
    fn a_launch_verb_names_the_app() {
        assert_eq!(launch_words("open Safari"), Some("Safari".into()));
        assert_eq!(launch_words("Starte Notizen."), Some("Notizen".into()));
        assert_eq!(launch_words("scroll down"), None);
        assert_eq!(launch_words("open"), None);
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
        let send = "file:///x#rd-cmd:%7B%22op%22%3A%22send%22%2C%22goal%22%3A%22open%20a%20tab%22%7D";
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
            cmd("file:///x#rd-cmd:%7B%22op%22%3A%22send%22%2C%22goal%22%3A%22%20%22%7D"),
            None
        );
        assert_eq!(cmd("file:///x#rd-cmd:%7B%22op%22%3A%22nope%22%7D"), None);
    }
}
