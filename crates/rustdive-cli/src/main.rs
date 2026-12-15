
use std::process::ExitCode;

use rustdive::{doctor, dump, latency, models, plan, press, replay, run, serve, task, watch};

const USAGE: &str = "rustdive - Computer-Use, lokal. Kein Account, kein Netz, kein Key.

AUFRUF
    rustdive doctor [--fix]      Umgebung, Berechtigungen, Inferenz, Signatur
    rustdive dump [--pid P]      Accessibility-Tree als JSONL
    rustdive watch [--pid P]     Dauerlauf ueber eine Verbindung, mit Perzentilen
    rustdive serve               Dienst: haelt Verbindungen und Cache warm
    rustdive status              Laeuft der Dienst, und was weiss er
    rustdive trust [--ask]       Was der Dienst darf; --ask fragt das System
    rustdive latency --pid P ID  Wie spaet das System eine Aenderung meldet
    rustdive speech --file DATEI Sprache zu Text, lokal, ueber den Dienst
    rustdive ask --pid P ZIEL    Wie plan, aber ueber den Dienst
    rustdive replay              Journal pruefen: Kette, Kopf, letzte Eintraege
    rustdive models              Welche Modelle da sind, und wie schnell
    rustdive plan --pid P ZIEL   Kandidaten ranken; --semantic nimmt Pfad 2
    rustdive press --pid P ID    Aktion vorschauen; mit --confirm ausfuehren
    rustdive run --pid P ZIEL    Sehen, ranken, pruefen, handeln, verifizieren
    rustdive task --pid P Z1 Z2  Mehrere Akte, jeder mit eigener Nachbedingung
    rustdive --version | --help

NOCH NICHT GEBAUT
    menubar, policy-Compiler
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    match args.first().map(String::as_str) {
        Some("doctor") => {
            let fix = args.iter().any(|a| a == "--fix");
            if doctor::run(fix) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("dump") => {
            let limit = flag_value(&args, "--limit").and_then(|v| v.parse::<usize>().ok());
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let a11y = args.iter().any(|a| a == "--a11y");
            let repeat = flag_value(&args, "--repeat").and_then(|v| v.parse().ok()).unwrap_or(1);
            if dump::run(limit, pid, a11y, repeat) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("watch") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let seconds = flag_value(&args, "--for")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(5.0);
            if watch::run(pid, seconds) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("press") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let confirm = args.iter().any(|a| a == "--confirm");
            // Die ID ist das erste freie Argument — aber nicht der Wert von
            // --pid. Ohne diese Unterscheidung klickt der Befehl auf Knoten 673.
            let id = positional(&args, &["--pid"]).find(|a| a.parse::<u64>().is_ok());
            match (pid, id) {
                (Some(p), Some(i)) => {
                    if press::run(p, i, confirm) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Aufruf: rustdive press --pid N <node-id> [--confirm]");
                    ExitCode::from(64)
                }
            }
        }
        Some("plan") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let top = flag_value(&args, "--top")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(5);
            let semantic = args.iter().any(|a| a == "--semantic");
            let goal = positional(&args, &["--pid", "--top"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if plan::run(p, goal.trim(), top, semantic) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Aufruf: rustdive plan --pid N \"was soll passieren\" [--top 5] [--semantic]"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("run") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let settle = flag_value(&args, "--settle")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(180);
            let confirm = args.iter().any(|a| a == "--confirm");
            let goal = positional(&args, &["--pid", "--settle"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if run::run(p, goal.trim(), confirm, settle) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Aufruf: rustdive run --pid N ZIEL [--confirm] [--settle 180]");
                    ExitCode::from(64)
                }
            }
        }
        Some("task") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let confirm = args.iter().any(|a| a == "--confirm");
            // Jedes freie Argument ist ein Schritt. Anders als bei `run` wird
            // hier nichts zusammengeklebt: "Speichern unter" waere sonst ein
            // Ziel, das aus zwei Schritten besteht.
            let goals: Vec<String> = positional(&args, &["--pid"]).cloned().collect();
            match pid {
                Some(p) if !goals.is_empty() => {
                    if task::run(p, &goals, confirm) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Aufruf: rustdive task --pid N ZIEL [ZIEL ...] [--confirm]");
                    ExitCode::from(64)
                }
            }
        }
        Some("serve") => {
            if serve::serve() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("status") => {
            if serve::status_cmd() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("latency") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let runs = flag_value(&args, "--runs")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(8);
            // Die Knoten stehen als Wert hinter --nodes und nicht als freie
            // Argumente. Der Positions-Parser ueberspringt die Werte von Flags,
            // und bei mehreren Knoten hinter einem Flag-Wert hat er sie
            // verschluckt — ein Fehler, der wie ein Aufruffehler aussieht.
            let ids: Vec<String> = flag_value(&args, "--nodes")
                .map(|v| {
                    v.split(',')
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            match (pid, ids.is_empty()) {
                (Some(p), false) => {
                    if latency::run(p, &ids, runs) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Aufruf: rustdive latency --pid N --nodes id1,id2,... [--runs 8]"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("speech") => {
            let file = flag_value(&args, "--file")
                .or_else(|| positional(&args, &["--locale"]).next().cloned());
            let locale = flag_value(&args, "--locale").unwrap_or_else(|| "de-DE".to_string());
            match file {
                Some(f) => {
                    if serve::speech_cmd(&f, &locale) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                None => {
                    eprintln!("Aufruf: rustdive speech --file DATEI [--locale de-DE]");
                    ExitCode::from(64)
                }
            }
        }
        Some("trust") => {
            let ask = args.iter().any(|a| a == "--ask");
            if serve::trust_cmd(ask) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("ask") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let top = flag_value(&args, "--top")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(3);
            let semantic = args.iter().any(|a| a == "--semantic");
            let goal = positional(&args, &["--pid", "--top"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if serve::ask(p, goal.trim(), semantic, top) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Aufruf: rustdive ask --pid N ZIEL [--semantic] [--top 3]");
                    ExitCode::from(64)
                }
            }
        }
        Some("replay") => {
            let path = flag_value(&args, "--journal");
            let expect = flag_value(&args, "--assert-hash");
            let show = flag_value(&args, "--last")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(12);
            if replay::run(path, expect, show) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("models") => {
            let cold = args.iter().any(|a| a == "--cold");
            if models::run(cold) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("--version") | Some("-V") => {
            println!("rustdive {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unbekannter Befehl: {other}\n");
            print!("{USAGE}");
            ExitCode::from(64)
        }
        None => {
            print!("{USAGE}");
            ExitCode::from(64)
        }
    }
}

/// Freie Argumente, ohne Flags und ohne deren Werte.
fn positional<'a>(
    args: &'a [String],
    flags_with_value: &'a [&'a str],
) -> impl Iterator<Item = &'a String> {
    let mut skip_next = false;
    args.iter().skip(1).filter_map(move |a| {
        if skip_next {
            skip_next = false;
            return None;
        }
        if a.starts_with("--") {
            skip_next = flags_with_value.contains(&a.as_str());
            return None;
        }
        Some(a)
    })
}

/// Wert eines Flags in beiden Schreibweisen: `--limit 5` und `--limit=5`.
fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
        if let Some(rest) = a.strip_prefix(&format!("{name}=")) {
            return Some(rest.to_string());
        }
    }
    None
}
