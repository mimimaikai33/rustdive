//! `rustdive bench` — a number one can quote.
//!
//! The difference to `run` is not the output but the proof.
//! `run` says whether an action took effect. `bench` says how long each
//! section took, how often the result was robust — and whether
//! the same postcondition reports green even when nothing at all has
//! happened.
//!
//! The last point is the core. The postcondition sees four signals, and
//! everyday life triggers three of them on its own: a dialog closes, a
//! timestamp ticks, the user types somewhere else. A measurement run that
//! does not distinguish that from an effect measures the attention of the
//! observer and calls it speed. Therefore two modes with the same
//! code:
//!
//!   * **acting** (default): see, rank, decide, press,
//!     look.
//!   * **control** (`--no-act`): the same without the press. What turns green
//!     here is wrong by definition — and then it is not the system that is
//!     broken, but the measurement.
//!
//! And a rule that protects the state of the app: without `--repeat` it
//! presses at most once. Five runs on "New Document" are five
//! documents; a measuring tool that changes state measures something
//! different the second time.
//!
//! What deliberately does *not* happen here:
//!
//! * **No service.** `run` goes through the service first, because it keeps
//!   the connection warm and saves 3 to 8 ms. Whoever measures through it
//!   sees its numbers and not those of the path underneath. So the
//!   measurement is the direct path — the service is a shortcut, not a
//!   requirement, and its effect is a measurement of its own.
//! * **No journal.** A measurement run is not an act of the user. What was
//!   pressed stands in the output; the chain in `task` keeps its own record.
//! * **No network.** No cloud, no file outward; the number arises
//!   on this machine and stays here.
//!
//! A warm-up run precedes the measurement and is not counted: the first
//! access to an app builds the connection and the attribute caches. Whoever
//! counts it measures the cold start and calls it latency.

use std::time::Instant;

use rustdive_core::{Decision, Platform, SceneSnapshot};
use rustdive_mac::ax::AppHandle;

use crate::plan;
use crate::postcondition;
use crate::task;

/// How a run ended.
///
/// The names are the counting categories of the output and stand there literally.
/// `Timeout` does not mean "the machine was slow", but "in the
/// postcondition nothing robust was visible until the deadline expired".
/// All categories except `Green` belong in the denominator: a rate that
/// knows only the successful runs is not a rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ende {
    Gruen,
    Timeout,
    Gate,
    KeinZiel,
    Abgelehnt,
}

/// The counters of one measurement run.
///
/// A struct and not one field per counter: the sum is the reference for
/// every rate, and it should not be added up in three places.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Ausgaenge {
    gruen: usize,
    timeout: usize,
    gate: usize,
    kein_ziel: usize,
    abgelehnt: usize,
}

impl Ausgaenge {
    fn zaehle(&mut self, ende: Ende) {
        match ende {
            Ende::Gruen => self.gruen += 1,
            Ende::Timeout => self.timeout += 1,
            Ende::Gate => self.gate += 1,
            Ende::KeinZiel => self.kein_ziel += 1,
            Ende::Abgelehnt => self.abgelehnt += 1,
        }
    }

    /// All runs, including those without a robust signal.
    fn summe(&self) -> usize {
        self.gruen + self.timeout + self.gate + self.kein_ziel + self.abgelehnt
    }
}

/// Median, p50, p90, p95 and maximum of a sample.
///
/// Median and p50 both stand in the output, and they are not the same:
/// the median averages the two middle values for an even count, p50
/// takes the rounded index. For an odd count they coincide. Two
/// numbers, because two questions stand behind them — "what is typical"
/// and "what stands at the 50 percent mark".
///
/// The percentiles compute as in `latency`: sort, round the index, clamp.
/// A second definition in the same tool would be a second number that
/// nobody can compare with the first.
#[derive(Debug, Clone, Copy)]
struct Stats {
    n: usize,
    median: f64,
    p50: f64,
    p90: f64,
    p95: f64,
    max: f64,
}

