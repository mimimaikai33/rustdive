//! `rustdive doctor` — the only command a new user sees first.
//!
//! It answers three questions, in this order: may I? can I?
//! am I signed stably? The order is deliberate — a missing
//! TCC grant is the only blocker that no programming solves.

use std::path::PathBuf;

use rustdive_core::Platform;

use crate::probe;
use crate::serve;
use serde_json::Value;

/// The names have to be the ones `TccStatus::missing()` prints.
///
/// Otherwise the table says "Screen recording" and the blocker line beneath it
/// says "Screen Recording" — one permission, two names, one of them wrong.
const SCREEN_RECORDING: &str = "Screen Recording";

/// See `SCREEN_RECORDING`: same source, same spelling.
const ACCESSIBILITY: &str = "Accessibility";

/// One right this program can use, and what for.
///
/// The list is the one thing that may not drift from the program: a right the
/// code uses without standing here is a right nobody was told about, which is
/// the failure this table exists against.
pub struct Right {
    /// The name macOS uses, from `TccStatus::missing()` — one permission, one
    /// spelling.
    pub name: &'static str,
    /// What it is for, in the words a person who is deciding needs.
    pub what_for: &'static str,
    /// The state as macOS reports it: "granted", "missing", "not asked",
    /// "denied" or "unavailable". Named and not folded into a yes or no: "not
    /// asked" and "denied" send a person to different places.
    pub word: String,
    /// Is it needed for the program to work at all?
    pub required: bool,
}

/// Does this right have what it needs?
impl Right {
    pub fn granted(&self) -> bool {
        self.word == "granted"
    }
}

/// The four state words, as macOS reports them.
///
/// A struct of words rather than a `TccStatus`: `doctor` reads the status of
/// *this* process, `trust` reads the status of the service, and both have to be
/// printed by the same table. The words are the wire format of the `trust` reply,
/// so a third reader — a script — sees exactly what a person sees.
pub struct Rights {
    pub accessibility: String,
    pub screen_recording: String,
    pub microphone: String,
    pub speech: String,
}

impl Rights {
    /// This process's own rights.
    pub fn of_this_process() -> Rights {
        Rights::from(&rustdive_mac::tcc_status())
    }

    /// Every right this program can use — four of them — with what for.
    ///
    /// Ordered by what a person hits first: the tree, then the pixels, then the
    /// two voice rights that are optional.
    pub fn rows(&self) -> Vec<Right> {
        vec![
            Right {
                name: ACCESSIBILITY,
                what_for: "the accessibility tree, and every event: click, key, type, \
                           scroll, drag, and the mark",
                word: self.accessibility.clone(),
                required: true,
            },
            Right {
                name: SCREEN_RECORDING,
                what_for: "a window as pixels when the tree has no words (`see`, \
                           `run --pixels`), and the second look that proves a pixel \
                           click landed",
                word: self.screen_recording.clone(),
                required: true,
            },
            Right {
                name: "Microphone",
                what_for: "the sentence `listen` records. Nothing else records",
                word: self.microphone.clone(),
                required: false,
            },
            Right {
                name: "Speech Recognition",
                what_for: "turning that recording into words, on this machine",
                word: self.speech.clone(),
                required: false,
            },
        ]
    }
}

impl From<&rustdive_mac::TccStatus> for Rights {
    fn from(tcc: &rustdive_mac::TccStatus) -> Rights {
        let yes_no = |granted: bool| {
            if granted {
                "granted".to_string()
            } else {
                "missing".to_string()
            }
        };
        Rights {
            accessibility: yes_no(tcc.accessibility),
            screen_recording: yes_no(tcc.screen_recording),
            microphone: tcc.microphone.tag().to_string(),
            speech: tcc.speech.tag().to_string(),
        }
    }
}

/// What is deliberately *not* asked for, in one paragraph.
///
/// It says more than the four rows above do, and it is the part a security
/// reviewer needs: the absences are as much a design decision as the requests.
/// Written as lines so that `doctor` and `trust` print the same words.
pub const NO_OTHER_RIGHTS: &[&str] = &[
    "Nothing else is asked for. No Automation (AppleEvents): no app is driven by",
    "asking another app to do it — the events are posted by this process.",
    "No Full Disk Access: nothing read here is in a protected location. What it",
    "writes is the socket, the token, the journal, the config and the brake",
    "markers — all under the user's own home or temp directory.",
    "No Input Monitoring: input is *posted*, never observed. The one thing read",
    "about the person's input is the age of the newest HID event, which needs no",
    "grant and cannot carry a keystroke.",
    "`scroll` and `drag` need nothing beyond Accessibility — the same grant as a",
    "click, because they are posted the same way.",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Ok,
    Missing,
    Warn,
    Info,
}

