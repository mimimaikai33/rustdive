//! `RustDive` — the program inside the app bundle.
//!
//! A double-click starts the session without showing a blank window: ensure the
//! background service, the menu bar item and the floating composer/orb are
//! running, then exit. The service is the bundle's TCC identity; the menu bar
//! and composer are sibling programs inside the same signed bundle, and the
//! workspace opens from the menu bar item when the person asks for it.

use std::path::Path;
use std::process::{Command, Stdio};

/// The start log, beside the journal. `open -a` only re-runs this program on
/// a cold launch — while any process of the bundle lives, LaunchServices just
/// activates the app and nothing here runs at all. A log line per launch and
/// per spawn makes the difference visible after the fact: no new line means
/// "only activated", a line with skips means "launched but something was
/// missing". Without it, a half-dead session is indistinguishable from a
/// broken install.
fn log_line(text: &str) {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let dir = std::path::PathBuf::from(home).join("Library/Application Support/rustdive");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("app-start.log"))
    {
        let _ = writeln!(file, "{stamp} {text}");
    }
}

fn spawn_next_to(dir: &Path, program: &str, args: &[&str]) {
    let path = dir.join(program);
    if !path.is_file() {
        log_line(&format!("skip {program} {args:?}: not found in {}", dir.display()));
        return;
    }
    // Each spawn is safe to repeat: the service exits when one is already
    // listening, the menu bar and the window keep single-instance locks.
    match Command::new(&path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => log_line(&format!("spawn {program} {args:?}")),
        Err(e) => log_line(&format!("spawn {program} {args:?} failed: {e}")),
    }
}

fn main() -> std::process::ExitCode {
    let Ok(exe) = std::env::current_exe() else {
        return std::process::ExitCode::from(1);
    };
    let Some(dir) = exe.parent() else {
        return std::process::ExitCode::from(1);
    };

    log_line("app start");
    // The CLI service exits at once when one is already listening, so always
    // asking for it is safe and also covers a service that died earlier.
    spawn_next_to(dir, "rustdive-cli", &["serve"]);
    spawn_next_to(dir, "rustdive-bar", &[]);
    spawn_next_to(dir, "rustdive-ui", &["--hud"]);
    std::process::ExitCode::SUCCESS
}
