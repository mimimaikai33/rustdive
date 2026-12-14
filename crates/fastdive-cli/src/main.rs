mod doctor;
mod dump;
mod plan;
mod run;
mod press;
mod watch;
mod probe;

use std::process::ExitCode;

const USAGE: &str = "\\nfastdive - Computer-Use, lokal. Kein Account, kein Netz, kein Key.\n\nAUFRUF\n    fastdive doctor [--fix]     Umgebung, Berechtigungen, Inferenz, Signatur\n    fastdive dump [--limit N] [--pid P]   Accessibility-Tree als JSONL\n    fastdive watch [--pid P] [--for S]    Dauerlauf ueber eine Verbindung, mit Perzentilen\n    fastdive press --pid P <node-id>      Aktion vorschauen; mit --confirm ausfuehren\n    fastdive plan --pid P ZIEL            Kandidaten ranken (Pfad 1, ohne Modell)\n    fastdive run --pid P ZIEL [--confirm]  Ein Ziel: sehen, ranken, pruefen, handeln, verifizieren\n    fastdive --version\n    fastdive --help\n\nNOCH NICHT GEBAUT\n    run, watch, replay, models\n";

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
                    eprintln!("Aufruf: fastdive press --pid N <node-id> [--confirm]");
                    ExitCode::from(64)
                }
            }
        }
        Some("plan") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let top = flag_value(&args, "--top")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(5);
            let goal = positional(&args, &["--pid", "--top"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if plan::run(p, goal.trim(), top) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Aufruf: fastdive plan --pid N \"was soll passieren\" [--top 5]");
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
                    eprintln!("Aufruf: fastdive run --pid N ZIEL [--confirm] [--settle 180]");
                    ExitCode::from(64)
                }
            }
        }
        Some("--version") | Some("-V") => {
            println!("fastdive {}", env!("CARGO_PKG_VERSION"));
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
