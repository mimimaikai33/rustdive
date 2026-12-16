//! Journal: what the agent did, in a chain that can be checked.
//!
//! The purpose is not logging in the usual sense. A log writes down what
//! happened; a chain proves that nobody changed it afterwards. That is the
//! difference between "according to the log I pressed X" and "here is a
//! sequence of entries whose last hash follows from all the previous ones".
//!
//! Why that counts for a computer-use tool: it acts on somebody else's desktop
//! with the user's rights. Whoever asks afterwards "why is this folder in the
//! trash" should get an answer that can be checked — and not a text file that
//! any editor can rewrite without it being noticed.
//!
//! Structure:
//!
//! ```text
//! entry (n):  seq | kind | payload | prev | hash
//! hash (n)  =  BLAKE3("entry.v1" || seq || kind || payload || prev)
//! prev (n)  =  hash (n-1),  prev(0) = [0; 32]
//! ```
//!
//! A change to entry k breaks the hash of k and with it all the following ones.
//! Removing k breaks the chain at k+1, because its `prev` no longer fits.
//! Reordering breaks it too, because `seq` travels with the entry.
//!
//! Deliberately not here: keys and signatures. A signature proves who wrote
//! something; it needs a key that somebody has to keep safe. The chain proves
//! that nothing was changed after writing. That is the cheaper claim, and the
//! one that is sufficient for this purpose — but one should not confuse it with
//! the other.
//!
//! # One writer, and the file is the authority
//!
//! A chain that two processes number independently is not a chain with a gap —
//! it is two chains in one file, and every reader must refuse it. Measured on this
//! machine before the discipline below existed: `~/Library/Application
//! Support/rustdive/journal.jsonl` ended at entry 164 carrying sequence number
//! 116, because the service appended from a head it had loaded at startup while
//! each command numbered its own. `replay` then refused a file that was the only
//! proof of what had happened on that desktop.
//!
//! So an append is one operation with four parts, and all four happen while one
//! exclusive lock is held on the journal file:
//!
//! ```text
//! open    create the file if it is not there
//! lock    try_lock, again and again for at most LOCK_WAIT, then fail
//! read    the whole file, parse it, verify the chain
//! write   continue from its last seq and head hash, append one line
//! ```
//!
//! and every caller goes through [`append_to`] — the service, `task`, `do`. There
//! is no variant that keeps a head in memory and writes from it: an in-memory
//! `Journal` is a cache of what the file said, never a source of sequence numbers.
//! A writer whose copy is stale adopts the file, because the read under the lock
//! replaces it.
//!
//! Why the lock lives on the journal itself and not on a lock file beside it: one
//! object to hold, nothing to leak, and every writer that follows the discipline
//! reaches for the same inode. A rotation — the service setting a broken chain
//! aside, see below — is therefore checked for explicitly: after locking, the
//! writer compares the handle's identity with the path, and starts over when they
//! differ, so that an append can never land in the file that was just set aside
//! as evidence.
//!
//! Why a lock that cannot be taken is a failed append and not an unlocked one: an
//! unlocked append is exactly the fork this section exists to prevent, and the
//! caller can say "nothing was recorded" while a fork cannot be said at all. A
//! writer holds the lock for a read and one write — microseconds to a few
//! milliseconds — so a second of waiting is a hundred times the expected hold, and
//! past it something is wrong rather than slow.
//!
//! Why one refusal is not a verdict either: measured on this machine, a
//! `try_lock` of a freshly opened handle returned `EWOULDBLOCK` while a shared
//! lock on the same handle succeeded and the next attempt two milliseconds later
//! got the exclusive one, with no other process holding the file in `lsof`. Asking
//! again for a bounded while is therefore what makes an append reliable; failing on
//! the first refusal would fail actions that had nothing wrong with them.
//!
//! What it costs: every append reads the file (O(entries)) instead of writing one
//! line. Measured against a release build: 192 µs into an empty file, 562 µs at
//! 300 entries (58 KB), 1.4 ms at 1000 (194 KB), 3.9 ms at 3000 (586 KB), 8.3 ms
//! at 5000 (978 KB). Two or three appends belong to one press, whose own work
//! costs about 37 ms, so at the sizes this desktop reaches the read is inside the
//! noise of the step around it; at a hundred thousand entries it would not be, and
//! the answer then is a new journal, not a faster fork.
//!
//! # A broken file is never repaired in place
//!
//! There is no function here that re-numbers or re-links existing entries, and
//! that is the point: re-hashing a forked file would produce a chain that *claims*
//! to be the old one, which is the forgery the chain exists to detect. The only
//! repair is to set the file aside — it stays readable, with its break in it — and
//! to start a new chain. The resident process does that at startup, because it
//! cannot stop acting and it says so on stderr; a command that is about to act
//! refuses instead ([`append_to`] returns the break), because a silent new chain
//! would hide that the old proof broke. `replay` stays the arbiter and keeps
//! failing on a forked file: the fix is the writer, not a reader that forgives.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// What kind of event an entry records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// A snapshot was read.
    Capture,
    /// A decision was made.
    Decide,
    /// An action was sent.
    Act,
    /// The postcondition was checked.
    Verify,
}

