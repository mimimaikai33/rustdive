//! The always-on screen capture session of the menu bar process.
//!
//! When RustDive.app starts, it starts the menu bar (`rustdive-bar`), and the
//! menu bar starts this session: a loop that captures the whole desktop at a
//! low rate for as long as the process lives. The point is the same one
//! Freefall makes with screen sharing at launch — capture is *on*, not
//! something that happens only when a command asks for it — and the menu bar
//! shows that state truthfully: a red dot in the bar exactly while frames are
//! flowing, a line in the menu that says what is true right now.
//!
//! Why this lives in the menu bar process and not in the service: the service
//! serialises every request behind one lock and must never wait on a capture;
//! the menu bar's main loop, in turn, must never wait on capture either (the
//! same reason `rustdive-ui` runs its stream as a child process). So the
//! capture runs on its own thread here, and the main loop only reads the small
//! state file this module publishes — the same file-based pattern the overlay
//! already uses with `target.json`.
//!
//! Sparsamness is the design, not an afterthought. One round is one desktop
//! capture (~60–150 ms here) plus a 16x16 luminance grid, which is nearly
//! free; a change is a grid that moved past the same threshold
//! `rustdive stream` uses. The default rate is one frame every two seconds
//! (`STANDARD_HZ`), bounded to `HZ_MIN..=HZ_MAX`.
//!
//! OCR is deliberately NOT part of this loop, and the measurement is why:
//! the first Vision pass in a fresh process stalls it for 10–30 s on this
//! machine (CoreML/ANE model load — seen directly: the bar published its
//! first state only after that stall, and every later OCR stalled a round
//! long enough for the state file to go stale and the indicator to blink
//! off). Nothing consumes the recognized text — no emission, no model, no
//! file — so OCR would buy a counter nobody reads at the price of an
//! indicator that blinks. Whoever wants the screen read densely uses
//! `rustdive stream`; this loop only proves that capture is running.
//!
//! Privacy is structural, not promised. The loop captures pixels inside this
//! process and keeps them there: no PNG is encoded, no text and no image is
//! written to disk, no model is called, no socket is opened. The state file
//! carries counters and timestamps only — no hashes, no words, no pixels. The
//! caption-role path of `rustdive stream` is deliberately not used; nothing
//! here sends anything anywhere, and the only configured model roles in this
//! project are untouched by this module.
//!
//! The brake is honoured twice. The loop reads `rustdive::serve::brake_is_set()`
//! before every frame, so `⌥⌘D`, `rustdive stop` and the double-Esc all stop
//! the capture within one period; the menu bar's own view reads the brake
//! again when it builds the indicator, so the dot goes dark within one tick
//! even while a frame is still in flight. The brake suspends the session; it
//! does not flip the user's switch — when a human releases the brake, a
//! session that was on resumes, exactly like the menu bar's own polling does.
//!
//! Two files beside the journal carry the state, both owner-only (0600 in the
//! 0700 directory, written atomically through a temporary file, symlink
//! refused — the same rules the brake marker lives by):
//!
//! * `recording.on` — the user's switch, content `on` or `off`. Missing means
//!   the product default: on. Unreadable or unparseable means off — for a
//!   capture, the fail-closed direction is not capturing.
//! * `recording.json` — what the loop last published about itself. A reader
//!   treats it as live only while its `at` is young ([`frisch_ab`]); a stale
//!   file means the thread is gone, and the indicator says so instead of
//!   claiming a recording that no longer runs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::status::Aufnahme;

/// The default capture rate: one frame every two seconds. Measured against
/// the cost above, that is a few percent of one core on an idle screen and
/// still quick enough that the dot appears right after launch.
pub const STANDARD_HZ: f64 = 0.5;
/// The slowest allowed rate — the same floor `rustdive stream --hz` clamps to.
pub const HZ_MIN: f64 = 0.25;
/// The fastest allowed rate. Lower than the stream's ceiling on purpose: this
/// loop runs forever, and a rate somebody set once must not become a permanent
/// CPU fire.
pub const HZ_MAX: f64 = 2.0;
/// A reason string is capped here, in the file and in the menu alike.
pub const GRUND_CAP: usize = 160;

/// Where the user's switch lives: beside the journal, like the brake.
pub fn schalter_pfad() -> PathBuf {
    rustdive::serve::journal_path().with_file_name("recording.on")
}

