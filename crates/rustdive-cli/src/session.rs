//! Session-level shutdown for the separately launched bundle processes.
//!
//! The launcher deliberately starts the service, menu bar and composer as
//! siblings. Quitting only one of them leaves the others (and possibly a
//! recognizer) alive. This module limits signals to the current bundle and its
//! own voice-worker resource; it never uses a broad name-based `pkill`.

use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
#[cfg(target_os = "macos")]
use std::time::Duration;

/// The directory containing the running executable.
pub fn bundle_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("own path: {e}"))?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "own path has no parent".to_string())
}

const SESSION_EXECUTABLES: &[&str] = &[
    "RustDive",
    "rustdive-app",
    "rustdive-cli",
    "rustdive",
    "rustdive-ui",
    "rustdive-bar",
    "rustdive-menubar",
    "rustdive-speech",
    "rustdive-speaking",
];

#[cfg(target_os = "macos")]
fn executable_path(pid: i32) -> Option<PathBuf> {
    use std::ffi::CStr;

    unsafe extern "C" {
        fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
    }
    let mut buffer = vec![0_u8; 4096];
    // SAFETY: the buffer is writable for its full declared length and remains
    // alive across the call. proc_pidpath writes at most `size` bytes.
    let length = unsafe { proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        return None;
    }
    Some(PathBuf::from(
        CStr::from_bytes_until_nul(&buffer).ok()?.to_str().ok()?,
    ))
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn direct_session_executable(executable: &Path, bundle: &Path) -> bool {
    SESSION_EXECUTABLES.iter().any(|name| {
        let candidate = bundle.join(name);
        if executable == candidate {
            return true;
        }
        executable.file_name() == candidate.file_name() && same_path(executable, &candidate)
    })
}

fn python_executable(executable: &Path) -> bool {
    executable
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().starts_with("python"))
}

fn worker_script_matches(args: &str, executable: &Path, scripts: &[PathBuf]) -> bool {
    if !python_executable(executable) {
        return false;
    }
    scripts.iter().any(|script| {
        let Some(script) = script.to_str() else {
            return false;
        };
        if script.is_empty() {
            return false;
        }
        args.match_indices(script).any(|(start, _)| {
            let after = &args[start + script.len()..];
            if !after.is_empty() && !after.chars().next().is_some_and(char::is_whitespace) {
                return false;
            }
            let prefix = &args[..start];
            if !prefix.chars().last().is_some_and(char::is_whitespace) {
                return false;
            }
            let invoked = prefix.trim_end_matches(char::is_whitespace);
            !invoked.is_empty() && same_path(Path::new(invoked), executable)
        })
    })
}

fn is_session_process_with_executable(
    pid: i32,
    args: &str,
    bundle: &Path,
    own_pid: i32,
    executable: Option<&Path>,
    scripts: &[PathBuf],
) -> bool {
    if pid <= 1 || pid == own_pid {
        return false;
    }
    let Some(executable) = executable else {
        return false;
    };
    if direct_session_executable(executable, bundle) {
        return true;
    }
    worker_script_matches(args, executable, scripts)
}