impl Kind {
    pub const fn tag(self) -> &'static str {
        match self {
            Kind::Capture => "capture",
            Kind::Decide => "decide",
            Kind::Act => "act",
            Kind::Verify => "verify",
        }
    }

    fn from_tag(s: &str) -> Option<Kind> {
        match s {
            "capture" => Some(Kind::Capture),
            "decide" => Some(Kind::Decide),
            "act" => Some(Kind::Act),
            "verify" => Some(Kind::Verify),
            _ => None,
        }
    }
}

/// One entry of the chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub kind: String,
    /// What happened. Free form, because a capture carries something different
    /// from an action — but always serialized deterministically, otherwise the
    /// hash would not be reproducible.
    pub payload: String,
    /// Hash of the previous entry, hexadecimal.
    pub prev: String,
    /// Hash of this entry, hexadecimal.
    pub hash: String,
}

impl Entry {
    pub fn kind_enum(&self) -> Option<Kind> {
        Kind::from_tag(&self.kind)
    }
}

/// The start of the chain: 32 zero bytes.
pub fn root() -> String {
    hex(&[0u8; 32])
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Computes the hash of an entry.
///
/// The `entry.v1` tag is on purpose: without it, a later rebuild of the form
/// could make an old entry appear valid by accident.
pub fn entry_hash(seq: u64, kind: &str, payload: &str, prev: &str) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"entry.v1\0");
    h.update(&seq.to_le_bytes());
    h.update(b"\0");
    h.update(kind.as_bytes());
    h.update(b"\0");
    h.update(payload.as_bytes());
    h.update(b"\0");
    h.update(prev.as_bytes());
    hex(h.finalize().as_bytes())
}

/// Why a chain no longer holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Broken {
    /// The sequence number does not match the position.
    Sequence {
        position: usize,
        expected: u64,
        found: u64,
    },
    /// The entry does not point at its predecessor.
    Link {
        position: usize,
        expected: String,
        found: String,
    },
    /// The hash of the entry does not match its content.
    Content { position: usize },
    /// An entry has an unknown kind.
    UnknownKind { position: usize, found: String },
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Broken::Sequence {
                position,
                expected,
                found,
            } => write!(
                f,
                "entry {position}: sequence number {found} instead of {expected} — one is missing or the order was changed"
            ),
            Broken::Link {
                position,
                expected,
                found,
            } => write!(
                f,
                "entry {position}: points at {found} instead of {expected} — an entry before it was removed or replaced"
            ),
            Broken::Content { position } => write!(
                f,
                "entry {position}: content does not match its hash — it was changed afterwards"
            ),
            Broken::UnknownKind { position, found } => {
                write!(f, "entry {position}: unknown kind {found:?}")
            }
        }
    }
}

/// A chain of entries.
#[derive(Debug, Clone, Default)]
pub struct Journal {
    entries: Vec<Entry>,
}

