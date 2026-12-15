//! `fastdive models` — was fuer Pfad 2 und 3 zur Verfuegung steht.
//!
//! Der Befehl zeigt, woran man sonst raten muesste: welcher Dienst hoert,
//! welches Einbettungsmodell gewaehlt wurde, welche Dimension es liefert und
//! wie lange ein Aufruf dauert. Die Latenz wird gemessen, nicht behauptet.

use crate::embed::{Embedder, Endpoint, list_models, pick_model};

pub fn run(cold: bool) -> bool {
    let ep = Endpoint::from_env();
    println!("Endpunkt  {}", ep.label());

    let installed = match list_models(&ep) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Nicht erreichbar: {e}");
            eprintln!();
            eprintln!("Pfad 1 (Heuristik) braucht kein Modell und funktioniert trotzdem.");
            eprintln!("Fuer Pfad 2: einen Ollama-Dienst starten, oder FASTDIVE_EMBED_URL setzen.");
            return false;
        }
    };

    if installed.is_empty() {
        eprintln!("Keine Modelle installiert.");
        return false;
    }

    println!();
    println!("Installiert");
    for (name, caps) in &installed {
        let mark = if pick_model(&installed, &ep.model).as_deref() == Some(name.as_str()) {
            "→"
        } else {
            " "
        };
        println!("  {mark} {name:<28} {}", caps.join(" "));
    }

    let Some(chosen) = pick_model(&installed, &ep.model) else {
        eprintln!();
        eprintln!("Kein Einbettungsmodell dabei. Pfad 2 braucht eines.");
        eprintln!("  ollama pull embeddinggemma:300m");
        return false;
    };

    let mut chosen_ep = ep.clone();
    chosen_ep.model = chosen.clone();
    println!();
    println!("Gewaehlt  {chosen}");

    let mut embedder = match Embedder::connect(chosen_ep) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Verbindung fehlgeschlagen: {e}");
            return false;
        }
    };

    let probe: Vec<String> = vec![
        "search for invoices".into(),
        "Suche".into(),
        "Ablage".into(),
        "Speichern".into(),
        "Abbrechen".into(),
    ];

    let mut runs = Vec::new();
    let n = if cold { 3 } else { 5 };
    let mut last = None;
    for _ in 0..n {
        match embedder.rank_against("search for invoices", &probe[1..], Default::default()) {
            Ok(s) => {
                runs.push(s.call_ms);
                last = Some(s);
            }
            Err(e) => {
                eprintln!("Aufruf fehlgeschlagen: {e}");
                return false;
            }
        }
    }

    runs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    println!("Dimension {}", last.as_ref().map(|s| s.dim).unwrap_or(0));
    println!(
        "Latenz    p50 {:.1} ms · min {:.1} · max {:.1} (n={})",
        runs[runs.len() / 2],
        runs[0],
        runs[runs.len() - 1],
        runs.len()
    );

    if let Some(s) = last {
        println!();
        println!("Probe     \"search for invoices\" gegen 4 Kandidaten");
        for (r, name) in s.ranked.iter().zip(probe[1..].iter()) {
            println!("  {:.3}  {name}", r.score);
        }
        println!(
            "Konfidenz Abstand {:.3} · {}",
            s.confidence.margin,
            if s.confidence.confident {
                "sicher"
            } else {
                "unsicher — Pfad 2 wuerde nicht handeln"
            }
        );
    }

    true
}
