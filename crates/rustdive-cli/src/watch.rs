//! `rustdive watch` — the core of the service.
//!
//! The difference to `dump` is not the output but the connection:
//! `AppHandle::attach` once, then many captures. That is exactly why
//! rustdive has to be a service and not a command-line call — the
//! Mach channel to the app costs ~34 ms on the first call, 0.3 ms after.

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
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    // The daemon path: one connection, many measurements.
    let handle = match pid {
        Some(p) => match rustdive_mac::ax::AppHandle::attach(p, scale) {
            Ok(h) => Some(h),
            Err(e) => {
                eprintln!("Connection failed: {e}");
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

                if let Some(prev) = last_hash
                    && prev != s.hash
                {
                    hash_changes += 1;
                }
                if let Some(prev) = last_intent
                    && prev != s.intent
                {
                    intent_changes += 1;
                }
                last_hash = Some(s.hash);
                last_intent = Some(s.intent);
            }
            None => failures += 1,
        }
    }

    let mode = if handle.is_some() {
        "one connection"
    } else {
        "fresh per call"
    };
    println!("watch · {seconds:.0} s · {mode} · {captures} captures · {failures} failures");
    println!(
        "  Latency   p50 {:.1} ms · p95 {:.1} ms · p99 {:.1} ms",
        latency.pct(0.50),
        latency.pct(0.95),
        latency.pct(0.99)
    );
    println!("  Nodes     p50 {:.0}", nodes.pct(0.50));
    if captures > 1 {
        let denom = (captures - 1) as f64;
        println!(
            "  Change    exact {:.1} % · intent {:.1} %  (share of captures with a different state)",
            hash_changes as f64 / denom * 100.0,
            intent_changes as f64 / denom * 100.0
        );
    }

    failures == 0
}