impl Journal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The hash of the last entry, or the root value.
    pub fn head(&self) -> String {
        self.entries
            .last()
            .map(|e| e.hash.clone())
            .unwrap_or_else(root)
    }

    /// Appends an entry and returns it.
    ///
    /// Refuses when the chain so far is already broken: appending an entry to a
    /// broken chain would cover the brokenness with a hash that looks valid.
    pub fn append(&mut self, kind: Kind, payload: impl Into<String>) -> Result<Entry, Broken> {
        self.verify()?;

        let seq = self.entries.len() as u64;
        let payload = payload.into();
        let prev = self.head();
        let hash = entry_hash(seq, kind.tag(), &payload, &prev);

        let entry = Entry {
            seq,
            kind: kind.tag().to_string(),
            payload,
            prev,
            hash,
        };
        self.entries.push(entry.clone());
        Ok(entry)
    }

    /// Checks the whole chain.
    pub fn verify(&self) -> Result<(), Broken> {
        let mut prev = root();

        for (position, e) in self.entries.iter().enumerate() {
            let expected = position as u64;

            if e.seq != expected {
                return Err(Broken::Sequence {
                    position,
                    expected,
                    found: e.seq,
                });
            }
            if e.prev != prev {
                return Err(Broken::Link {
                    position,
                    expected: prev,
                    found: e.prev.clone(),
                });
            }
            if Kind::from_tag(&e.kind).is_none() {
                return Err(Broken::UnknownKind {
                    position,
                    found: e.kind.clone(),
                });
            }
            if entry_hash(e.seq, &e.kind, &e.payload, &e.prev) != e.hash {
                return Err(Broken::Content { position });
            }

            prev = e.hash.clone();
        }

        Ok(())
    }

    /// Reads a chain from JSONL.
    ///
    /// A broken line is an error and is not skipped: whoever cannot read a line
    /// cannot claim that the chain is intact.
    pub fn from_jsonl(text: &str) -> Result<Journal, String> {
        let mut journal = Journal::new();

        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let entry: Entry =
                serde_json::from_str(line).map_err(|e| format!("line {}: {e}", i + 1))?;
            journal.entries.push(entry);
        }

        Ok(journal)
    }

    /// Parses JSONL and verifies the hash chain before returning it.
    ///
    /// Readers that make decisions on a journal must use this rather than
    /// [`Journal::from_jsonl`], which only parses. A parseable chain with a
    /// modified payload is still a broken chain.
    pub fn from_jsonl_verified(text: &str) -> Result<Journal, String> {
        let journal = Journal::from_jsonl(text)?;
        journal
            .verify()
            .map_err(|e| format!("journal chain broken: {e}"))?;
        Ok(journal)
    }

    /// Writes the chain as JSONL, one line per entry.
    pub fn to_jsonl(&self) -> String {
        let mut out = String::new();
        for e in &self.entries {
            out.push_str(&serde_json::to_string(e).unwrap_or_default());
            out.push('\n');
        }
        out
    }
}

// ------------------------------------------------------------- The one writer

/// How long an append waits for the writer lock before it gives up.
///
/// A writer holds the lock for a read of the file and one write, so this is a
/// hundred times the expected hold: long enough that a busy journal never turns a
/// real action into a failure, short enough that a stuck writer shows up as an
/// error instead of a command that hangs.
pub const LOCK_WAIT: Duration = Duration::from_secs(1);

/// How long one attempt waits before it asks for the lock again.
const LOCK_RETRY: Duration = Duration::from_millis(2);

/// How often a locked writer follows the path when the file was replaced under it.
///
/// A rotation happens once per broken chain, so three attempts cover a rotation
/// that lands while this writer is opening the file. More would only hide a
/// directory that is being rewritten in a loop.
const REPLACED_RETRIES: usize = 3;

/// The journal file, held under an exclusive lock — the one writer.
///
/// Everything that changes the file goes through here (see the module docs): the
/// lock excludes the other processes, the read under it makes the file's head the
/// only head there is, and the write adds exactly one line to it.
pub struct Locked {
    file: File,
    path: PathBuf,
}