impl Stats {
    fn of(mut v: Vec<f64>) -> Option<Stats> {
        if v.is_empty() {
            return None;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        let at = |q: f64| -> f64 {
            let idx = ((n as f64 - 1.0) * q).round() as usize;
            v[idx.min(n - 1)]
        };
        let median = if n % 2 == 1 {
            v[n / 2]
        } else {
            (v[n / 2 - 1] + v[n / 2]) / 2.0
        };
        Some(Stats {
            n,
            median,
            p50: at(0.50),
            p90: at(0.90),
            p95: at(0.95),
            max: v[n - 1],
        })
    }
}

/// One row of the table.
///
/// The unit is milliseconds everywhere; only the decimals follow
/// the size of the sample. To print a ranker row with 0.042 ms as
/// "0.0" would mean reporting the ranker as zero — and exactly that
/// value is the point on which the architecture stands or falls.
fn zeile(name: &str, s: &Stats) {
    let stellen = if s.max < 1.0 { 3 } else { 1 };
    let f = |v: f64| format!("{:>9.prec$}", v, prec = stellen);
    println!(
        "{:<14} {:>4} {} {} {} {} {}",
        name,
        s.n,
        f(s.median),
        f(s.p50),
        f(s.p90),
        f(s.p95),
        f(s.max)
    );
}

/// Share as percent, without division by zero.
///
/// A run without runs is not a rate of 0 percent but no rate.
/// The function still returns 0.0 and not NaN: a number with "nan" in
/// the output looks like a measurement error one can argue away.
fn anteil(teil: usize, ganz: usize) -> f64 {
    if ganz == 0 {
        return 0.0;
    }
    teil as f64 / ganz as f64 * 100.0
}

/// Is the measurement invalid?
///
/// Every green without an action of our own is one. Two ways there: the
/// control (`--no-act`) reports an effect, or the system rejected a press
/// and the postcondition still reports an effect. Both mean the same — the
/// signal arises without us —, and both make every number of this run
/// worthless, not just that one.
fn messung_kaputt(ohne_aktion_gruen: usize, abgelehnt_gruen: usize) -> bool {
    ohne_aktion_gruen > 0 || abgelehnt_gruen > 0
}

/// The task hash: what was measured, not how often.
///
/// It covers goal, app and the initial state of the first run — that is, the
/// task on which the number hangs. It deliberately does *not* cover `--runs`
/// and not `--no-act`: otherwise the control would be a different task than
/// the measured run, and the comparison between the two, on which the whole
/// proof stands, would no longer be the same one.
///
/// It takes the intent hash and not the exact one. Measured: three runs
/// on an unchanged window with 124 nodes yielded two different
/// exact hashes and a constant intent — the exact hash carries values
/// like modification dates and wanders without an action. An identifier that
/// changes between two equal runs identifies nothing.
///
/// With `--repeat` the hash describes the state before the first press. Every
/// further run begins in a changed state and is therefore a
/// different task — that stands in the output, not in this number.
fn aufgaben_hash(app_id: &str, goal: &str, start: &[u8; 32]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"rustdive-bench/1\n");
    h.update(Platform::current().tag().as_bytes());
    h.update(b"\n");
    h.update(app_id.as_bytes());
    h.update(b"\n");
    h.update(goal.as_bytes());
    h.update(b"\n");
    h.update(start);
    h.finalize().to_hex().to_string()[..16].to_string()
}