/// Parses `ps -ax -o pid=,args=` output and returns only verified session PIDs.
/// A possible own process whose executable identity cannot be read is an error,
/// not a process to ignore or a reason to report a successful quit.
fn session_pids_from_ps_with<F>(
    output: &str,
    bundle: &Path,
    own_pid: i32,
    mut executable: F,
) -> Result<Vec<i32>, String>
where
    F: FnMut(i32) -> Option<PathBuf>,
{
    let mut scripts = crate::voice::worker_script_candidates(bundle);
    let canonical: Vec<PathBuf> = scripts
        .iter()
        .filter_map(|path| path.canonicalize().ok())
        .collect();
    scripts.extend(canonical);
    scripts.sort();
    scripts.dedup();
    let prefix = format!("{}/", bundle.display());
    let mut pids = Vec::new();
    for line in output.lines() {
        let line = line.trim_start();
        let Some((pid, args)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid.parse::<i32>() else {
            continue;
        };
        if pid <= 1 || pid == own_pid {
            continue;
        }
        let args = args.trim_start();
        let executable = executable(pid);
        let potentially_own = args.starts_with(&prefix)
            || scripts
                .iter()
                .filter_map(|path| path.to_str())
                .any(|script| args.contains(script));
        if executable.is_none() && potentially_own {
            return Err(format!(
                "could not verify executable identity for pid {pid}"
            ));
        }
        if is_session_process_with_executable(
            pid,
            args,
            bundle,
            own_pid,
            executable.as_deref(),
            &scripts,
        ) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

#[cfg(target_os = "macos")]
fn session_pids(bundle: &Path, own_pid: i32) -> Result<Vec<i32>, String> {
    let out = Command::new("/bin/ps")
        .args(["-ax", "-o", "pid=,args="])
        .output()
        .map_err(|e| format!("ps failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("ps exited with {}", out.status));
    }
    session_pids_from_ps_with(
        &String::from_utf8_lossy(&out.stdout),
        bundle,
        own_pid,
        executable_path,
    )
}

#[cfg(target_os = "macos")]
fn signal(pid: i32, sig: i32) -> Result<(), String> {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: kill has no pointer arguments and only addresses the explicitly
    // selected process. ESRCH means the desired end state already holds.
    let result = unsafe { kill(pid, sig) };
    if result == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(3) {
        Ok(())
    } else {
        Err(format!("signal {sig} for pid {pid}: {error}"))
    }
}

#[cfg(target_os = "macos")]
fn signal_if_current(pid: i32, sig: i32, bundle: &Path, own_pid: i32) -> Result<bool, String> {
    if !session_pids(bundle, own_pid)?.contains(&pid) {
        return Ok(false);
    }
    signal(pid, sig)?;
    Ok(true)
}

/// Stops every other process in the current bundle session.
///
/// The caller excludes itself and returns from its own event loop afterwards.
/// Every signal revalidates the PID against a fresh process snapshot; the grace
/// period and final snapshot also catch workers spawned during shutdown.
#[cfg(target_os = "macos")]
pub fn quit_bundle(bundle: &Path, own_pid: i32) -> Result<usize, String> {
    let initial = session_pids(bundle, own_pid)?;
    let mut errors = Vec::new();
    let mut signalled = Vec::new();
    for pid in &initial {
        match signal_if_current(*pid, 15, bundle, own_pid) {
            Ok(true) => signalled.push(*pid),
            Ok(false) => {}
            Err(e) => errors.push(e),
        }
    }

    std::thread::sleep(Duration::from_millis(400));
    let remaining = session_pids(bundle, own_pid)?;
    for pid in &remaining {
        match signal_if_current(*pid, 9, bundle, own_pid) {
            Ok(true) => signalled.push(*pid),
            Ok(false) => {}
            Err(e) => errors.push(e),
        }
    }
    std::thread::sleep(Duration::from_millis(100));
    let left = session_pids(bundle, own_pid)?;
    if !left.is_empty() {
        errors.push(format!("processes still running: {left:?}"));
    }
    signalled.sort_unstable();
    signalled.dedup();
    if errors.is_empty() {
        Ok(signalled.len())
    } else {
        Err(errors.join("; "))
    }
}

/// Stops the session belonging to the calling executable.
#[cfg(target_os = "macos")]
pub fn quit_current_bundle() -> Result<usize, String> {
    quit_bundle(&bundle_dir()?, std::process::id() as i32)
}

#[cfg(not(target_os = "macos"))]
pub fn quit_current_bundle() -> Result<usize, String> {
    Err("session shutdown is unsupported on this platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(
        output: &str,
        bundle: &Path,
        own_pid: i32,
        identities: &[(i32, &str)],
    ) -> Result<Vec<i32>, String> {
        session_pids_from_ps_with(output, bundle, own_pid, |pid| {
            identities
                .iter()
                .find(|(candidate, _)| *candidate == pid)
                .map(|(_, path)| PathBuf::from(path))
        })
    }

    #[test]
    fn selection_requires_exact_executable_and_worker_argument_identity() {
        let bundle = Path::new("/Users/test/Applications/RustDive.app/Contents/MacOS");
        let output = concat!(
            "  101 /Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-cli serve\n",
            "  102 /Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-ui --hud\n",
            "  103 /usr/bin/python3 /Users/test/Applications/RustDive.app/Contents/MacOS/../Resources/voice_worker.py --engine kokoro\n",
            "  104 /bin/zsh -c echo /Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-cli\n",
            "  105 /Applications/Other.app/Contents/MacOS/Other\n",
            "  106 /Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-bar\n",
            "  107 /bin/zsh -c echo /Users/test/Applications/RustDive.app/Contents/MacOS/../Resources/voice_worker.py\n",
            "  108 /usr/bin/python3 -c open('/Users/test/Applications/RustDive.app/Contents/MacOS/../Resources/voice_worker.py')\n",
            "  109 /usr/bin/python3 /Users/test/Applications/RustDive.app/Contents/MacOS/../Resources/voice_worker.py.evil\n",
            "  110 /Users/test/Applications/RustDive.app/Contents/MacOS/unrelated-tool\n",
            "  111 /usr/bin/python3 /tmp/other_voice_worker.py\n",
            "  112 /Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-cli.evil\n",
            "  113 /Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-cli serve\n",
        );
        let identities = [
            (
                101,
                "/Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-cli",
            ),
            (
                102,
                "/Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-ui",
            ),
            (103, "/usr/bin/python3"),
            (104, "/bin/zsh"),
            (105, "/Applications/Other.app/Contents/MacOS/Other"),
            (
                106,
                "/Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-bar",
            ),
            (107, "/bin/zsh"),
            (108, "/usr/bin/python3"),
            (109, "/usr/bin/python3"),
            (
                110,
                "/Users/test/Applications/RustDive.app/Contents/MacOS/unrelated-tool",
            ),
            (111, "/usr/bin/python3"),
            (
                112,
                "/Users/test/Applications/RustDive.app/Contents/MacOS/rustdive-cli.evil",
            ),
            (113, "/bin/zsh"),
        ];
        assert_eq!(
            select(output, bundle, 106, &identities).expect("identities are available"),
            vec![101, 102, 103],
            "the caller, shells, suffixes and mere path mentions must not be signalled"
        );
    }

    #[test]
    fn worker_identity_supports_spaces_in_real_paths() {
        let bundle = Path::new("/Users/test/My Apps/RustDive.app/Contents/MacOS");
        let python = "/opt/Python 3/bin/python";
        let script = bundle.join("../Resources/voice_worker.py");
        let output = format!("  42 {python} {} --engine kokoro\n", script.display());
        assert_eq!(
            select(&output, bundle, 99, &[(42, python)]).expect("identity is available"),
            vec![42]
        );
    }

    #[test]
    fn build_directory_scope_is_explicit_and_narrow() {
        let bundle = Path::new("/tmp/rustdive-build");
        let output = concat!(
            "  51 /tmp/rustdive-build/rustdive serve\n",
            "  52 /tmp/rustdive-build/unrelated-tool\n",
            "  53 /usr/bin/python3 /tmp/rustdive-build/voice_worker.py --engine kokoro\n",
        );
        let identities = [
            (51, "/tmp/rustdive-build/rustdive"),
            (52, "/tmp/rustdive-build/unrelated-tool"),
            (53, "/usr/bin/python3"),
        ];
        assert_eq!(
            select(output, bundle, 99, &identities).expect("identities are available"),
            vec![51, 53]
        );
    }

    #[test]
    fn relative_and_foreign_checkout_scripts_are_out_of_scope() {
        let bundle = Path::new("/Users/test/fastdive/target/debug");
        let output = concat!(
            "  71 /usr/bin/python3 scripts/voice_worker.py --engine kokoro\n",
            "  72 /usr/bin/python3 /Users/sanji/Documents/fastdive/scripts/voice_worker.py --engine kokoro\n",
            "  73 /usr/bin/python3 /Users/test/fastdive/target/debug/../../scripts/voice_worker.py --engine kokoro\n",
        );
        let identities = [
            (71, "/usr/bin/python3"),
            (72, "/usr/bin/python3"),
            (73, "/usr/bin/python3"),
        ];
        assert_eq!(
            select(output, bundle, 99, &identities).expect("identities are available"),
            vec![73],
            "only the source path derived from this runtime bundle is in scope"
        );
    }

    #[cfg(unix)]
    #[test]
    fn worker_identity_reconciles_an_invoked_symlink_with_the_kernel_path() {
        let root =
            std::env::temp_dir().join(format!("rustdive-session-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bundle = root.join("bin");
        std::fs::create_dir_all(&bundle).expect("test bundle");
        let actual = root.join("Python");
        std::fs::write(&actual, b"").expect("test interpreter");
        let invoked = root.join("venv python");
        std::os::unix::fs::symlink(&actual, &invoked).expect("test symlink");
        let script = bundle.join("voice_worker.py");
        let output = format!(
            "  42 {} {} --engine kokoro\n",
            invoked.display(),
            script.display()
        );
        let result = select(
            &output,
            &bundle,
            99,
            &[(42, actual.to_str().expect("utf-8 test path"))],
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(result.expect("identity is available"), vec![42]);
    }

    #[test]
    fn unverified_own_process_identity_fails_closed() {
        let bundle = Path::new("/tmp/rustdive-build");
        let output = concat!(
            "  61 /tmp/rustdive-build/rustdive serve\n",
            "  62 /Applications/Other.app/Contents/MacOS/Other\n",
        );
        let error = session_pids_from_ps_with(output, bundle, 99, |_| None)
            .expect_err("an unverified own process must not be ignored");
        assert!(error.contains("61"), "{error}");
        let unrelated = "  62 /Applications/Other.app/Contents/MacOS/Other\n";
        assert_eq!(
            session_pids_from_ps_with(unrelated, bundle, 99, |_| None)
                .expect("unrelated processes need no identity"),
            Vec::<i32>::new()
        );
    }

    #[test]
    fn duplicate_ps_rows_are_returned_once() {
        let bundle = Path::new("/tmp/RustDive.app/Contents/MacOS");
        let row = "  42 /tmp/RustDive.app/Contents/MacOS/rustdive-cli serve\n";
        let output = format!("{row}{row}");
        assert_eq!(
            session_pids_from_ps_with(&output, bundle, 99, |_| {
                Some(bundle.join("rustdive-cli"))
            })
            .expect("identity is available"),
            vec![42]
        );
    }
}