impl Locked {
    /// Opens the file — creating it if it is not there — and locks it for writing.
    ///
    /// `wait` bounds the wait for the lock. `Duration::ZERO` means one attempt:
    /// that is what a test uses to prove the failure, and what a caller would use
    /// if it would rather not wait at all.
    ///
    /// `File::try_lock` is stable since 1.89 and the workspace manifest still says
    /// `rust-version = "1.85"`. That number is stale rather than aspirational: the
    /// code already needs 1.88 for the let chains in `serve`, `run` and `see`, and
    /// this module needs 1.89. The honest fix is one line in `Cargo.toml`
    /// (`rust-version = "1.89"`), owned by whoever merges; until then the lint is
    /// silenced here and nowhere else, instead of writing the lock by hand with
    /// libc — which this crate promises not to link.
    #[allow(clippy::incompatible_msrv)]
    pub fn open(path: &Path, wait: Duration) -> Result<Locked, String> {
        let deadline = Instant::now() + wait;
        for _ in 0..REPLACED_RETRIES {
            let mut opts = OpenOptions::new();
            opts.create(true).read(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                // O_NOFOLLOW: a symlink at the journal path must never redirect
                // the evidence chain. Linux and macOS use different numbers, and
                // the core crate deliberately does not link libc.
                #[cfg(target_os = "macos")]
                const O_NOFOLLOW: i32 = 0x100;
                #[cfg(all(unix, not(target_os = "macos")))]
                const O_NOFOLLOW: i32 = 0o400000;
                opts.mode(0o600).custom_flags(O_NOFOLLOW);
            }
            let file = opts
                .open(path)
                .map_err(|e| format!("journal {} not openable: {e}", path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
            }

            loop {
                match file.try_lock() {
                    Ok(()) => break,
                    Err(TryLockError::WouldBlock) => {
                        if Instant::now() >= deadline {
                            return Err(format!(
                                "journal {} is locked by another writer — nothing appended",
                                path.display()
                            ));
                        }
                        std::thread::sleep(LOCK_RETRY);
                    }
                    Err(TryLockError::Error(e)) => {
                        return Err(format!("journal {} not lockable: {e}", path.display()));
                    }
                }
            }

            // The lock is on the handle, not on the name. A rotation renames the
            // file it replaces, and an append that followed the handle would land
            // in the chain that was just set aside as evidence — so the name is
            // compared with the handle, and a writer that finds them apart starts
            // over on whatever now stands at the path.
            if same_file(&file, path) {
                return Ok(Locked {
                    file,
                    path: path.to_path_buf(),
                });
            }
            // Not the file that stands at the path any more: drop the handle (and
            // with it the lock on the old inode) and start over on what is there
            // now.
        }
        Err(format!(
            "journal {} keeps being replaced — nothing appended",
            path.display()
        ))
    }

    /// The chain as it stands in the file.
    pub fn read(&mut self) -> Result<Journal, String> {
        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|e| format!("journal {} not readable: {e}", self.path.display()))?;
        let mut text = String::new();
        self.file
            .read_to_string(&mut text)
            .map_err(|e| format!("journal {} not readable: {e}", self.path.display()))?;
        Journal::from_jsonl_verified(&text)
            .map_err(|e| format!("journal {} not readable: {e}", self.path.display()))
    }

    /// Continues the chain in the file by one entry, from what the file says.
    ///
    /// The sequence number and the predecessor hash come from the chain that was
    /// just read, never from a caller's copy — that is what makes a second writer
    /// continued instead of forked.
    pub fn append(&mut self, kind: Kind, payload: &str) -> Result<Journal, String> {
        // One entry is one line. A payload with a break in it would write two
        // lines, and the second one would be an entry nobody made — the file is
        // refused instead.
        if payload.contains('\n') || payload.contains('\r') {
            return Err("the payload contains a line break — one entry is one line".into());
        }

        let mut journal = self.read()?;
        let entry = journal
            .append(kind, payload.to_string())
            .map_err(|b| format!("chain broken: {b}"))?;
        let line =
            serde_json::to_string(&entry).map_err(|e| format!("entry not serializable: {e}"))?;

        // One write and not a `writeln!`: that would be two syscalls, and the
        // second one is another chance to leave half an entry behind.
        self.file
            .write_all(format!("{line}\n").as_bytes())
            .map_err(|e| format!("journal {} not writable: {e}", self.path.display()))?;
        Ok(journal)
    }