/// `rustdive bench --pid P GOAL [--runs N] [--repeat] [--no-act] [--confirm]`.
///
/// `settle_ms` is the upper bound of the postcondition — the same number
/// that `run` uses. It is part of the measurement setup and therefore
/// stands in every output.
pub fn run(
    pid: i32,
    goal: &str,
    runs: usize,
    repeat: bool,
    no_act: bool,
    confirm: bool,
    settle_ms: u64,
) -> bool {
    if runs == 0 {
        eprintln!(
            "Usage: rustdive bench --pid N GOAL [--runs N] [--repeat] [--no-act] [--confirm]"
        );
        return false;
    }

    // The state rule. A second press is a second action, and
    // nobody should get that because they wanted a sample.
    if runs > 1 && !repeat && !no_act {
        eprintln!("{runs} runs with an action are {runs} clicks.");
        eprintln!("Without --repeat it presses at most once. For a");
        eprintln!("sample without a state change: --no-act.");
        return false;
    }

    // Without --confirm nothing happens — as with `run`. But then the
    // postcondition cannot deliver a single green, and a 0 that looks
    // like a finding is worse than a rejected measurement.
    if !no_act && !confirm {
        eprintln!("Without --confirm it does not press, and without a press the");
        eprintln!("postcondition cannot confirm anything. To measure without action:");
        eprintln!("    rustdive bench --pid {pid} {goal:?} --no-act");
        return false;
    }

    // The brake, before anything is measured: a run that presses must ask it,
    // whether it comes through the service or not.
    if !no_act && crate::serve::brake_is_set() {
        eprintln!(
            "Stopped — the brake is set, nothing pressed. `rustdive stop --clear` releases it."
        );
        return false;
    }

    let display = rustdive_mac::display_info();
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    let Ok(handle) = AppHandle::attach(pid, scale) else {
        eprintln!("Connection to app {pid} failed");
        return false;
    };
    let app_id = handle.app_id().to_string();

    // Warm-up run. It changes nothing — it reads. What it builds is
    // connection and caches, and those do not belong in the first sample.
    if let Err(e) = handle.capture() {
        eprintln!("Tree not readable: {e}");
        return false;
    }

    println!("Measure   program {pid} ({app_id})");
    println!("Goal      {goal:?}");
    let wieviele = if runs == 1 {
        "1 run".to_string()
    } else {
        format!("{runs} runs")
    };
    let art = match (no_act, repeat) {
        (true, _) => "control without action",
        (false, true) => "acting with --repeat",
        (false, false) => "acting",
    };
    println!("Mode      {art} · {wieviele} · postcondition up to {settle_ms} ms");
    println!();

    let mut see: Vec<f64> = Vec::new();
    let mut rank: Vec<f64> = Vec::new();
    let mut decide: Vec<f64> = Vec::new();
    let mut act: Vec<f64> = Vec::new();
    let mut check: Vec<f64> = Vec::new();
    let mut gesamt: Vec<f64> = Vec::new();
    let mut gesamt_gruen: Vec<f64> = Vec::new();
    let mut aus = Ausgaenge::default();
    let mut abgelehnt_gruen = 0usize;
    let mut unvollstaendig = 0usize;
    let mut start: Option<[u8; 32]> = None;

    for i in 1..=runs {
        let t_all = Instant::now();

        // ---- 1. See
        let t_see = Instant::now();
        let tree = match handle.capture() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("Tree not readable: {e}");
                return false;
            }
        };
        see.push(t_see.elapsed().as_secs_f64() * 1000.0);

        let luecke = tree.degraded || tree.truncated;
        if luecke {
            unvollstaendig += 1;
        }
        // Cloned as in `run`: the "See" stage ends with reading the tree,
        // sealing belongs to the whole path. Whoever clones here measures a
        // different path than the one the tool takes.
        let snap = SceneSnapshot::seal_with(Platform::MacOs, display, tree.nodes.clone(), luecke);
        if start.is_none() {
            start = Some(snap.intent);
        }

        // ---- 2. Rank
        //
        // Path 1 alone, so that the stage shows what the ranker costs, and
        // not what the whole decision costs. `resolve` calls it again
        // right away; the double work lies in the microsecond range and
        // is included in "Decide".
        //
        // `black_box`: without this wall the optimizer may remove a call
        // whose result nobody reads. The wall costs a little — the value
        // is therefore an upper bound and not a flattering number. The
        // stage was previously faster than the decision it contains; that
        // was the hint.
        let t_rank = Instant::now();
        let kandidaten = std::hint::black_box(plan::rank(&snap.nodes, goal));
        rank.push(t_rank.elapsed().as_secs_f64() * 1000.0);
        drop(kandidaten);

        // ---- 3. Decide
        //
        // The decision sees what `run` sees: the tree and, on a miss, the menu
        // bar. The snapshot above stays the tree's — its hash is the basis of
        // the postcondition and a menu item has no place in it.
        //
        // Without this, `bench "Neues Fenster"` reported "no goal" seven times
        // out of seven while `run` executed it: a benchmark that measures a
        // different search than the command it benchmarks measures nothing.
        let (decision_nodes, _) = task::candidates(&handle, &tree.nodes, goal);

        let t_decide = Instant::now();
        let resolved = task::resolve_expanded(&decision_nodes, goal, true);
        decide.push(t_decide.elapsed().as_secs_f64() * 1000.0);

        let choice = match resolved {
            Ok(c) => c,
            Err(miss) => {
                aus.zaehle(Ende::KeinZiel);
                gesamt.push(t_all.elapsed().as_secs_f64() * 1000.0);
                println!("  {i:>2}. no goal — {miss}");
                continue;
            }
        };

        if choice.decision == Decision::Forbidden {
            aus.zaehle(Ende::Gate);
            gesamt.push(t_all.elapsed().as_secs_f64() * 1000.0);
            println!(
                "  {i:>2}. gate — {}({}) on {:?}",
                choice.risk.tag(),
                choice.decision.tag(),
                choice.node.label
            );
            continue;
        }

        // ---- 4. Act
        //
        // `front_before` stands before the action, not after: the focus
        // before the press is the reference for the postcondition.
        let front_before = rustdive_mac::ax::frontmost_pid();
        let mut ende = Ende::Gruen;
        if !no_act {
            let t_act = Instant::now();
            match handle.press(choice.node.id) {
                Ok(o) => {
                    act.push(t_act.elapsed().as_secs_f64() * 1000.0);
                    if !o.performed {
                        ende = Ende::Abgelehnt;
                    }
                }
                Err(e) => {
                    // Do not abort: a rejected press is a datum,
                    // and a measurement run that exits on the first error
                    // hushes up exactly the cases one measures for.
                    act.push(t_act.elapsed().as_secs_f64() * 1000.0);
                    eprintln!("  {i:>2}. action failed: {e}");
                    ende = Ende::Abgelehnt;
                }
            }
        }

        // ---- 5. Postcondition
        //
        // It runs in the control too, and also after a rejected
        // press. That is exactly the point: what does the same verdict
        // report when nothing happened?
        let t_check = Instant::now();
        let verdict = match postcondition::check(
            &handle,
            &snap,
            choice.node.id,
            front_before,
            settle_ms,
            None,
        ) {
            Ok(v) => v,
            Err(e) => {
                check.push(t_check.elapsed().as_secs_f64() * 1000.0);
                aus.zaehle(Ende::Timeout);
                gesamt.push(t_all.elapsed().as_secs_f64() * 1000.0);
                println!("  {i:>2}. postcondition not measurable: {e}");
                continue;
            }
        };
        check.push(t_check.elapsed().as_secs_f64() * 1000.0);

        let gruen = verdict.ok();
        if gruen && ende == Ende::Abgelehnt {
            abgelehnt_gruen += 1;
        }
        if !gruen && ende == Ende::Gruen {
            ende = Ende::Timeout;
        }
        aus.zaehle(ende);

        let total_ms = t_all.elapsed().as_secs_f64() * 1000.0;
        gesamt.push(total_ms);
        if gruen {
            gesamt_gruen.push(total_ms);
        }

        // Only what stands out gets a line. A sample that prints every
        // success hides the one outlier that matters.
        if !gruen {
            println!(
                "  {i:>2}. red — intent {} · target node {} · focus {} · {:.0} ms reading in {} access(es)",
                if verdict.intent_changed {
                    "changed"
                } else {
                    "same"
                },
                if verdict.node_gone {
                    "gone"
                } else {
                    "still there"
                },
                if verdict.focus_changed {
                    "changed"
                } else {
                    "same"
                },
                verdict.read_ms,
                verdict.attempts
            );
        }
    }

    // ---- Report
    println!();
    println!(
        "{:<14} {:>4} {:>9} {:>9} {:>9} {:>9} {:>9}",
        "Stage", "n", "Median", "p50", "p90", "p95", "max"
    );
    let stufen: [(&str, &Vec<f64>); 7] = [
        ("See", &see),
        ("Rank", &rank),
        ("Decide", &decide),
        ("Action", &act),
        ("Postcondition", &check),
        ("Total", &gesamt),
        ("Total green", &gesamt_gruen),
    ];
    for (name, v) in stufen {
        if let Some(s) = Stats::of(v.clone()) {
            zeile(name, &s);
        }
    }
    println!("  all numbers in ms · percentiles: sorted index, as in `latency`");
    if act.is_empty() {
        println!("  without action: there is no \"Action\" stage — that is the point");
    } else {
        println!("  \"Action\" is `press`: find the node in the tree and press. The");
        println!("  search is part of it, because `run` pays for it in the same place.");
    }

    println!();
    println!(
        "Outcomes  green {} · timeout {} · gate {} · no goal {} · not accepted {}",
        aus.gruen, aus.timeout, aus.gate, aus.kein_ziel, aus.abgelehnt
    );
    if no_act {
        println!(
            "Control    {} of {} green without action — expected is 0",
            aus.gruen,
            aus.summe()
        );
    }

    // ---- The line to quote
    let n = aus.summe();
    let hash = start
        .as_ref()
        .map(|s| aufgaben_hash(&app_id, goal, s))
        .unwrap_or_else(|| "—".to_string());
    let (med, p95) = match Stats::of(gesamt.clone()) {
        Some(s) => (s.median, s.p95),
        None => (0.0, 0.0),
    };
    println!();
    println!(
        "Quote      n={n} · median {med:.1} ms · p95 {p95:.1} ms · green {}/{} ({:.1}%) · \
         timeout {}/{} ({:.1}%) · task {hash}",
        aus.gruen,
        n,
        anteil(aus.gruen, n),
        aus.timeout,
        n,
        anteil(aus.timeout, n)
    );

    // ---- What the number carries, and what it does not
    println!();
    println!("The number holds for this machine, this tree and this moment.");
    println!("It carries no comparison with another program: for that the");
    println!("same goal would have to be measured on the same screen by both.");

    if unvollstaendig > 0 {
        println!();
        println!("!! {unvollstaendig} of {n} trees were incomplete. A hash over");
        println!("   half an interface reports green without having seen it.");
    }

    // ---- The verdict, in both directions
    if messung_kaputt(if no_act { aus.gruen } else { 0 }, abgelehnt_gruen) {
        println!();
        println!("!! CONTROL GREEN — THE MEASUREMENT IS BROKEN, NOT THE SYSTEM.");
        if no_act {
            println!(
                "   {} of {n} runs without action reported an effect.",
                aus.gruen
            );
        }
        if abgelehnt_gruen > 0 {
            println!(
                "   {abgelehnt_gruen} runs reported an effect after the press \
                 was rejected."
            );
        }
        println!("   That makes every green of this run worthless: the signal arises");
        println!("   without an action. Fix the postcondition first, then measure.");
        return false;
    }

    // A verdict on the control presupposes that the control
    // even got as far as the postcondition. Otherwise "holds" would be the
    // statement about a run that checked nothing.
    if aus.gruen == 0 && aus.timeout == 0 {
        println!();
        println!("Nothing measured: no run got as far as the postcondition.");
        if aus.gate > 0 {
            println!(
                "The gate stopped {} runs — that is a finding about",
                aus.gate
            );
            println!("the gate, not about the latency.");
        }
        if aus.kein_ziel > 0 {
            println!(
                "{} runs found no goal — that is a finding about the",
                aus.kein_ziel
            );
            println!("ranker, not about the latency.");
        }
        return false;
    }

    if no_act {
        println!();
        println!("Control holds: {wieviele} without action, no false green.");
        println!("Only then is an acting run a measurement and not chance.");
        return true;
    }

    true
}

