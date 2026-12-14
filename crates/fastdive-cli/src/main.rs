mod doctor;
mod dump;
mod watch;
mod probe;

use std::process::ExitCode;

const USAGE: &str = "\
fastdive - Computer-Use, lokal. Kein Account, kein Netz, kein Key.

AUFRUF
    fastdive doctor [--fix]     Umgebung, Berechtigungen, Inferenz, Signatur
    fastdive dump [--limit N] [--pid P]   Accessibility-Tree als JSONL
    fastdive watch [--pid P] [--for S]    Dauerlauf ueber eine Verbindung, mit Perzentilen
    fastdive --version
    fastdive --help

NOCH NICHT GEBAUT
    run, watch, replay, models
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
