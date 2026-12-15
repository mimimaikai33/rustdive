//! `rustdive watch` — der Kern des Dienstes.
//!
//! Der Unterschied zu `dump` ist nicht die Ausgabe, sondern die Verbindung:
//! `AppHandle::attach` einmal, dann viele Captures. Genau das ist der Grund,
//! warum rustdive ein Dienst sein muss und kein Kommandozeilenaufruf — der
//! Mach-Kanal zur App kostet beim ersten Aufruf ~34 ms und danach 0,3 ms.

use rustdive_core::{Platform, SceneSnapshot, SnapshotSource};
use rustdive_mac::MacSource;

pub struct Stats {
    values: Vec<f64>,
}

impl Stats {
    fn new(capacity: usize) -> Self {
        Self {
            values: Vec::with_capacity(capacity),
        }
    }

    fn push(&mut self, v: f64) {
        self.values.push(v);
    }

    fn pct(&self, p: f64) -> f64 {
        if self.values.is_empty() {
            return 0.0;
        }
        let mut v = self.values.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
        v[idx.min(v.len() - 1)]
    }
}

pub fn run(pid: Option<i32>, seconds: f64) -> bool {
    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    // Der Daemon-Pfad: eine Verbindung, viele Messungen.
    let handle = match pid {
        Some(p) => match rustdive_mac::ax::AppHandle::attach(p, scale) {
            Ok(h) => Some(h),
            Err(e) => {
                eprintln!("Verbindung fehlgeschlagen: {e}");
                return false;
            }
        },
        None => None,
    };

    let source = MacSource::new(scale);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(seconds);

    let mut latency = Stats::new(1024);
    let mut nodes = Stats::new(1024);
    let mut last_hash: Option<[u8; 32]> = None;
    let mut last_intent: Option<[u8; 32]> = None;
    let mut captures = 0usize;
    let mut hash_changes = 0usize;
    let mut intent_changes = 0usize;
    let mut failures = 0usize;

    while std::time::Instant::now() < deadline {
        let t0 = std::time::Instant::now();
        let snapshot: Option<SceneSnapshot> = match &handle {
            Some(h) => match h.capture() {
                Ok(tree) => Some(SceneSnapshot::seal_with(
                    Platform::MacOs,
                    display,
                    tree.nodes,
                    tree.degraded || tree.truncated,
                )),
                Err(_) => None,
            },
            None => source.snapshot().ok(),
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;

        match snapshot {
            Some(s) => {
                latency.push(ms);
                nodes.push(s.nodes.len() as f64);
                captures += 1;

                if let Some(prev) = last_hash {
                    if prev != s.hash {
                        hash_changes += 1;
                    }
                }
                if let Some(prev) = last_intent {
                    if prev != s.intent {
                        intent_changes += 1;
                    }
                }
                last_hash = Some(s.hash);
                last_intent = Some(s.intent);
            }
            None => failures += 1,
        }
    }

    let mode = if handle.is_some() {
        "eine Verbindung"
    } else {
        "je Aufruf neu"
    };
    println!("watch · {seconds:.0} s · {mode} · {captures} Captures · {failures} Fehlschlaege");
    println!(
        "  Latenz    p50 {:.1} ms · p95 {:.1} ms · p99 {:.1} ms",
        latency.pct(0.50),
        latency.pct(0.95),
        latency.pct(0.99)
    );
    println!("  Knoten    p50 {:.0}", nodes.pct(0.50));
    if captures > 1 {
        let denom = (captures - 1) as f64;
        println!(
            "  Wechsel   exakt {:.1} % · Intent {:.1} %  (Anteil der Captures mit anderem Zustand)",
            hash_changes as f64 / denom * 100.0,
            intent_changes as f64 / denom * 100.0
        );
    }

    failures == 0
}