    /// The path this writer holds.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Appends one entry to the chain in `path`, under the writer lock.
///
/// Returns the chain as it stands in the file after the append, so a caller that
/// keeps a copy can adopt it. Every writer in this workspace calls this — the
/// service, `task` and `do` — because a second implementation would be a second
/// discipline, which is what forked the file in the first place.
pub fn append_to(path: &Path, kind: Kind, payload: impl Into<String>) -> Result<Journal, String> {
    append_to_within(path, kind, payload.into(), LOCK_WAIT)
}

/// [`append_to`] with the wait as a parameter, for a test that must not wait.
pub fn append_to_within(
    path: &Path,
    kind: Kind,
    payload: String,
    wait: Duration,
) -> Result<Journal, String> {
    let mut locked = Locked::open(path, wait)?;
    locked.append(kind, &payload)
}

/// Is the handle still the file the path names?
#[cfg(unix)]
fn same_file(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (file.metadata(), std::fs::metadata(path)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        // One of the two cannot be read: it cannot be shown to be the same file,
        // and "probably the same" is not a reason to write into evidence.
        _ => false,
    }
}

/// Off Unix there is no inode to compare. The lock still orders writers there;
/// only the rotation race is unprotected, and no caller on those targets rotates.
#[cfg(not(unix))]
fn same_file(_file: &File, _path: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kette(n: usize) -> Journal {
        let mut j = Journal::new();
        for i in 0..n {
            j.append(Kind::Capture, format!("node {i}")).unwrap();
        }
        j
    }

    #[test]
    fn an_empty_chain_is_valid_and_has_the_root_value() {
        let j = Journal::new();
        assert!(j.verify().is_ok());
        assert_eq!(j.head(), root());
        assert!(j.is_empty());
    }

    #[test]
    fn entries_link_up_correctly() {
        let j = kette(3);
        assert!(j.verify().is_ok());
        assert_eq!(j.entries()[0].prev, root());
        assert_eq!(j.entries()[1].prev, j.entries()[0].hash);
        assert_eq!(j.entries()[2].prev, j.entries()[1].hash);
        assert_eq!(j.head(), j.entries()[2].hash);
    }

    #[test]
    fn the_same_content_gives_the_same_chain() {
        // Otherwise a replay could not be compared.
        assert_eq!(kette(4).to_jsonl(), kette(4).to_jsonl());
    }

    #[test]
    fn changed_content_is_detected() {
        let mut j = kette(3);
        // The entry keeps its sequence number and predecessor, only the content
        // deviates. That is exactly what a later change looks like when nobody
        // is supposed to notice it.
        j.entries[1].payload = "something else".into();
        assert_eq!(j.verify(), Err(Broken::Content { position: 1 }));
    }

    #[test]
    fn a_removed_entry_is_detected() {
        let mut j = kette(3);
        j.entries.remove(1);
        let r = j.verify();
        assert!(r.is_err());
        // Either the sequence number or the link — both are a break.
        match r.unwrap_err() {
            Broken::Sequence { .. } | Broken::Link { .. } => {}
            other => panic!("wrong kind of break: {other}"),
        }
    }

    #[test]
    fn reordering_is_detected() {
        let mut j = kette(3);
        j.entries.swap(0, 2);
        assert!(j.verify().is_err());
    }

    #[test]
    fn an_unknown_kind_is_detected() {
        let mut j = kette(1);
        j.entries[0].kind = "sorcery".into();
        assert!(matches!(j.verify(), Err(Broken::UnknownKind { .. })));
    }

    #[test]
    fn nothing_is_appended_to_a_broken_chain() {
        let mut j = kette(2);
        j.entries[0].payload = "changed".into();
        assert!(j.append(Kind::Act, "should not work").is_err());
        assert_eq!(j.len(), 2, "no entry may have been added");
    }

    #[test]
    fn jsonl_preserves_the_chain() {
        let j = kette(3);
        let text = j.to_jsonl();
        let back = Journal::from_jsonl(&text).expect("readable");
        assert_eq!(back.len(), 3);
        assert!(back.verify().is_ok());
        assert_eq!(back.head(), j.head());
        assert_eq!(back.to_jsonl(), text);
    }

    #[test]
    fn a_broken_line_is_an_error_and_is_not_skipped() {
        assert!(Journal::from_jsonl("{\"seq\":0}\nnonsense\n").is_err());
    }

    #[test]
    fn empty_lines_do_not_disturb() {
        let j = Journal::from_jsonl("\n\n").expect("empty");
        assert!(j.is_empty());
    }

    #[test]
    fn a_line_with_valid_json_but_a_wrong_hash_is_detected() {
        let j = kette(2);
        let mut text = j.to_jsonl();
        text = text.replace("\"node 0\"", "\"node X\"");
        let back = Journal::from_jsonl(&text).expect("readable");
        assert!(back.verify().is_err(), "changed content has to stand out");
    }

    #[test]
    fn different_kinds_do_not_break_the_chain() {
        let mut j = Journal::new();
        j.append(Kind::Capture, "a").unwrap();
        j.append(Kind::Decide, "b").unwrap();
        j.append(Kind::Act, "c").unwrap();
        j.append(Kind::Verify, "d").unwrap();
        assert!(j.verify().is_ok());
        assert_eq!(j.entries()[2].kind_enum(), Some(Kind::Act));
    }

    #[test]
    fn the_sequence_number_goes_into_the_hash() {
        // Two entries with the same content at different positions must not
        // have the same hash, otherwise one could be replaced by the other.
        let h0 = entry_hash(0, "capture", "x", &root());
        let h1 = entry_hash(1, "capture", "x", &root());
        assert_ne!(h0, h1);
    }
}

/// The writer discipline: one lock, the file as the only authority.
///
/// Separate from the module above on purpose — those tests are about the hash and
/// the reader, these are about two writers on one file, which is the failure that
/// was measured (see the module docs).
#[cfg(test)]
mod writer_tests {
    use super::*;
    use std::path::PathBuf;