#[cfg(test)]
mod tests {
    use super::{Ausgaenge, Ende, Stats, anteil, messung_kaputt};

    /// The reason both columns stand there: for an even count the
    /// median is an average and p50 an index. Whoever prints only one number
    /// has silently chosen a definition.
    #[test]
    fn median_und_p50_sind_bei_gerader_zahl_verschieden() {
        let s = Stats::of(vec![1.0, 2.0, 3.0, 4.0]).expect("four values");
        assert_eq!(s.n, 4);
        assert_eq!(s.median, 2.5);
        assert_eq!(s.p50, 3.0);
    }

    #[test]
    fn bei_ungerader_zahl_fallen_sie_zusammen() {
        let s = Stats::of(vec![4.0, 1.0, 3.0, 2.0, 5.0]).expect("five values");
        assert_eq!(s.median, 3.0);
        assert_eq!(s.p50, 3.0);
        assert_eq!(s.max, 5.0);
    }

    /// An empty sample is no sample. To silently report it as 0.0
    /// would be the worst form of "flattering itself".
    #[test]
    fn leere_stichprobe_hat_keine_zahl() {
        assert!(Stats::of(Vec::new()).is_none());
    }

    #[test]
    fn ein_wert_ist_jedes_perzentil() {
        let s = Stats::of(vec![7.0]).expect("one value");
        assert_eq!(s.n, 1);
        assert_eq!(s.median, 7.0);
        assert_eq!(s.p95, 7.0);
        assert_eq!(s.max, 7.0);
    }

