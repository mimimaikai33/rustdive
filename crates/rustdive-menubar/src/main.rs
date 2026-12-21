//! Menu bar: a mirror onto the service.
//!
//! No button, no setting, no animation. A symbol that shows the state, and a
//! menu that names the numbers.
//!
//! The point at which this file becomes interesting is the thread:
//! `serve::request` waits up to 120 s for an answer. If that ran on the main
//! thread, a hanging service would freeze the menu bar — and "Quit" would no
//! longer be reachable. So a separate thread asks, the result comes back over
//! a channel, and while none has arrived the last picture stays.

#[cfg(target_os = "macos")]
mod hotkeys;
#[cfg(target_os = "macos")]
mod objc;
#[cfg(target_os = "macos")]
mod overlay;
mod dot;
mod recording;
mod status;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

/// From when "no answer" stands instead of the last picture.
const GEDULD: Duration = Duration::from_secs(3);

/// Tick of the event loop in seconds. This is a wait, not compute time:
/// `takt` blocks until an event arrives or the deadline ends. 0.1 s so the
/// overlay can draw a ring before a fast press lands; the service is asked
/// only every fifth tick.
const TAKT: f64 = 0.1;
/// How often the service is asked for its state.
const ABFRAGE: Duration = Duration::from_millis(500);

/// How often the recording state file is read. The session publishes every
/// frame (two seconds at the default rate); half a second keeps the indicator
/// within one tick of the truth without re-reading the file on every 0.1 s
/// tick.
const AUFNAHME_ABFRAGE: Duration = Duration::from_millis(500);

/// The dot's tooltip and VoiceOver label while it is shown. One sentence,
/// like every other hint this bar carries.
const AUFNAHME_HINWEIS: &str =
    "RustDive · screen recording active — the desktop is captured on this Mac, nothing leaves it";

/// Asks the service for everything the menu bar shows.
///
/// Two requests, not one: `ping` and `trust` are separate branches, and the
/// round trip is the one of `ping` — that is the number a user connects with
/// "does it respond".
fn hole(ort: &str) -> status::Snapshot {
    let start = Instant::now();
    let ping = rustdive::serve::request(&serde_json::json!({"op": "ping"}));
    let rundreise_ms = start.elapsed().as_secs_f64() * 1000.0;
    let freigabe = rustdive::serve::request(&serde_json::json!({"op": "trust"}));
    status::Snapshot {
        erreichbar: ping.is_some(),
        rundreise_ms,
        ping,
        freigabe,
        ort: ort.to_string(),
        erste_antwort: false,
        angehalten: false,
        laeuft: false,
        gebeten: false,
        aufnahme: status::Aufnahme::default(),
    }
}

fn zaehler(v: &Option<Value>) -> Option<u64> {
    v.as_ref()?.get("captures")?.as_u64()
}

/// The recording session as the bar shows it right now: the user's switch,
/// the brake, and the session's own published state. Reads files, not the
/// service — the session runs with or without one, and the brake is a file
/// that the hotkey and `rustdive stop` write.
fn lese_aufnahme() -> status::Aufnahme {
    let an = recording::schalter_lesen();
    let brake = rustdive::serve::brake_is_set();
    recording::blick(an, brake, recording::zustand_lesen())
}

#[cfg(target_os = "macos")]
fn zeichne(bar: &mut objc::Menubar, b: &status::Snapshot) {
    // SAFETY: main thread only, and `bar` is the only object pointing at
    // these pointers.
    unsafe {
        bar.form(status::form(b));
        bar.zeilen(&status::menue(b));
    }
}

