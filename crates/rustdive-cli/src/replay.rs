//! `rustdive replay` — pruefen, was passiert ist.
//!
//! Das Journal ist eine Kette: jeder Eintrag enthaelt den Hash seines
//! Vorgaengers, und sein eigener Hash ergibt sich aus Inhalt, Folgenummer und
//! Vorgaenger. Damit ist nachtraegliches Aendern nicht still moeglich —
//! entweder es faellt auf, oder es faellt an der Stelle auf, wo es passiert
//! ist.
//!
//! Was dieser Befehl nicht kann: beweisen, *wer* geschrieben hat. Eine Kette
//! zeigt, dass nach dem Schreiben nichts geaendert wurde. Wer das mit
//! Urheberschaft verwechselt, hat mehr Vertrauen als Beleg.

use rustdive_core::Journal;

use crate::serve::journal_path;

pub fn run(path: Option<String>, assert_head: Option<String>, show: usize) -> bool {
    let path = path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(journal_path);

    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Journal {} nicht lesbar: {e}", path.display());
            eprintln!();
            eprintln!("Das Journal entsteht, wenn der Dienst laeuft und handelt:");
            eprintln!("  rustdive serve");
            return false;
        }
    };

    let journal = match Journal::from_jsonl(&text) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("Journal nicht lesbar: {e}");
            return false;
        }
    };

    println!("Journal  {}", path.display());
    println!("Eintraege {}", journal.len());

    match journal.verify() {
        Ok(()) => println!("Kette    heil"),
        Err(b) => {
            eprintln!("Kette    GEBROCHEN");
            eprintln!("         {b}");
            return false;
        }
    }

    let head = journal.head();
    println!("Kopf     {head}");

    if !journal.is_empty() {
        let from = journal.len().saturating_sub(show);
        println!();
        println!(
            "Die letzten {} von {}:",
            journal.len() - from,
            journal.len()
        );
        for e in &journal.entries()[from..] {
            println!("  {:>4} {:<8} {}", e.seq, e.kind, truncate(&e.payload, 76));
        }
    }

    if let Some(want) = assert_head {
        let want = want.trim().to_lowercase();
        if want == head {
            println!();
            println!("Kopf stimmt mit der Erwartung ueberein.");
            return true;
        }
        eprintln!();
        eprintln!("Kopf weicht ab.");
        eprintln!("  erwartet {want}");
        eprintln!("  gefunden {head}");
        eprintln!("Entweder wurde das Journal geaendert, oder der Lauf war ein anderer.");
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