/// Where the loop publishes its state: beside the journal, like the brake.
pub fn zustand_pfad() -> PathBuf {
    rustdive::serve::journal_path().with_file_name("recording.json")
}

/// The switch at a given path. Missing file means the default: on. Anything
/// unreadable or not exactly `on` means off — fail-closed for a capture.
fn schalter_lesen_at(pfad: &Path) -> bool {
    match std::fs::read_to_string(pfad) {
        Ok(inhalt) => inhalt.trim().eq_ignore_ascii_case("on"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// The user's switch as it stands right now.
pub fn schalter_lesen() -> bool {
    schalter_lesen_at(&schalter_pfad())
}

/// Flips the switch at a given path and returns the new state. The write is
/// atomic and owner-only; a symlink at the path is refused, because a switch
/// file that writes through a link would write wherever the link points.
fn umschalten_at(pfad: &Path) -> Result<bool, String> {
    let neu = !schalter_lesen_at(pfad);
    schreibe_atomisch(pfad, if neu { b"on\n" } else { b"off\n" })?;
    Ok(neu)
}

/// Flips the user's switch. The loop reads the file every period, so the new
/// state takes effect within one frame time; the menu re-reads it on its next
/// tick.
pub fn umschalten() -> Result<bool, String> {
    umschalten_at(&schalter_pfad())
}

/// Writes bytes atomically: a private temporary file beside the destination,
/// synced, then renamed into place. A reader sees the old file or the new
/// one, never a half-written one. 0600, because both files are owner
/// decisions.
fn schreibe_atomisch(pfad: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = pfad.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(pfad)
        && meta.file_type().is_symlink()
    {
        return Err(format!(
            "{} is a symlink, refusing to write through it",
            pfad.display()
        ));
    }
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = pfad.parent().unwrap_or_else(|| Path::new("."));
    let name = pfad
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording");
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".{name}.tmp.{}.{nonce}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", tmp.display()));
    }
    drop(file);
    if let Err(e) = std::fs::rename(&tmp, pfad) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", pfad.display()));
    }
    Ok(())
}

/// What the loop publishes about itself. Counters and times only — no pixels,
/// no text, no hashes — so the file itself is not a recording of anything.
#[derive(Debug, Clone, PartialEq)]
struct Zustand {
    an: bool,
    aktiv: bool,
    grund: String,
    frames: u64,
    changes: u64,
    hz: f64,
    at: u64,
    pid: u32,
}

impl Zustand {
    fn als_json(&self) -> String {
        serde_json::json!({
            "an": self.an,
            "aktiv": self.aktiv,
            "grund": self.grund,
            "frames": self.frames,
            "changes": self.changes,
            "hz": self.hz,
            "at": self.at,
            "pid": self.pid,
        })
        .to_string()
    }
}

fn zustand_schreiben_at(pfad: &Path, z: &Zustand) -> Result<(), String> {
    schreibe_atomisch(pfad, z.als_json().as_bytes())
}

/// What a reader makes of the state file. Fields stay private: the only
/// consumer is [`blick`], so a reader cannot mistake a counter for a claim.
#[derive(Debug, Clone, PartialEq)]
pub struct Gelesen {
    aktiv: bool,
    grund: String,
    frames: u64,
    changes: u64,
    hz: f64,
}

/// How old a published state may be and still count as live, in seconds.
///
/// The loop publishes every period, so the gap between two writes is one
/// period plus one capture. The window is three periods plus four seconds of
/// margin, clamped to 8–16 s (both bounds reachable within the allowed rate
/// range): long enough that a slow frame never reads as a dead thread, short
/// enough that a dead thread stops claiming a recording within seconds.
pub fn frisch_ab(hz: f64) -> f64 {
    let hz = if hz.is_finite() {
        hz.clamp(HZ_MIN, HZ_MAX)
    } else {
        STANDARD_HZ
    };
    (3.0 / hz + 4.0).clamp(8.0, 16.0)
}

