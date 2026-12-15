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
pub fn run(fix: bool) -> bool {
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

    perms.push(line(
        if tcc.screen_recording {
            State::Ok
        } else {
            State::Missing
        },
        SCREEN_RECORDING,
        if tcc.screen_recording {
            "granted"
        } else {
            "missing · only to verify that a click landed"
        },
    ));

    perms.push(line(
        if tcc.accessibility {
            State::Ok
        } else {
            State::Missing
        },
        ACCESSIBILITY,
        if tcc.accessibility {
            "granted"
        } else {
            "missing · prerequisite for the accessibility tree and injection"
        },
    ));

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
}
