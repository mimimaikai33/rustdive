//! Process identity: which instance is meant, not just which number.
//!
//! A pid alone does not identify a process. macOS reuses numbers, and a grip on
//! the old number then lands in a foreign program — with Accessibility rights
//! that were meant for another one. That is the same mistake as a held AX
//! handle that points at a different element, one level up: there it was the
//! element, here it is the process.
//!
//! The start time closes the gap. It is unique per process instance and is
//! never reused.
//!
//! The numbers below are not chosen but asked of the compiler:
//! `sizeof(struct proc_bsdinfo) == 136`, `offsetof(pbi_start_tvsec) == 120`,
//! `offsetof(pbi_start_tvusec) == 128`. The call returns exactly 136.
//! If Apple changes the layout it shows up at once: then the return is no
//! longer 136, and this function answers `None` instead of guessing.

use std::ffi::c_void;

/// `PROC_PIDTBSDINFO` from libproc.h: the BSD information of a process.
const PROC_PIDTBSDINFO: i32 = 3;

/// `sizeof(struct proc_bsdinfo)`.
const BSDINFO_SIZE: usize = 136;

/// `offsetof(struct proc_bsdinfo, pbi_start_tvsec)`.
const OFF_START_SEC: usize = 120;

/// `offsetof(struct proc_bsdinfo, pbi_start_tvusec)`.
const OFF_START_USEC: usize = 128;

unsafe extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
}

/// Start time of a process as (seconds, microseconds).
///
/// `None` means: the process does not exist, or it does not answer the way this
/// system expects. Either is a reason to drop a handle — not to keep using it.
pub fn start_time(pid: i32) -> Option<(u64, u64)> {
    if pid <= 0 {
        return None;
    }
    let mut buf = [0u8; BSDINFO_SIZE];
    // SAFETY: `buf` is exactly as large as the call expects and lives past the
    // call. `proc_pidinfo` writes at most `size` bytes.
    let n = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDTBSDINFO,
            0,
            buf.as_mut_ptr().cast::<c_void>(),
            BSDINFO_SIZE as i32,
        )
    };
    if n != BSDINFO_SIZE as i32 {
        return None;
    }
    let sec = u64::from_le_bytes(buf[OFF_START_SEC..OFF_START_SEC + 8].try_into().ok()?);
    let usec = u64::from_le_bytes(buf[OFF_START_USEC..OFF_START_USEC + 8].try_into().ok()?);
    Some((sec, usec))
}

/// Is the same instance still running under this number?
///
/// The only call the callers need: they remember the start time when attaching
/// and ask here whether it still holds.
pub fn is_same_instance(pid: i32, start: (u64, u64)) -> bool {
    start_time(pid) == Some(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_has_a_start_time() {
        let pid = std::process::id() as i32;
        let t = start_time(pid);
        assert!(t.is_some(), "our own start time must be readable");
        let (sec, usec) = t.unwrap();
        assert!(sec > 1_000_000_000, "seconds since 1970, not uptime: {sec}");
        assert!(
            usec < 1_000_000,
            "microseconds stay below one second: {usec}"
        );
    }

    #[test]
    fn the_start_time_is_stable() {
        // Two queries in a row must give the same answer, otherwise the value
        // is no good as an identity.
        let pid = std::process::id() as i32;
        let a = start_time(pid);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = start_time(pid);
        assert_eq!(a, b);
    }

    #[test]
    fn a_foreign_instance_is_not_the_same() {
        let pid = std::process::id() as i32;
        let real = start_time(pid).expect("own start time");
        assert!(is_same_instance(pid, real));
        // One second off is another instance — exactly the case a reused pid
        // produces.
        let wrong = (real.0 + 1, real.1);
        assert!(!is_same_instance(pid, wrong));
    }

    #[test]
    fn a_dead_process_has_no_start_time() {
        // A number that does not exist. macOS then returns 0 bytes.
        assert!(start_time(999_999).is_none());
    }

    #[test]
    fn invalid_numbers_are_not_queried() {
        assert!(start_time(0).is_none());
        assert!(start_time(-1).is_none());
        assert!(!is_same_instance(0, (0, 0)));
    }
}
