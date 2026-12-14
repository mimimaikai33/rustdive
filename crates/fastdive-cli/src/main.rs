mod doctor;
mod probe;

use std::process::ExitCode;

const USAGE: &str = "\
fastdive - Computer-Use, lokal. Kein Account, kein Netz, kein Key.

AUFRUF
    fastdive doctor [--fix]   Umgebung, Berechtigungen, Inferenz, Signatur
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