    /// A file of its own per test: `cargo test` runs in parallel.
    fn temp_path(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "rustdive-journal-{}-{name}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn chain_at(path: &Path) -> Journal {
        let text = std::fs::read_to_string(path).expect("the journal must be there");
        Journal::from_jsonl(&text).expect("every line must be readable")
    }

    /// Takes the lock the way a writer takes it: ask again for a while.
    ///
    /// One attempt is not enough, and not because of a held lock: measured on this
    /// machine, the first `try_lock` of a freshly opened file returned
    /// `EWOULDBLOCK` while a shared lock on the same handle succeeded, and the
    /// next attempt two milliseconds later got the exclusive one. `Locked::open`
    /// waits `LOCK_WAIT` for exactly that reason, so a test that wants to *hold*
    /// the lock waits too — a test that gives up on the first refusal is a flaky
    /// test, and a flaky lock test would hide the failure it exists for.
    fn take_locked(file: &File) {
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return,
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::WouldBlock) => {
                    panic!("the test could not take the lock within {LOCK_WAIT:?}")
                }
                Err(TryLockError::Error(e)) => panic!("the test cannot lock at all: {e}"),
            }
        }
    }

    /// Two appends in a row are one chain of two, not two chains of one.
    #[test]
    fn two_appends_make_one_chain() {
        let path = temp_path("two");
        assert_eq!(append_to(&path, Kind::Act, "one").unwrap().len(), 1);
        assert_eq!(append_to(&path, Kind::Act, "two").unwrap().len(), 2);

        let chain = chain_at(&path);
        assert!(chain.verify().is_ok());
        assert_eq!(chain.len(), 2);
        assert_eq!(chain.entries()[1].seq, 1);
        assert_eq!(chain.entries()[1].prev, chain.entries()[0].hash);
    }

    /// A writer whose copy of the chain is stale adopts the file.
    ///
    /// This is the service's shape: it holds a `Journal` from startup and writes
    /// hours later, while a command has appended in between. The file wins, and the
    /// returned chain is the one to keep.
    #[test]
    fn a_stale_chain_is_adopted_and_not_forked() {
        let path = temp_path("stale");
        let stale = append_to(&path, Kind::Act, "first").unwrap();
        assert_eq!(stale.len(), 1);

        // "Another process" appends twice while that copy is held.
        append_to(&path, Kind::Act, "second").unwrap();
        let adopted = append_to(&path, Kind::Act, "third").unwrap();

        assert_eq!(adopted.len(), 3, "the stale copy was not used as the head");
        assert_eq!(adopted.entries()[2].seq, 2);
        let chain = chain_at(&path);
        assert!(chain.verify().is_ok());
        assert_eq!(
            chain.entries().iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    /// A lock that cannot be taken is a failed append, not an unlocked one.
    #[test]
    fn a_taken_lock_is_a_failed_append() {
        let path = temp_path("locked");
        append_to(&path, Kind::Act, "first").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        let held = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .open(&path)
            .expect("open");
        take_locked(&held);

        let err = append_to_within(&path, Kind::Act, "second".into(), Duration::ZERO)
            .expect_err("a held lock must fail the append");
        assert!(err.contains("locked"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "nothing may have been written"
        );

        held.unlock().expect("release");
        let after = append_to(&path, Kind::Act, "third").unwrap();
        assert_eq!(after.len(), 2);
        assert!(chain_at(&path).verify().is_ok());
    }

    /// A lock that is released in time is waited for, not failed.
    ///
    /// The other half of the test above: `append_to` waits `LOCK_WAIT` for a
    /// holder, so a busy journal never turns a real action into a failure. The
    /// holder is a child process, and it says so on stdout before the parent
    /// appends — otherwise the parent could reach the file before the lock or
    /// after it, and the test would pass without meeting the lock at all.
    ///
    /// Child mode: `RUSTDIVE_JOURNAL_HOLD` names the file; the child locks it,
    /// writes a marker beside it, keeps the lock 40 ms and lets go. The marker
    /// rather than a line on stdout, because the test harness writes `test … `
    /// without a newline and a parent waiting for a line would read the wrong one.
    #[test]
    fn a_lock_that_is_released_is_waited_for() {
        if let Ok(held_path) = std::env::var("RUSTDIVE_JOURNAL_HOLD") {
            let path = PathBuf::from(held_path);
            let file = OpenOptions::new()
                .read(true)
                .append(true)
                .open(&path)
                .expect("the holder opens the file");
            take_locked(&file);
            std::fs::write(path.with_extension("held"), b"").expect("the marker");
            std::thread::sleep(Duration::from_millis(40));
            file.unlock().expect("the holder lets go");
            return;
        }

        let path = temp_path("waited");
        let marker = path.with_extension("held");
        let _ = std::fs::remove_file(&marker);
        append_to(&path, Kind::Act, "first").unwrap();
        let exe = std::env::current_exe().expect("own path");
        let mut child = std::process::Command::new(&exe)
            .arg("a_lock_that_is_released_is_waited_for")
            .arg("--test-threads=1")
            .env("RUSTDIVE_JOURNAL_HOLD", &path)
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("the test can start a holder process");

        let deadline = Instant::now() + LOCK_WAIT;
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(LOCK_RETRY);
        }
        assert!(marker.exists(), "the holder must hold the lock first");

        let chain = append_to_within(&path, Kind::Act, "second".into(), Duration::from_secs(2))
            .expect("an append waits for a lock that is released in time");
        assert_eq!(chain.len(), 2, "the append continued the chain");
        assert!(child.wait().expect("holder").success());
        let _ = std::fs::remove_file(&marker);
        assert!(chain_at(&path).verify().is_ok());
    }

    /// A forked file is refused and left exactly as it is.
    ///
    /// The two chains below are shaped like the one measured on this machine: the
    /// second writer starts again at sequence number 0.
    #[test]
    fn a_forked_file_is_not_appended_to() {
        let path = temp_path("forked");
        let mut first = Journal::new();
        first.append(Kind::Act, "a").unwrap();
        first.append(Kind::Act, "b").unwrap();
        let mut second = Journal::new();
        second.append(Kind::Act, "c").unwrap();
        let forked = format!("{}{}", first.to_jsonl(), second.to_jsonl());
        std::fs::write(&path, &forked).unwrap();

        let err = append_to(&path, Kind::Act, "d").expect_err("a forked chain is refused");
        assert!(err.contains("chain broken"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            forked,
            "the evidence stays byte for byte"
        );
    }

    /// One entry is one line: a break in the payload is refused.
    ///
    /// Otherwise the second half of a payload would be an entry nobody made, and
    /// the hash of the real one would not cover it.
    #[test]
    fn a_payload_with_a_line_break_is_refused() {
        let path = temp_path("newline");
        let err = append_to(&path, Kind::Act, "two\nlines").expect_err("must be refused");
        assert!(err.contains("line break"), "{err}");
        assert!(!path.exists() || std::fs::read_to_string(&path).unwrap().is_empty());
    }

    /// Four threads, forty entries, one chain: the lock inside one process.
    #[test]
    fn threads_make_one_chain() {
        let path = temp_path("threads");
        std::thread::scope(|scope| {
            for t in 0..4 {
                let path = path.clone();
                scope.spawn(move || {
                    for i in 0..10 {
                        append_to(&path, Kind::Act, format!("thread {t} entry {i}"))
                            .expect("every append must get its turn");
                    }
                });
            }
        });

        let chain = chain_at(&path);
        assert_eq!(chain.len(), 40);
        assert!(
            chain
                .entries()
                .iter()
                .enumerate()
                .all(|(i, e)| e.seq == i as u64),
            "one uninterrupted sequence"
        );
        assert!(chain.verify().is_ok());
    }

    /// Two processes, one chain — the case that forked the file.
    ///
    /// The child is this same test run in a process of its own; the environment
    /// variable is what makes it append and return instead of spawning again.
    #[test]
    fn two_processes_make_one_chain() {
        if let Ok(child_path) = std::env::var("RUSTDIVE_JOURNAL_CHILD") {
            let path = PathBuf::from(child_path);
            for i in 0..25 {
                append_to(&path, Kind::Act, format!("child {i}")).expect("the child must append");
            }
            return;
        }

        let path = temp_path("processes");
        let exe = std::env::current_exe().expect("own path");
        let spawn = || {
            std::process::Command::new(&exe)
                .arg("two_processes_make_one_chain")
                .arg("--test-threads=1")
                .env("RUSTDIVE_JOURNAL_CHILD", &path)
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("the test can start a second process of itself")
        };

        // Two children at once, and the parent in the middle: three writers.
        let mut first = spawn();
        let mut second = spawn();
        for i in 0..10 {
            append_to(&path, Kind::Act, format!("parent {i}")).expect("the parent must append");
        }
        assert!(first.wait().expect("first child").success());
        assert!(second.wait().expect("second child").success());

        let chain = chain_at(&path);
        assert_eq!(chain.len(), 60, "2 × 25 from the children and 10 here");
        assert!(
            chain
                .entries()
                .iter()
                .enumerate()
                .all(|(i, e)| e.seq == i as u64),
            "one uninterrupted sequence, not two chains"
        );
        assert!(chain.verify().is_ok());
    }

    /// The handle and the path can be told apart — what a rotation check needs.
    #[test]
    fn the_path_and_the_handle_can_be_told_apart() {
        let path = temp_path("identity");
        let locked = Locked::open(&path, LOCK_WAIT).expect("open");
        assert!(same_file(&locked.file, &path), "the same file, before");

        // A rotation: the file is set aside and a new one takes the name.
        let aside = path.with_extension("broken");
        std::fs::rename(&path, &aside).expect("rename");
        std::fs::write(&path, b"").expect("new file");

        assert!(
            !same_file(&locked.file, &path),
            "the handle is no longer what the name points at"
        );
        drop(locked);
        let _ = std::fs::remove_file(&aside);
    }

    /// The reader under the lock is the same one the rest of the module uses: a
    /// chain written by `append_to` reads back identically.
    #[test]
    fn the_written_chain_reads_back_through_the_reader() {
        let path = temp_path("readback");
        append_to(&path, Kind::Capture, "one").unwrap();
        append_to(&path, Kind::Decide, "two").unwrap();
        append_to(&path, Kind::Verify, "three").unwrap();

        let mut locked = Locked::open(&path, LOCK_WAIT).expect("open");
        let read = locked.read().expect("read");
        assert_eq!(read.len(), 3);
        assert_eq!(read.head(), chain_at(&path).head());
        assert_eq!(read.to_jsonl(), std::fs::read_to_string(&path).unwrap());
    }
}
