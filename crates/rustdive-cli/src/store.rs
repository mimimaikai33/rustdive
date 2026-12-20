use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long a mutation waits for a busy store lock before failing.
const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_RETRY: Duration = Duration::from_millis(5);

/// The stable sidecar lock file for a store: `workflows.json` becomes
/// `workflows.json.lock`.
pub(crate) fn lock_path(store: &Path) -> PathBuf {
    let mut name = store.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

/// Std-only mutual exclusion across threads and processes for one JSON store.
/// The sidecar is never deleted: the OS releases `try_lock` when its holder
/// exits, so a leftover file after a crash is inert and cannot wedge the store.
/// Pure readers stay lock-free because replacement is by atomic rename.
pub(crate) struct StoreLock {
    _file: File,
}

impl StoreLock {
    /// Takes the store's lock, waiting at most [`LOCK_WAIT`].
    pub(crate) fn acquire(store: &Path) -> Result<Self, String> {
        Self::acquire_within(store, LOCK_WAIT)
    }

    /// Like [`StoreLock::acquire`], with a caller-chosen wait bound.
    pub(crate) fn acquire_within(store: &Path, wait: Duration) -> Result<Self, String> {
        let path = lock_path(store);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "{}: store is busy (lock held elsewhere)",
                            path.display()
                        ));
                    }
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::Error(e)) => {
                    return Err(format!("{}: {e}", path.display()));
                }
            }
        }
        file.set_len(0)
            .and_then(|()| write!(file, "{}", std::process::id()))
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { _file: file })
    }
}

/// Unique temporary name beside the store, for the atomic replace. The
/// counter makes names unique per call, not just per process, so two threads
/// never share a temporary file.
fn temp_path_for(store: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let file = store
        .file_name()
        .map(|f| f.to_string_lossy())
        .unwrap_or_default();
    store.with_file_name(format!(".{file}.tmp.{}.{n}", std::process::id()))
}

/// Opens a replacement temporary file without exposing sensitive contents
/// through default umask permissions. An existing destination keeps its mode;
/// a new destination starts at 0600. The caller retains its own temporary
/// naming, rename and directory-sync policy.
pub(crate) fn open_replacement(tmp: &Path, destination: &Path) -> Result<File, String> {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::symlink_metadata(destination) {
            Ok(meta) if meta.file_type().is_symlink() => 0o600,
            Ok(meta) => meta.permissions().mode() & 0o777,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0o600,
            Err(e) => return Err(format!("{}: {e}", destination.display())),
        }
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    let file = options
        .open(tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // OpenOptions::mode is filtered through umask. Set the intended mode
        // explicitly before the caller writes any payload bytes.
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    Ok(file)
}

/// Writes `contents` to `path` atomically and durably where practical: a
/// unique temporary file in the same directory is written and synced, then
/// renamed over the store (an atomic replace on POSIX and Windows), then the
/// directory is synced best-effort so the rename itself survives a crash;
/// platforms that cannot sync a directory handle simply skip that step. A
/// failed write removes the temporary file and leaves the previous store
/// untouched.
pub(crate) fn write_atomically(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = temp_path_for(path);
    let result: Result<(), String> = (|| {
        let mut file = open_replacement(&tmp, path)?;
        file.write_all(contents.as_bytes())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.sync_all()
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else if let Some(dir) = path.parent()
        && let Ok(dir_file) = std::fs::File::open(dir)
    {
        let _ = dir_file.sync_all();
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp(name: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "rustdive-store-mode-{}-{name}-{sequence}",
            std::process::id()
        ))
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).expect("mode").permissions().mode() & 0o777
    }

    #[test]
    fn replacement_is_private_before_writing_and_preserves_the_destination_mode() {
        let destination = temp("destination");
        let tmp = temp("tmp");
        let _ = std::fs::remove_file(&destination);
        let _ = std::fs::remove_file(&tmp);

        let file = open_replacement(&tmp, &destination).expect("private new file");
        assert_eq!(mode(&tmp), 0o600, "new temporary file is exposed");
        drop(file);
        std::fs::remove_file(&tmp).unwrap();

        std::fs::write(&destination, "old").unwrap();
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o640)).unwrap();
        let file = open_replacement(&tmp, &destination).expect("existing mode");
        assert_eq!(mode(&tmp), 0o640, "temporary mode changed before writing");
        drop(file);

        write_atomically(&destination, "new").unwrap();
        assert_eq!(mode(&destination), 0o640, "rename discarded the mode");
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_atomically(&destination, "newer").unwrap();
        assert_eq!(mode(&destination), 0o600, "restrictive mode was widened");

        let _ = std::fs::remove_file(&destination);
        let _ = std::fs::remove_file(&tmp);
    }
}