/// The state file at a given path, as of `jetzt`. `None` when the file is
/// missing, unparseable, or too old to be live — every one of those means the
/// same thing to the indicator: no recording is running.
///
/// Defensive on purpose: every field is optional with a bounded default, the
/// rate is clamped, the reason is capped and flattened to one line, and a
/// file somebody edited by hand cannot invent a frame counter the loop never
/// counted — it can only claim numbers, which the freshness rule then
/// outlives.
fn zustand_lesen_at(pfad: &Path, jetzt: u64) -> Option<Gelesen> {
    let text = std::fs::read_to_string(pfad).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let hz_roh = v.get("hz").and_then(Value::as_f64).unwrap_or(STANDARD_HZ);
    let hz = if hz_roh.is_finite() {
        hz_roh.clamp(HZ_MIN, HZ_MAX)
    } else {
        STANDARD_HZ
    };
    let at = v.get("at").and_then(Value::as_u64).unwrap_or(0);
    if jetzt.saturating_sub(at) as f64 > frisch_ab(hz) {
        return None;
    }
    let grund_roh = v.get("grund").and_then(Value::as_str).unwrap_or("");
    Some(Gelesen {
        aktiv: v.get("aktiv").and_then(Value::as_bool).unwrap_or(false),
        grund: grund_kurz(grund_roh),
        frames: v.get("frames").and_then(Value::as_u64).unwrap_or(0),
        changes: v.get("changes").and_then(Value::as_u64).unwrap_or(0),
        hz,
    })
}

/// The state file as it stands right now.
pub fn zustand_lesen() -> Option<Gelesen> {
    zustand_lesen_at(&zustand_pfad(), jetzt())
}

/// A reason string as it may live in the file and the menu: capped and
/// flattened to one line. An error text is not a place for a novel, and a
/// newline in a menu title would break the row.
fn grund_kurz(roh: &str) -> String {
    roh.replace(['\n', '\r'], " ")
        .chars()
        .take(GRUND_CAP)
        .collect()
}

/// The configured rate, bounded. A value outside the bounds is clamped rather
/// than refused: a typo must not silence the session, and an unbounded value
/// must not turn it into a CPU fire.
fn hz_aus(setting: Option<String>) -> f64 {
    setting
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(HZ_MIN, HZ_MAX))
        .unwrap_or(STANDARD_HZ)
}

/// Seconds since the epoch, the time base the state file carries.
pub fn jetzt() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The menu bar's picture of the session, from the three things that decide
/// it: the user's switch, the brake, and the last published state. Pure, so
/// the indicator's truthfulness is testable without a screen.
///
/// The order is the semantics: the switch gates everything, the brake
/// overrides an enabled session, and only then does the published state
/// speak. A stale or missing state file is "not running" — never a guessed
/// "active".
pub fn blick(an: bool, brake: bool, gelesen: Option<Gelesen>) -> Aufnahme {
    if !an {
        return Aufnahme {
            an,
            aktiv: false,
            grund: "off".into(),
            frames: 0,
            changes: 0,
            hz: STANDARD_HZ,
        };
    }
    if brake {
        return Aufnahme {
            an,
            aktiv: false,
            grund: "brake".into(),
            frames: 0,
            changes: 0,
            hz: STANDARD_HZ,
        };
    }
    match gelesen {
        Some(g) => Aufnahme {
            an,
            aktiv: g.aktiv,
            grund: g.grund,
            frames: g.frames,
            changes: g.changes,
            hz: g.hz,
        },
        None => Aufnahme {
            an,
            aktiv: false,
            grund: "not running".into(),
            frames: 0,
            changes: 0,
            hz: STANDARD_HZ,
        },
    }
}

/// The rate this process runs at: the `recording_hz` setting when it parses,
/// bounded, otherwise the default. Read once at thread start — a running
/// session does not change its pace under itself.
#[cfg(target_os = "macos")]
fn konfigurierte_hz() -> f64 {
    hz_aus(rustdive::config::setting("recording_hz"))
}

/// Starts the session on its own thread. Call once, from the menu bar's
/// `main`, after the single-instance lock is held.
#[cfg(target_os = "macos")]
pub fn start() {
    std::thread::spawn(imp::laeuft);
}

#[cfg(target_os = "macos")]
mod imp {
    //! The capture loop itself. macOS only — the capture backend is.

    use super::*;
    use rustdive_mac::screen;
    use std::time::Instant;

    /// What one frame needs to remember until the next.
    struct FrameZustand {
        prev_grid: Vec<u8>,
        frames: u64,
        changes: u64,
    }

    impl FrameZustand {
        fn neu() -> Self {
            FrameZustand {
                prev_grid: Vec::new(),
                frames: 0,
                changes: 0,
            }
        }

