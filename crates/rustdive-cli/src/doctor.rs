//! `rustdive doctor` — der einzige Befehl, den ein neuer Nutzer zuerst sieht.
//!
//! Er beantwortet drei Fragen, in dieser Reihenfolge: Darf ich? Kann ich?
//! Bin ich stabil signiert? Die Reihenfolge ist Absicht — ein fehlender
//! TCC-Grant ist der einzige Blocker, den Programmieren nicht loest.

use std::path::PathBuf;

use rustdive_core::Platform;

use crate::probe;
use crate::serve;
use serde_json::Value;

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
            State::Missing => "!!",
            State::Warn => "??",
            State::Info => "--",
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
            "  {:<3} {:<width$}  {}",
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

/// Gibt zurueck, ob alles Kritische in Ordnung ist.
pub fn run(fix: bool) -> bool {
    println!(
        "rustdive {} · lokal · kein Account · kein Netz\n",
        env!("CARGO_PKG_VERSION")
    );

    // ---------------------------------------------------------- Umgebung
    let mut env = Vec::new();

    let os = probe::macos_version().unwrap_or_else(|| "unbekannt".into());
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
            // Der 2x-Fall: hier steht 3024x1964 gegen 1512x982. Wer das
            // verwechselt, klickt um Faktor zwei daneben.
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
        None => env.push(line(State::Warn, "Display", "nicht lesbar")),
    }

    if let Some(free) = probe::disk_free_gb("/") {
        let state = if free < 15.0 { State::Warn } else { State::Ok };
        env.push(line(state, "Disk", format!("{free:.0} GB frei")));
    }

    section("Umgebung", &env);

    // ---------------------------------------------------------- Berechtigungen
    let tcc = rustdive_mac::tcc_status();
    let mut perms = Vec::new();

    perms.push(line(
        if tcc.screen_recording {
            State::Ok
        } else {
            State::Missing
        },
        "Bildschirmaufnahme",
        if tcc.screen_recording {
            "erteilt"
        } else {
            "fehlt · nur zur Verifikation, dass ein Klick gelandet ist"
        },
    ));

    perms.push(line(
        if tcc.accessibility {
            State::Ok
        } else {
            State::Missing
        },
        "Bedienungshilfen",
        if tcc.accessibility {
            "erteilt"
        } else {
            "fehlt · Voraussetzung fuer Accessibility-Tree und Injektion"
        },
    ));

    // Wessen Freigabe steht hier eigentlich?
    //
    // Das ist die Ursache der haeufigsten Verwechslung beim Debuggen von TCC,
    // und sie hat hier schon Stunden gekostet: die Freigabe haengt an der
    // Signatur des *aufrufenden* Programms. Ein aus dem Terminal gestartetes
    // rustdive meldet den Stand des Terminals. Der Dienst im Bundle hat einen
    // anderen. Und der Aufruf der Bundle-Kommandozeile hat wieder einen
    // anderen, naemlich den des Terminals, aus dem er gestartet wurde.
    //
    // Deshalb steht ab hier dabei, wer gemeint ist — sonst liest man "fehlt",
    // erteilt die Freigabe an der falschen Stelle und liest weiter "fehlt".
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
            "keins · diese Freigaben gelten fuer das aufrufende Programm, nicht fuer RustDive",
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
            "Dienst",
            &match (ax, bundle) {
                (true, Some(_)) => "laeuft im Bundle, Bedienungshilfen erteilt".to_string(),
                (false, Some(b)) => format!(
                    "laeuft in {b}, Bedienungshilfen fehlen · `rustdive trust --ask` fragt das System"
                ),
                (true, None) => "laeuft ohne Bundle, Freigabe vom Startprogramm geerbt".to_string(),
                (false, None) => {
                    "laeuft ohne Bundle, Freigabe fehlt · `scripts/package.sh` gibt ihm eine eigene"
                        .to_string()
                }
            },
        ));
    }

    section("Berechtigungen", &perms);

    if fix && !tcc.complete() {
        let mut opened = Vec::new();
        if !tcc.screen_recording {
            probe::open_privacy_pane("Privacy_ScreenCapture");
            opened.push("Bildschirmaufnahme");
        }
        if !tcc.accessibility {
            probe::open_privacy_pane("Privacy_Accessibility");
            opened.push("Bedienungshilfen");
        }
        println!("  Systemeinstellungen geoeffnet: {}\n", opened.join(", "));
    }

    // ---------------------------------------------------------- Inferenz
    let mut infer = Vec::new();
    match probe::ollama() {
        Ok(o) => {
            if let Some(v) = &o.version {
                infer.push(line(State::Ok, "Ollama", format!("{v} auf :11434")));
            }
            if o.models.is_empty() {
                infer.push(line(State::Warn, "Modelle", "keine · rustdive pull tiny"));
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
                format!("nicht erreichbar ({e}) · Pfad 0 und 1 laufen ohne Modell"),
            ));
        }
    }
    section("Lokale Inferenz", &infer);

    // ---------------------------------------------------------- Signatur
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rustdive"));
    let sig = probe::signature(&exe);
    let mut sign = Vec::new();

    match &sig.authority {
        Some(a) => sign.push(line(State::Ok, "Identitaet", a.clone())),
        None if sig.adhoc => sign.push(line(
            State::Warn,
            "Identitaet",
            "ad-hoc · TCC-Grant bricht bei jedem Rebuild",
        )),
        None => sign.push(line(State::Warn, "Identitaet", "nicht signiert")),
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
            "zertifikatsgebunden · TCC ueberlebt Rebuilds",
        )),
        (Some(_), false) => sign.push(line(
            State::Warn,
            "Designated Requirement",
            "cdhash-gebunden · nach jedem Build neu erteilen",
        )),
        (None, _) => sign.push(line(State::Warn, "Designated Requirement", "nicht lesbar")),
    }

    section("Signatur", &sign);

    // ---------------------------------------------------------- Ergebnis
    let critical_ok = tcc.complete();
    if critical_ok {
        println!("Alles bereit. Naechster Schritt: rustdive run \"...\"");
    } else {
        println!(
            "Blocker: {}. Beheben mit `rustdive doctor --fix`.",
            tcc.missing().join(" und ")
        );
    }

    critical_ok
}