    /// The control has passed when nothing turned green — and only then.
    #[test]
    fn jedes_gruen_ohne_handlung_macht_die_messung_kaputt() {
        assert!(!messung_kaputt(0, 0));
        assert!(messung_kaputt(1, 0));
        assert!(messung_kaputt(0, 1));
        assert!(messung_kaputt(2, 3));
    }

    /// Timeouts belong in the denominator. A rate over the successful
    /// runs alone is not a rate.
    #[test]
    fn ausgaenge_zaehlen_auch_die_ohne_signal() {
        let mut a = Ausgaenge::default();
        a.zaehle(Ende::Gruen);
        a.zaehle(Ende::Timeout);
        a.zaehle(Ende::Gate);
        a.zaehle(Ende::KeinZiel);
        a.zaehle(Ende::Abgelehnt);
        assert_eq!(a.summe(), 5);
        assert_eq!(anteil(a.gruen, a.summe()), 20.0);
    }

    #[test]
    fn quote_ohne_laeufe_ist_null_und_nicht_nan() {
        assert_eq!(anteil(0, 0), 0.0);
    }

    /// The same task hash for the same task, a different one for a
    /// different goal — otherwise the hash would be decoration.
    #[test]
    fn aufgaben_hash_haengt_am_ziel_und_am_anfangszustand() {
        let h = super::aufgaben_hash;
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_eq!(
            h("com.apple.TextEdit", "New", &a),
            h("com.apple.TextEdit", "New", &a)
        );
        assert_ne!(
            h("com.apple.TextEdit", "New", &a),
            h("com.apple.TextEdit", "Open", &a)
        );
        assert_ne!(
            h("com.apple.TextEdit", "New", &a),
            h("com.apple.TextEdit", "New", &b)
        );
        assert_eq!(h("com.apple.TextEdit", "New", &a).len(), 16);
    }
}
