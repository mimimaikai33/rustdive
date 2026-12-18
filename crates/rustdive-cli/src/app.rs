//! `RustDive` — the program inside the app bundle.
//!
//! A double-click starts the session without showing a blank window: ensure the
//! background service, the menu bar item and the floating composer/orb are
//! running, then exit. The service is the bundle's TCC identity; the menu bar
//! and composer are sibling programs inside the same signed bundle, and the
//! workspace opens from the menu bar item when the person asks for it.

use std::path::Path;
use std::process::{Command, Stdio};

fn spawn_next_to(dir: &Path, program: &str, args: &[&str]) {
    let path = dir.join(program);
    if !path.is_file() {
        return;
    }
    let _ = Command::new(&path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn main() -> std::process::ExitCode {
    let Ok(exe) = std::env::current_exe() else {
        return std::process::ExitCode::from(1);
    };
    let Some(dir) = exe.parent() else {
        return std::process::ExitCode::from(1);
    };

    // The CLI service exits at once when one is already listening, so always
    // asking for it is safe and also covers a service that died earlier.
    spawn_next_to(dir, "rustdive-cli", &["serve"]);
    spawn_next_to(dir, "rustdive-bar", &[]);
    spawn_next_to(dir, "rustdive-ui", &["--hud"]);
    std::process::ExitCode::SUCCESS
}
