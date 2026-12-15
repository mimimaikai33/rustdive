//! `rustdive replay` — check what happened.
//!
//! The journal is a chain: every entry carries the hash of its
//! predecessor, and its own hash follows from content, sequence number and
//! predecessor. That way a later change is not silently possible —
//! either it stands out, or it stands out at the place where it
//! happened.
//!
//! What this command cannot do: prove *who* wrote it. A chain
//! shows that nothing was changed after writing. Whoever confuses that
//! with authorship has more trust than evidence.

use rustdive_core::Journal;

use crate::serve::journal_path;

pub fn run(path: Option<String>, assert_head: Option<String>, show: usize) -> bool {
    let path = path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(journal_path);

    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Journal {} not readable: {e}", path.display());
            eprintln!();
            eprintln!("The journal appears when the service runs and acts:");
            eprintln!("  rustdive serve");
            return false;
        }
    };

    let journal = match Journal::from_jsonl(&text) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("Journal not readable: {e}");
            return false;
        }
    };

    println!("Journal  {}", path.display());
    println!("Entries  {}", journal.len());

    match journal.verify() {
        Ok(()) => println!("Chain    intact"),
        Err(b) => {
            eprintln!("Chain    BROKEN");
            eprintln!("         {b}");
            return false;
        }
    }

    let head = journal.head();
    println!("Head     {head}");

    if !journal.is_empty() {
        let from = journal.len().saturating_sub(show);
        println!();
        println!("The last {} of {}:", journal.len() - from, journal.len());
        for e in &journal.entries()[from..] {
            println!("  {:>4} {:<8} {}", e.seq, e.kind, truncate(&e.payload, 76));
        }
    }

    if let Some(want) = assert_head {
        let want = want.trim().to_lowercase();
        if want == head {
            println!();
            println!("Head matches the expectation.");
            return true;
        }
        eprintln!();
        eprintln!("Head differs.");
        eprintln!("  expected {want}");
        eprintln!("  found    {head}");
        eprintln!("Either the journal was changed, or the run was a different one.");
        return false;
    }

    true
}

fn truncate(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}
