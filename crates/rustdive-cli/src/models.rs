//! `rustdive models` — what is available for path 2 and 3.
//!
//! The command shows what one would otherwise have to guess: which service is
//! listening, which embedding model was chosen, which dimension it returns and
//! how long a call takes. The latency is measured, not claimed.

use crate::embed::{Embedder, list_models, pick_model};

pub fn run(cold: bool) -> bool {
    let (ep, source, warning) = crate::config::resolve_embed();
    if let Some(w) = warning {
        eprintln!("Warning   {w}");
    }
    println!("Endpoint  {}", ep.label());
    println!("Source    {source}");

    let installed = match list_models(&ep) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Not reachable: {e}");
            eprintln!();
            eprintln!("Path 1 (heuristic) needs no model and works anyway.");
            eprintln!("For path 2: start an Ollama service, or set RUSTDIVE_EMBED_URL.");
            return false;
        }
    };

    if installed.is_empty() {
        eprintln!("No models installed.");
        return false;
    }

    println!();
    println!("Installed");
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
        eprintln!("No embedding model among them. Path 2 needs one.");
        eprintln!("  ollama pull embeddinggemma:300m");
        return false;
    };

    let mut chosen_ep = ep.clone();
    chosen_ep.model = chosen.clone();
    println!();
    println!("Chosen    {chosen}");

    let mut embedder = match Embedder::connect(chosen_ep) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Connection failed: {e}");
            return false;
        }
    };

    let probe: Vec<String> = vec![
        "search for invoices".into(),
        "Search".into(),
        "Files".into(),
        "Save".into(),
        "Cancel".into(),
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
                eprintln!("Call failed: {e}");
                return false;
            }
        }
    }

    runs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    println!("Dimension {}", last.as_ref().map(|s| s.dim).unwrap_or(0));
    println!(
        "Latency   p50 {:.1} ms · min {:.1} · max {:.1} (n={})",
        runs[runs.len() / 2],
        runs[0],
        runs[runs.len() - 1],
        runs.len()
    );

    if let Some(s) = last {
        println!();
        println!("Probe     \"search for invoices\" against 4 candidates");
        for (r, name) in s.ranked.iter().zip(probe[1..].iter()) {
            println!("  {:.3}  {name}", r.score);
        }
        println!(
            "Confidence margin {:.3} · {}",
            s.confidence.margin,
            if s.confidence.confident {
                "confident"
            } else {
                "unsure — path 2 would not act"
            }
        );
    }

    // The second role. It is not a better `embed`: a chat model cannot rank a
    // tree, and an embedding model cannot name a word it has never seen. So the
    // question here is only whether it answers at all.
    println!();
    match crate::config::resolve_llm() {
        (Some(model), source, _) => {
            println!("Chat      {} · {} · {source}", model.url, model.model);
            let probe = crate::llm::Llm::connect(model.clone())
                .and_then(|mut l| l.chat("You are a health check.", "Answer with one word: ok"));
            match probe {
                Ok(text) => {
                    let line: String = text.lines().next().unwrap_or("").chars().take(60).collect();
                    println!("          answers: {line}");
                }
                Err(e) => eprintln!("          not reachable: {e}"),
            }
        }
        (None, _, _) => {
            println!("Chat      not configured");
            println!("          rustdive config set --role llm --url HOST:PORT --model NAME");
        }
    }

    true
}