/// One menu bar, ever. A second launch exits quietly instead of stacking two
/// status items and two overlays on the screen.
#[cfg(target_os = "macos")]
fn bar_lock() -> Option<std::fs::File> {
    let path = rustdive::serve::journal_path().with_file_name("bar.lock");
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
fn main() -> ExitCode {
    let Some(_only_one) = bar_lock() else {
        return ExitCode::SUCCESS;
    };
    let ort = rustdive::serve::socket_path().display().to_string();

    let mut blick = status::Snapshot {
        erreichbar: false,
        rundreise_ms: 0.0,
        ping: None,
        freigabe: None,
        ort: ort.clone(),
        erste_antwort: false,
        angehalten: false,
        laeuft: false,
        gebeten: false,
        aufnahme: lese_aufnahme(),
    };

    let (tx, rx) = mpsc::channel::<status::Snapshot>();
    let unterwegs = Arc::new(AtomicBool::new(false));
    let mut letzte_antwort = Instant::now();
    let mut gemeldet = false;

    // SAFETY: first call, main thread, no events yet.
    let mut bar = unsafe { objc::Menubar::neu() };
    zeichne(&mut bar, &blick);
    #[cfg(target_os = "macos")]
    let _ = hotkeys::install();
    // The click-through overlay that draws the target ring and marks. It reads
    // target.json beside the brake; without it nothing is drawn on screen.
    #[cfg(target_os = "macos")]
    let mut ring = unsafe { overlay::Overlay::neu() };
    #[cfg(target_os = "macos")]
    let ring_path = rustdive::serve::journal_path().with_file_name("target.json");
    // The always-on capture session runs on its own thread; this loop only
    // reads the small state file it publishes. Started here, after the
    // single-instance lock, so exactly one session ever runs.
    #[cfg(target_os = "macos")]
    recording::start();
    let mut letzter_punkt = false;
    let mut naechste_aufnahme = Instant::now();
    let mut naechste_abfrage = Instant::now();

    loop {
        if objc::nimm_quit() {
            match rustdive::session::quit_current_bundle() {
                Ok(_) => return ExitCode::SUCCESS,
                Err(e) => eprintln!("RustDive could not finish quitting: {e}"),
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(r) = ring.as_mut() {
            r.tick(&ring_path);
        }
        // Global keys: the stop key toggles the brake, the show/hide key
        // toggles the composer. Flags are set by the Carbon/tap handlers.
        #[cfg(target_os = "macos")]
        {
            if hotkeys::took_stop() {
                let was_set = rustdive::serve::brake_is_set();
                let _ = rustdive::serve::stop_lockfree(was_set, "hotkey");
            }
            if hotkeys::took_hud() {
                toggle_hud();
            }
            if hotkeys::took_hold_down() {
                hold_state(false);
                ensure_hud();
            }
            if hotkeys::took_hold_up() {
                hold_state(true);
            }
        }
        // A click in the menu only sets a flag; the tick does the work.
        if objc::nimm_stop() {
            blick.angehalten = !blick.angehalten;
            zeichne(&mut bar, &blick);
        }
        if objc::nimm_dashboard() {
            open_dashboard();
        }
        if objc::nimm_gebeten() {
            blick.gebeten = true;
            zeichne(&mut bar, &blick);
        }
        // The recording toggle from the menu, and the indicator refresh.
        // Both read files, not the service: the session runs with or without
        // one, and the brake is a file the hotkey and `rustdive stop` write.
        if objc::nimm_aufnahme() {
            match recording::umschalten() {
                Ok(an) => eprintln!("Screen recording {}", if an { "on" } else { "off" }),
                Err(e) => eprintln!("Screen recording could not be toggled: {e}"),
            }
            // Re-read at once: the menu should answer within this tick.
            naechste_aufnahme = Instant::now();
        }
        if Instant::now() >= naechste_aufnahme {
            naechste_aufnahme = Instant::now() + AUFNAHME_ABFRAGE;
            let neu = lese_aufnahme();
            if neu != blick.aufnahme {
                blick.aufnahme = neu;
                zeichne(&mut bar, &blick);
            }
            // The dot follows the view, and the view already folds in the
            // brake: the indicator goes dark within one tick of ⌥⌘D, even
            // while a frame is still in flight.
            let punkt = blick.aufnahme.an && blick.aufnahme.aktiv;
            if punkt != letzter_punkt {
                letzter_punkt = punkt;
                // SAFETY: main thread, as every call into the bar.
                unsafe { bar.aufnahme_punkt(punkt, AUFNAHME_HINWEIS) };
            }
        }

        if let Ok(mut neu) = rx.try_recv() {
            // "running" means: the service has made a capture since the last
            // tick. That is derived from a number it reports anyway, not a
            // measurement of our own.
            neu.laeuft = match (zaehler(&blick.ping), zaehler(&neu.ping)) {
                (Some(vorher), Some(nachher)) => nachher > vorher,
                _ => false,
            };
            // The first request came back, even if it failed. Only after that
            // is "no service" a statement rather than a suspicion.
            neu.erste_antwort = true;
            neu.angehalten = blick.angehalten;
            neu.gebeten = blick.gebeten;
            // The recording view is local to this process; a poll answer
            // knows nothing about it and must not wipe it.
            neu.aufnahme = blick.aufnahme.clone();
            blick = neu;
            letzte_antwort = Instant::now();
            gemeldet = false;
            zeichne(&mut bar, &blick);
        }

        if !blick.angehalten
            && !unterwegs.load(Ordering::Acquire)
            && Instant::now() >= naechste_abfrage
        {
            naechste_abfrage = Instant::now() + ABFRAGE;
            unterwegs.store(true, Ordering::Release);
            let tx = tx.clone();
            let ort = ort.clone();
            let flag = Arc::clone(&unterwegs);
            std::thread::spawn(move || {
                let b = hole(&ort);
                // Release first, then send: the other way round the next
                // thread could start before this result has arrived.
                flag.store(false, Ordering::Release);
                let _ = tx.send(b);
            });
        } else if !blick.angehalten && !gemeldet && letzte_antwort.elapsed() > GEDULD {
            // The service runs but does not answer. That is something other
            // than "no service" and has a shape of its own.
            gemeldet = true;
            blick.erreichbar = false;
            blick.erste_antwort = true;
            zeichne(&mut bar, &blick);
        }

        // SAFETY: main thread. Blocks for up to TAKT seconds.
        unsafe { bar.takt(TAKT) };
    }
}

/// Opens the workspace window beside the menu bar. The window has its own
/// single-instance lock, so a second request exits instead of stacking.
#[cfg(target_os = "macos")]
fn open_dashboard() {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let ui = dir.join("rustdive-ui");
        if ui.exists() {
            let _ = std::process::Command::new(&ui)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    }
}

/// Shows or hides the floating composer: the HUD process is started when it
/// is not running and asked to end when it is. The single-instance lock keeps
/// a second composer from stacking on the first.
#[cfg(target_os = "macos")]
fn hud_pids() -> Vec<String> {
    let out = std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", "rustdive-ui --hud"])
        .output();
    out.ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn spawn_hud() {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let hud = dir.join("rustdive-ui");
        if hud.exists() {
            let _ = std::process::Command::new(&hud)
                .arg("--hud")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    }
}

fn toggle_hud() {
    let pids = hud_pids();
    if !pids.is_empty() {
        for pid in pids {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-TERM", &pid])
                .status();
        }
        return;
    }
    spawn_hud();
}

/// Hold-to-talk: the composer polls this file; "down" opens the microphone,
/// "up" lets the sentence finish and closes it. A file works across the two
/// processes without another socket.
fn hold_state(up: bool) {
    let path = rustdive::serve::journal_path().with_file_name("hold.state");
    let _ = std::fs::write(path, if up { "up\n" } else { "down\n" });
}

fn ensure_hud() {
    if hud_pids().is_empty() {
        spawn_hud();
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("The menu bar is macOS only.");
    ExitCode::from(1)
}
