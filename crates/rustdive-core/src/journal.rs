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