        /// Captures one frame of the whole desktop and folds it into the
        /// counters: one capture, one 16x16 grid, one comparison against the
        /// previous grid. No OCR — see the module doc for the measured reason.
        /// The first frame seeds the grid and never counts as a change.
        fn ein_frame(&mut self) -> Result<(), String> {
            let cap = screen::capture_desktop().map_err(|e| e.to_string())?;
            self.frames += 1;
            let grid = cap.grid16().unwrap_or_default();
            let visual = self.frames > 1
                && !self.prev_grid.is_empty()
                && !grid.is_empty()
                && rustdive::stream::visual_changed(&self.prev_grid, &grid);
            self.prev_grid = grid;
            if visual {
                self.changes += 1;
            }
            Ok(())
        }
    }

    /// One round of the session: read the switch, honour the brake and the
    /// permission, capture one frame when allowed, and build the state to
    /// publish. The state file is written by the caller, not here, so a test
    /// can run a round against temporary paths.
    fn eine_runde(frame: &mut FrameZustand, pfad_schalter: &Path, hz: f64) -> Zustand {
        let an = super::schalter_lesen_at(pfad_schalter);
        let mut z = super::Zustand {
            an,
            aktiv: false,
            grund: String::new(),
            frames: frame.frames,
            changes: frame.changes,
            hz,
            at: super::jetzt(),
            pid: std::process::id(),
        };
        if !an {
            z.grund = "off".into();
        } else if rustdive::serve::brake_is_set() {
            // Read here, in the loop that captures, and again in the menu
            // bar's own view: the indicator goes dark within one tick even
            // while a frame is still in flight.
            z.grund = "brake".into();
        } else if !screen::screen_recording() {
            // The permission is checked in this process, not asked of the
            // service: the indicator must reflect what *this* process can
            // actually capture.
            z.grund = "permission".into();
        } else {
            // A panic in the capture backend must not kill the thread
            // silently: the state file would go stale and the indicator
            // would say "not running" without saying why. Caught here, it
            // says why, and the next period tries again.
            let versuch =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frame.ein_frame()));
            match versuch {
                Ok(Ok(())) => {
                    z.aktiv = true;
                    z.frames = frame.frames;
                    z.changes = frame.changes;
                }
                Ok(Err(e)) => z.grund = super::grund_kurz(&format!("error: {e}")),
                Err(_) => z.grund = "error: capture panicked".into(),
            }
        }
        z.at = super::jetzt();
        z
    }

    /// The session loop. It runs until the process ends — the menu bar quits
    /// only when the whole session quits — and publishes its state every
    /// period, whether it captured or not, so a reader can tell "off" from
    /// "gone".
    pub fn laeuft() {
        let hz = super::konfigurierte_hz();
        let pause = Duration::from_secs_f64(1.0 / hz);
        let pfad_schalter = super::schalter_pfad();
        let pfad_zustand = super::zustand_pfad();
        let mut frame = FrameZustand::neu();
        loop {
            let t0 = Instant::now();
            let z = eine_runde(&mut frame, &pfad_schalter, hz);
            // Best effort: a state file that cannot be written must not stop
            // the session. The indicator then honestly shows "not running".
            let _ = super::zustand_schreiben_at(&pfad_zustand, &z);
            // Sleep only what is left of the period: a capture slower than the
            // period must not be followed by another pause.
            let spent = t0.elapsed();
            if spent < pause {
                std::thread::sleep(pause - spent);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        //! One real round against temporary paths. Read-only and prompt-free:
        //! the capture backend preflights the permission and refuses instead
        //! of asking, and nothing is written outside the temp directory.
        //!
        //! The test tolerates both capture outcomes on purpose: on a machine
        //! without the Screen Recording grant the round honestly publishes
        //! "permission", and the invariant being tested is that the published
        //! state always matches what actually happened.

        use super::super::{Gelesen, STANDARD_HZ, jetzt, zustand_lesen_at, zustand_schreiben_at};
        use super::{FrameZustand, eine_runde};
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        fn temp_pfad(name: &str) -> PathBuf {
            static ZAHL: AtomicU64 = AtomicU64::new(0);
            let n = ZAHL.fetch_add(1, Ordering::Relaxed);
            std::env::temp_dir().join(format!(
                "rustdive-runde-test-{}-{}-{name}",
                std::process::id(),
                n
            ))
        }

        #[test]
        fn one_round_publishes_an_honest_state() {
            let schalter = temp_pfad("runde.on");
            let zustand = temp_pfad("runde.json");
            let _ = std::fs::remove_file(&schalter);
            let _ = std::fs::remove_file(&zustand);
            std::fs::write(&schalter, b"on\n").unwrap();

            let mut frame = FrameZustand::neu();
            let z = eine_runde(&mut frame, &schalter, STANDARD_HZ);
            assert!(z.an, "the switch file says on");
            // The invariant either way: active means no reason and a counted
            // frame; inactive means a reason and no new frame.
            if z.aktiv {
                assert!(z.grund.is_empty(), "active with a reason: {:?}", z.grund);
                assert_eq!(z.frames, 1, "a captured frame is counted");
            } else {
                assert!(!z.grund.is_empty(), "inactive without a reason");
                assert_eq!(z.frames, 0, "no capture, no new frame");
            }

            // The file protocol round-trips what the round built.
            zustand_schreiben_at(&zustand, &z).unwrap();
            let gelesen: Gelesen =
                zustand_lesen_at(&zustand, jetzt()).expect("freshly written state reads back");
            assert_eq!(gelesen.aktiv, z.aktiv);
            assert_eq!(gelesen.frames, z.frames);

            // The switch off means off, without touching the capture counters.
            std::fs::write(&schalter, b"off\n").unwrap();
            let vorher = frame.frames;
            let z = eine_runde(&mut frame, &schalter, STANDARD_HZ);
            assert!(!z.aktiv);
            assert_eq!(z.grund, "off");
            assert_eq!(z.frames, vorher, "a switched-off round captures nothing");

            let _ = std::fs::remove_file(&schalter);
            let _ = std::fs::remove_file(&zustand);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A unique temp path per test, so tests can run in parallel.
    fn pfad(name: &str) -> PathBuf {
        static ZAHL: AtomicU64 = AtomicU64::new(0);
        let n = ZAHL.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "rustdive-recording-test-{}-{}-{name}",
            std::process::id(),
            n
        ))
    }

    #[test]
    fn the_switch_defaults_to_on_and_fails_closed() {
        let p = pfad("schalter");
        let _ = std::fs::remove_file(&p);
        // Missing file: the product default, on at app start.
        assert!(schalter_lesen_at(&p));
        std::fs::write(&p, b"on\n").unwrap();
        assert!(schalter_lesen_at(&p));
        std::fs::write(&p, b"off\n").unwrap();
        assert!(!schalter_lesen_at(&p));
        // Case and whitespace are tolerated.
        std::fs::write(&p, b"  ON \n").unwrap();
        assert!(schalter_lesen_at(&p));
        // Garbage fails closed: a capture that nobody can explain is off.
        std::fs::write(&p, b"vielleicht\n").unwrap();
        assert!(!schalter_lesen_at(&p));
        std::fs::write(&p, b"").unwrap();
        assert!(!schalter_lesen_at(&p));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn toggling_flips_and_persists() {
        let p = pfad("toggle");
        let _ = std::fs::remove_file(&p);
        assert_eq!(umschalten_at(&p).unwrap(), false, "default on -> off");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "off\n");
        assert_eq!(umschalten_at(&p).unwrap(), true, "off -> on");
        assert!(schalter_lesen_at(&p));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn the_switch_file_is_owner_only_and_refuses_symlinks() {
        let p = pfad("rechte");
        let _ = std::fs::remove_file(&p);
        umschalten_at(&p).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "the switch is an owner decision");
        }
        // A symlink at the path is refused, not written through.
        let ziel = pfad("ziel");
        let _ = std::fs::remove_file(&ziel);
        std::fs::write(&ziel, b"on\n").unwrap();
        let link = pfad("link");
        let _ = std::fs::remove_file(&link);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&ziel, &link).unwrap();
        assert!(umschalten_at(&link).is_err(), "symlink must be refused");
        assert_eq!(
            std::fs::read_to_string(&ziel).unwrap(),
            "on\n",
            "the link target was not touched"
        );
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(&ziel);
        let _ = std::fs::remove_file(&link);
    }

    fn beispiel_zustand() -> Zustand {
        Zustand {
            an: true,
            aktiv: true,
            grund: String::new(),
            frames: 42,
            changes: 7,
            hz: STANDARD_HZ,
            at: 1_000,
            pid: 1234,
        }
    }

    #[test]
    fn state_round_trips_and_goes_stale() {
        let p = pfad("zustand");
        let _ = std::fs::remove_file(&p);
        zustand_schreiben_at(&p, &beispiel_zustand()).unwrap();
        // Fresh: half a window old at the default rate (window is 10 s).
        let g = zustand_lesen_at(&p, 1_005).expect("fresh state");
        assert!(g.aktiv);
        assert_eq!(g.frames, 42);
        assert_eq!(g.changes, 7);
        assert_eq!(g.hz, STANDARD_HZ);
        // Stale: the thread that wrote it is gone.
        assert!(zustand_lesen_at(&p, 1_005 + frisch_ab(STANDARD_HZ) as u64 + 1).is_none());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn state_parsing_is_defensive() {
        let p = pfad("defensiv");
        let _ = std::fs::remove_file(&p);
        // Missing file and garbage both mean: nothing to read.
        assert!(zustand_lesen_at(&p, 1_000).is_none());
        std::fs::write(&p, b"kein json").unwrap();
        assert!(zustand_lesen_at(&p, 1_000).is_none());
        // Every field optional, every value bounded.
        std::fs::write(&p, b"{\"at\": 1000}").unwrap();
        let g = zustand_lesen_at(&p, 1_001).expect("minimal state");
        assert!(!g.aktiv);
        assert_eq!(g.frames, 0);
        assert_eq!(g.hz, STANDARD_HZ);
        // An out-of-range rate is clamped, and the freshness window follows it.
        std::fs::write(&p, b"{\"at\": 1000, \"hz\": 99.0, \"aktiv\": true}").unwrap();
        let g = zustand_lesen_at(&p, 1_001).expect("clamped rate");
        assert_eq!(g.hz, HZ_MAX);
        // A reason is capped and flattened to one line.
        let lang = format!("{}\nzeile zwei", "x".repeat(500));
        std::fs::write(
            &p,
            serde_json::json!({"at": 1000, "grund": lang}).to_string(),
        )
        .unwrap();
        let g = zustand_lesen_at(&p, 1_001).expect("capped reason");
        assert_eq!(g.grund.chars().count(), GRUND_CAP);
        assert!(!g.grund.contains('\n'));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn the_freshness_window_is_bounded() {
        assert_eq!(frisch_ab(STANDARD_HZ), 10.0);
        assert_eq!(frisch_ab(HZ_MIN), 16.0);
        // The fastest rate still gets the floor of the window.
        assert_eq!(frisch_ab(HZ_MAX), 8.0);
        // Nonsense rates fall back instead of dividing by zero.
        assert_eq!(frisch_ab(f64::NAN), frisch_ab(STANDARD_HZ));
        assert_eq!(frisch_ab(0.0), 16.0, "clamped into the window");
    }

    #[test]
    fn the_configured_rate_is_bounded() {
        assert_eq!(hz_aus(None), STANDARD_HZ);
        assert_eq!(hz_aus(Some("1".into())), 1.0);
        assert_eq!(hz_aus(Some(" 0.5 ".into())), 0.5);
        assert_eq!(hz_aus(Some("99".into())), HZ_MAX);
        assert_eq!(hz_aus(Some("0.01".into())), HZ_MIN);
        assert_eq!(hz_aus(Some("abc".into())), STANDARD_HZ);
        assert_eq!(hz_aus(Some("NaN".into())), STANDARD_HZ);
    }

    fn gelesen(aktiv: bool, grund: &str) -> Option<Gelesen> {
        Some(Gelesen {
            aktiv,
            grund: grund.to_string(),
            frames: 42,
            changes: 7,
            hz: STANDARD_HZ,
        })
    }

    #[test]
    fn the_view_follows_switch_brake_and_state_in_that_order() {
        // The switch gates everything.
        let v = blick(false, false, gelesen(true, ""));
        assert!(!v.aktiv);
        assert_eq!(v.grund, "off");
        // The brake overrides an enabled session, even a fresh active state.
        let v = blick(true, true, gelesen(true, ""));
        assert!(!v.aktiv);
        assert_eq!(v.grund, "brake");
        // Only then does the published state speak.
        let v = blick(true, false, gelesen(true, ""));
        assert!(v.aktiv);
        assert_eq!(v.frames, 42);
        let v = blick(true, false, gelesen(false, "permission"));
        assert!(!v.aktiv);
        assert_eq!(v.grund, "permission");
        // No fresh state means not running — never a guessed active.
        let v = blick(true, false, None);
        assert!(!v.aktiv);
        assert_eq!(v.grund, "not running");
    }
}