impl State {
    fn tag(self) -> &'static str {
        match self {
            State::Ok => "ok",
            State::Missing => "missing",
            State::Warn => "warn",
            State::Info => "info",
        }
    }
}

struct Line {
    state: State,
    label: String,
    detail: String,
}

fn line(state: State, label: impl Into<String>, detail: impl Into<String>) -> Line {
    Line {
        state,
        label: label.into(),
        detail: detail.into(),
    }
}

fn section(title: &str, lines: &[Line]) {
    let width = lines
        .iter()
        .map(|l| l.label.chars().count())
        .max()
        .unwrap_or(0);
    println!("{title}");
    for l in lines {
        println!(
            "  {:<7} {:<width$}  {}",
            l.state.tag(),
            l.label,
            l.detail,
            width = width
        );
    }
    println!();
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
}

/// Returns whether everything critical is in order.
pub fn run(fix: bool, speed: bool) -> bool {
    println!(
        "rustdive {} · local · no account · no network\n",
        env!("CARGO_PKG_VERSION")
    );

    // ---------------------------------------------------------- Environment
    let mut env = Vec::new();

    let os = probe::macos_version().unwrap_or_else(|| "unknown".into());
    env.push(line(
        State::Ok,
        "System",
        format!(
            "macOS {os} · {} · {}",
            std::env::consts::ARCH,
            Platform::current().tag()
        ),
    ));

    if let Some(cpu) = probe::cpu_brand() {
        env.push(line(State::Ok, "Chip", cpu));
    }

    match rustdive_mac::display_info() {
        Some(d) => {
            // The 2x case: here 3024x1964 stands against 1512x982. Whoever
            // confuses that clicks off by a factor of two.
            env.push(line(
                State::Ok,
                "Display",
                format!(
                    "{:.0}x{:.0} pt / {}x{} px · {:.2}x",
                    d.logical_w(),
                    d.logical_h(),
                    d.physical_w,
                    d.physical_h,
                    d.scale.factor
                ),
            ));
        }
        None => env.push(line(State::Warn, "Display", "not readable")),
    }

    if let Some(free) = probe::disk_free_gb("/") {
        // 5 GB, not 15: the bundle is two megabytes and the smallest useful
        // model is 1.4 GB, so anything above five is not a problem a user
        // should be warned about. An arbitrary high threshold fires on healthy
        // machines and teaches people to ignore the warn state.
        let state = if free < 5.0 { State::Warn } else { State::Ok };
        env.push(line(state, "Disk", format!("{free:.0} GB free")));
    }

    section("Environment", &env);

    // ---------------------------------------------------------- Permissions
    let tcc = rustdive_mac::tcc_status();
    let mut perms = Vec::new();

    // Every right this program can use, what for, and its state — from the one
    // table `rustdive trust` prints as well. A right that is in the program and
    // not in this list is a right nobody was told about.
    for right in Rights::from(&tcc).rows() {
        let state = match (right.granted(), right.required) {
            (true, _) => State::Ok,
            (false, true) => State::Missing,
            // An optional right that was never asked for is not a defect. Saying
            // "missing" there would send a person to a settings pane where
            // nothing was ever refused.
            (false, false) => State::Info,
        };
        perms.push(line(
            state,
            right.name,
            format!("{} · {}", right.word, right.what_for),
        ));
    }

    // Whose grant is actually listed here?
    //
    // This is the cause of the most common confusion when debugging TCC,
    // and it has already cost hours here: the grant hangs on the
    // signature of the *calling* program. A rustdive started from the
    // terminal reports the state of the terminal. The service in the
    // bundle has a different one. And calling the bundle command line has
    // yet another one, namely that of the terminal it was started from.
    //
    // Therefore from here on it says who is meant — otherwise one reads
    // "missing", grants it in the wrong place and reads "missing" again.
    let caller = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(serve::bundle_root);
    let daemon = serve::trust(false);

    match &caller {
        Some(root) => perms.push(line(State::Ok, "Bundle", format!("{}", root.display()))),
        None => perms.push(line(
            State::Info,
            "Bundle",
            "none · these grants apply to the calling program, not to RustDive",
        )),
    }

    if let Some(v) = &daemon {
        let ax = v
            .get("accessibility")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let bundle = v.get("bundle").and_then(Value::as_str);
        perms.push(line(
            if ax { State::Ok } else { State::Missing },
            "Service",
            &match (ax, bundle) {
                (true, Some(_)) => "runs in the bundle, accessibility granted".to_string(),
                (false, Some(b)) => format!(
                    "runs in {b}, accessibility missing · `rustdive trust --ask` asks the system"
                ),
                (true, None) => {
                    "runs without a bundle, grant inherited from the launcher".to_string()
                }
                (false, None) => {
                    "runs without a bundle, grant missing · `scripts/package.sh` gives it its own"
                        .to_string()
                }
            },
        ));
    }

    section("Permissions", &perms);

    // The absences, said plainly and once: a report that lists four requests and
    // stops leaves the reader to guess whether anything was left out.
    for sentence in NO_OTHER_RIGHTS {
        println!("  {sentence}");
    }
    println!();

    if fix && !tcc.complete() {
        let mut opened = Vec::new();
        if !tcc.screen_recording {
            probe::open_privacy_pane("Privacy_ScreenCapture");
            opened.push("Screen Recording");
        }
        if !tcc.accessibility {
            probe::open_privacy_pane("Privacy_Accessibility");
            opened.push("Accessibility");
        }
        println!("  System settings opened: {}\n", opened.join(", "));
    }

    // ---------------------------------------------------------- Inference
    let mut infer = Vec::new();
    match probe::ollama() {
        Ok(o) => {
            if let Some(v) = &o.version {
                infer.push(line(State::Ok, "Ollama", format!("{v} on :11434")));
            }
            if o.models.is_empty() {
                infer.push(line(State::Warn, "Models", "none · rustdive pull tiny"));
            } else {
                for m in &o.models {
                    infer.push(line(State::Ok, m.name.clone(), gb(m.size_bytes)));
                }
            }
        }
        Err(e) => {
            infer.push(line(
                State::Warn,
                "Ollama",
                format!("not reachable ({e}) · paths 0 and 1 run without a model"),
            ));
        }
    }
    section("Local inference", &infer);

    // ---------------------------------------------------------- Model speed
    // One planner-shaped request, asked twice with the identical prompt: the
    // first shows what a cold prefix cache costs, the second what a warm one
    // costs. On Ollama the server names prefill and cached tokens, so the
    // intermittent "long thinking" becomes a number instead of a hang.
    // Cloud endpoints are measured only on explicit request (`--speed`):
    // the two requests cost money there, and a local model load is a
    // side effect a plain `doctor` should not cause against a remote bill.
    let mut rows = Vec::new();
    let (planner_model, _, _) = crate::config::resolve_planner();
    match planner_model {
        None => rows.push(line(State::Info, "Planner", "no model configured")),
        Some(m) if m.url.starts_with("https://") && !speed => rows.push(line(
            State::Info,
            "Model speed",
            format!(
                "{} · cloud endpoint · `rustdive doctor --speed` measures it (sends two small requests)",
                m.model
            ),
        )),
        Some(m) => match crate::llm::doctor(&m) {
            Ok(report) => {
                let describe = |wall: f64, timing: Option<crate::llm::RequestTiming>| match timing {
                    Some(t) => format!(
                        "{wall:.0} ms wall · prefill {:.0} ms ({}/{} prompt tokens cached) · decode {:.0} ms ({} tokens)",
                        t.prefill_ms, t.cached_tokens, t.prompt_tokens, t.decode_ms, t.decode_tokens
                    ),
                    None => format!("{wall:.0} ms wall · server reports no timings"),
                };
                let first_slow = report.first_wall_ms > 3000.0;
                rows.push(line(
                    if first_slow { State::Warn } else { State::Ok },
                    "First",
                    describe(report.first_wall_ms, report.first),
                ));
                rows.push(line(
                    State::Ok,
                    "Second",
                    describe(report.second_wall_ms, report.second),
                ));
                match (report.first, report.second) {
                    (Some(f), Some(s)) => {
                        let uncached = f.prompt_tokens.saturating_sub(f.cached_tokens);
                        if uncached > 0 && f.prefill_ms > 500.0 {
                            rows.push(line(
                                State::Info,
                                "Verdict",
                                format!(
                                    "cold prefix cache cost {:.1} s ({} uncached prompt tokens); a warm request reuses {}/{}",
                                    f.prefill_ms / 1000.0,
                                    uncached,
                                    s.cached_tokens,
                                    s.prompt_tokens
                                ),
                            ));
                        } else {
                            rows.push(line(
                                State::Ok,
                                "Verdict",
                                format!(
                                    "prefix cache warm · {}/{} prompt tokens reused",
                                    s.cached_tokens, s.prompt_tokens
                                ),
                            ));
                        }
                    }
                    _ => rows.push(line(
                        State::Info,
                        "Verdict",
                        "wall times only · this server does not report cache timings",
                    )),
                }
            }
            Err(e) => rows.push(line(State::Warn, "Model speed", format!("not measured · {e}"))),
        },
    }
    section("Model speed", &rows);

    // ---------------------------------------------------------- Signature
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rustdive"));
    let sig = probe::signature(&exe);
    let mut sign = Vec::new();

    match &sig.authority {
        Some(a) => sign.push(line(State::Ok, "Identity", a.clone())),
        None if sig.adhoc => sign.push(line(
            State::Warn,
            "Identity",
            "ad-hoc · TCC grant breaks on every rebuild",
        )),
        None => sign.push(line(State::Warn, "Identity", "not signed")),
    }

    let requirement_is_stable = sig
        .requirement
        .as_ref()
        .map(|r| !r.contains("cdhash"))
        .unwrap_or(false);

    match (&sig.requirement, requirement_is_stable) {
        (Some(_), true) => sign.push(line(
            State::Ok,
            "Designated Requirement",
            "certificate-bound · TCC survives rebuilds",
        )),
        (Some(_), false) => sign.push(line(
            State::Warn,
            "Designated Requirement",
            "cdhash-bound · grant again after every build",
        )),
        (None, _) => sign.push(line(State::Warn, "Designated Requirement", "not readable")),
    }

    section("Signature", &sign);

    // ---------------------------------------------------------- Result
    let critical_ok = tcc.complete();
    if critical_ok {
        println!("Everything ready. Next step: rustdive run \"...\"");
    } else {
        println!(
            "Blocker: {}. Fix with `rustdive doctor --fix`.",
            tcc.missing().join(" and ")
        );
    }

    critical_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two copies of a permission name drift apart in silence. This test is
    /// the only thing that keeps the table and the blocker line on one word.
    #[test]
    fn permission_labels_match_what_the_crate_reports() {
        let missing = rustdive_mac::TccStatus::default().missing();
        assert!(missing.contains(&SCREEN_RECORDING), "{missing:?}");
        assert!(missing.contains(&ACCESSIBILITY), "{missing:?}");
    }

    /// The report is the whole list, and it is short on purpose.
    ///
    /// Four rights — two that make the program work, two that only voice needs —
    /// and then the sentence about what is *not* asked for. A right added to the
    /// program without being added here would be a right nobody was told about,
    /// which is the failure this table exists against.
    #[test]
    fn the_rights_report_is_the_whole_list_and_names_the_absences() {
        let rows = Rights::from(&rustdive_mac::TccStatus::default()).rows();
        let names: Vec<&str> = rows.iter().map(|r| r.name).collect();
        assert_eq!(
            names,
            vec![
                ACCESSIBILITY,
                SCREEN_RECORDING,
                "Microphone",
                "Speech Recognition"
            ],
            "the four rights, and no fifth"
        );

        // The two required rows are exactly the two names macOS reports as
        // missing when nothing is granted: one spelling, one source.
        let missing = rustdive_mac::TccStatus::default().missing();
        let required: Vec<&str> = rows.iter().filter(|r| r.required).map(|r| r.name).collect();
        assert_eq!(required.len(), 2);
        for name in &required {
            assert!(
                missing.contains(name),
                "{name} is not a name the system reports"
            );
        }

        // Every row says what it is for, and the optional ones say so.
        for right in &rows {
            assert!(!right.what_for.is_empty(), "{}", right.name);
            assert!(!right.word.is_empty(), "{}", right.name);
        }
        assert!(rows.iter().filter(|r| !r.required).count() == 2);

        // Nothing granted, nothing called granted.
        assert!(rows.iter().all(|r| !r.granted()));

        // The absences, which are as much a decision as the requests: the three
        // grants a reviewer looks for on a tool that drives a desktop.
        let paragraph = NO_OTHER_RIGHTS.join(" ");
        for absent in ["Automation", "Full Disk Access", "Input Monitoring"] {
            assert!(paragraph.contains(absent), "{absent} is not named");
        }
        // And the two new posts are named in it, with what they need: nothing
        // beyond Accessibility.
        assert!(
            paragraph.contains("`scroll` and `drag` need nothing beyond Accessibility"),
            "{paragraph}"
        );
    }
}
