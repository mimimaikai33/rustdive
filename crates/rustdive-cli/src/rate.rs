//! `rustdive rate` — how many presses per minute this tool actually delivers.
//!
//! `bench` answers a different question: is the verdict right, and how often. It
//! runs the direct path, presses at most once per run unless told twice, and
//! treats a repeat as a state change worth warning about. That is what an
//! accuracy harness has to do.
//!
//! A rate is the other axis. It repeats the same step — goal, resolve, press,
//! verify — on one reversible target and reports what one step costs, split by
//! stage, and how many steps fit into a minute. Two numbers follow from that, and
//! they are not the same number: *press only* is what the action itself costs,
//! *press + verified* is what a caller waits for, because nothing is done until
//! the verdict is in. The full cycle from a goal is a third figure and the honest
//! one for somebody who starts at a sentence.
//!
//! Three decisions shape the file:
//!
//!   * **It measures through the service.** The service is the path a product
//!     uses: it holds the connections, the cache and the tree generations. A rate
//!     measured on the direct path would describe a path nobody runs.
//!   * **`--cold` is the control.** It sends the same press without the tree
//!     generation, so the service has to walk the tree again — the behaviour from
//!     before the snapshot cache. Without a control in the same build, "before"
//!     is a number from memory, and a number from memory is not a measurement.
//!   * **A rate is only a rate if the action happened.** Without `--confirm`
//!     nothing is pressed and nothing is reported as a rate; with `--no-act` only
//!     the resolve stage runs. A cycle that never pressed would otherwise look
//!     like the fastest one in the table.
//!
//! What it deliberately does not do: decide what a safe target is. That is the
//! gate's job, and the gate is asked before the first press — a target it would
//! only preview is refused here too. Repeating a press is still repeating it:
//! whoever names "New Window" and five runs opens five windows. That is why the
//! command demands `--confirm` for the second press onwards exactly as for the
//! first.

use std::time::Instant;

use serde_json::{Value, json};

use crate::serve;

/// How one press cycle splits up, all in milliseconds.
///
/// The four numbers come from different places on purpose: `resolve_ms` and
/// `press_ms` are what the caller waited (socket included), `act_ms` and
/// `verify_ms` are what the service measured inside. A caller that only had the
/// second pair would not know about the round trip, and a tool that only had the
/// first would not be able to say whether the press or the check was the cost.
#[derive(Debug, Default, Clone, Copy)]
struct Cycle {
    resolve_ms: f64,
    press_ms: f64,
    act_ms: f64,
    verify_ms: f64,
    /// Trees the verdict read.
    walks: usize,
    /// Probes the verdict ran.
    probes: usize,
    /// Time the probes cost.
    probe_ms: f64,
    /// Was the result green?
    green: bool,
    /// The ceiling stopped the click fallback, so a red here is unproven rather
    /// than observed. Counted apart from a plain red: the two mean different
    /// things about the app.
    cut: bool,
}

impl Cycle {
    /// What a caller waits from a goal to a verdict.
    fn total_ms(&self) -> f64 {
        self.resolve_ms + self.press_ms
    }
}

/// What to measure, as given on the command line.
pub struct Settings {
    pub runs: usize,
    /// Press at all. Without it this is a dry run that reports no rate.
    pub confirm: bool,
    /// Resolve only: the control that shows how much of a cycle is the action.
    pub no_act: bool,
    /// Do not quote the tree generation back, so the press walks the tree again.
    pub cold: bool,
    /// Ask the app for its full tree first (WebKit wants one switch, Chromium
    /// the other). Same purpose as `dump --a11y`: an app that builds its tree
    /// only on request answers with its chrome otherwise.
    pub a11y: bool,
    pub json: bool,
}

/// The percentile definition of `bench` and `latency`: sort, round the index,
/// clamp.
///
/// Copied and not shared, because `bench` is the accuracy harness and is left
/// alone; the definition has to stay the same all the same, or two numbers in
/// one tool cannot be compared. The test below pins it.
#[derive(Debug, Clone, Copy)]
struct Stats {
    n: usize,
    p50: f64,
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
        Some(Stats {
            n,
            p50: at(0.50),
            p95: at(0.95),
            max: v[n - 1],
        })
    }
}

/// How many cycles of this length fit into a minute.
///
/// `None` and not infinity: a stage that did not run has no rate, and "inf" in a
/// table looks like a number somebody could quote.
fn per_minute(ms: f64) -> Option<f64> {
    if ms > 0.0 { Some(60_000.0 / ms) } else { None }
}

/// One stage row, or a dash when the stage never ran.
fn row(name: &str, values: &[f64]) {
    match Stats::of(values.to_vec()) {
        Some(s) => {
            let places = if s.max < 1.0 { 3 } else { 1 };
            println!(
                "{name:<14} {:>4} {:>10.prec$} {:>10.prec$} {:>10.prec$}",
                s.n,
                s.p50,
                s.p95,
                s.max,
                prec = places
            );
        }
        None => println!("{name:<14} {:>4} {:>10} {:>10} {:>10}", 0, "—", "—", "—"),
    }
}

/// A rate line, or the reason there is none.
fn rate_line(name: &str, stats: Option<Stats>, what: &str) {
    match stats.and_then(|s| per_minute(s.p50).map(|r| (s, r))) {
        Some((s, rate)) => println!(
            "  {name:<20} {rate:>9.1} / min   ({:.1} ms p50, {:.1} ms p95)",
            s.p50, s.p95
        ),
        None => println!("  {name:<20} {:>9}   ({what})", "—"),
    }
}

pub fn run(pid: i32, goal: &str, settings: &Settings) -> bool {
    if goal.trim().is_empty() {
        eprintln!("Usage: rustdive rate --pid P \"what should happen\" [--runs 5] [--confirm]");
        eprintln!("       [--no-act] [--cold] [--a11y] [--json]");
        return false;
    }
    if settings.runs == 0 {
        eprintln!("--runs 0 measures nothing. At least one run.");
        return false;
    }

    // The service, because it is the path the product takes: connections, cache
    // and tree generations live there. A rate from the direct path would describe
    // a path nobody runs.
    let Some(status) = serve::status() else {
        eprintln!("No service on {}", serve::socket_path().display());
        eprintln!("The rate is measured through it: it holds the app connections,");
        eprintln!("the cache and the tree generations. Start it first:");
        eprintln!("    rustdive serve");
        return false;
    };
    let version = status
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string();

    if settings.a11y {
        // Two switches, both set: which engine an app uses is not something the
        // caller should have to know, and setting the wrong one is harmless.
        let webkit = rustdive_mac::ax::enable_enhanced_ui(pid);
        let manual = rustdive_mac::ax::enable_manual_accessibility(pid);
        println!("A11y     enhanced {webkit} · manual {manual} (the app builds its tree itself)");
    }

    if serve::brake_is_set() {
        eprintln!("Stopped — the brake is set, nothing is measured. `rustdive stop --clear`.");
        return false;
    }

    // Warm-up, not counted. The first access to an app builds the connection and
    // the attribute caches; whoever counts it measures the cold start and calls
    // it a rate.
    let warm = serve::request(&json!({"op": "resolve", "pid": pid, "goal": goal}));
    let Some(warm) = warm else {
        eprintln!("The service did not answer.");
        return false;
    };
    if warm.get("ok").and_then(Value::as_bool) != Some(true) {
        eprintln!(
            "The service refused: {}",
            warm.get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        );
        return false;
    }
    let target = warm.get("target").filter(|t| !t.is_null()).cloned();
    let Some(target) = target else {
        println!("Goal not found: {goal:?}");
        // The reason as data, the sentence here: the service hands out the
        // decision, every caller words it.
        match warm
            .get("miss")
            .and_then(|m| m.get("kind"))
            .and_then(Value::as_str)
        {
            Some("insecure") => println!(
                "Path 2 was unsure (margin {:.3}) — too close to act.",
                warm["miss"]["margin"].as_f64().unwrap_or(0.0)
            ),
            Some("unavailable") => println!(
                "Path 2 not available: {}",
                warm["miss"]["error"].as_str().unwrap_or("unknown")
            ),
            Some("nothing") => println!("Path 2 returned no candidate."),
            _ => println!("Path 2 was not asked."),
        }
        return false;
    };

    let id = target.get("id").and_then(Value::as_u64).unwrap_or(0);
    let role = target.get("role").and_then(Value::as_str).unwrap_or("");
    let label = target.get("label").and_then(Value::as_str).unwrap_or("");
    let decision = target
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("ask");
    let risk = target.get("risk").and_then(Value::as_str).unwrap_or("");
    let enabled = target.get("enabled").and_then(Value::as_bool);

    // The gate, before the first press and therefore before any rate. The same
    // rule as `run` and `press`: what the gate would only preview is not measured
    // either.
    if decision == "preview" || decision == "ask" || enabled == Some(false) {
        eprintln!("Gate: the target is {decision} ({risk}) — nothing pressed, no rate.");
        if enabled == Some(false) {
            eprintln!("The item is disabled: AXPress would acknowledge and do nothing.");
        }
        return false;
    }

    let mut cycles: Vec<Cycle> = Vec::new();
    let mut misses = 0usize;
    let mut other_targets = 0usize;
    let mut refusals = 0usize;

    for i in 0..settings.runs {
        if serve::brake_is_set() {
            eprintln!(
                "Stopped after {i} of {} runs — nothing pressed.",
                settings.runs
            );
            return false;
        }

        let t0 = Instant::now();
        let answer = serve::request(&json!({"op": "resolve", "pid": pid, "goal": goal}));
        let resolve_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let Some(answer) = answer else {
            eprintln!("The service did not answer run {} — stopping.", i + 1);
            return false;
        };
        if answer.get("ok").and_then(Value::as_bool) != Some(true) {
            eprintln!(
                "The service refused run {}: {}",
                i + 1,
                answer
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            );
            return false;
        }
        let Some(found) = answer.get("target").filter(|t| !t.is_null()) else {
            // Not an abort: a goal that a state change made unfindable is a
            // finding about the run, and it belongs in the denominator.
            misses += 1;
            continue;
        };
        let this = found.get("id").and_then(Value::as_u64).unwrap_or(0);
        if this != id {
            other_targets += 1;
        }

        let mut cycle = Cycle {
            resolve_ms,
            ..Cycle::default()
        };

        if !settings.no_act {
            if !settings.confirm {
                // Without --confirm nothing is pressed, so there is no cycle to
                // report. The first refusal ends the run.
                break;
            }
            let generation = if settings.cold {
                None
            } else {
                answer.get("gen").and_then(Value::as_u64)
            };
            let mut request = json!({
                "op": "press", "pid": pid, "id": this, "confirm": true
            });
            if let Some(generation) = generation {
                request["gen"] = json!(generation);
            }

            let t1 = Instant::now();
            let done = serve::request(&request);
            cycle.press_ms = t1.elapsed().as_secs_f64() * 1000.0;
            let Some(done) = done else {
                eprintln!("The press in run {} was not answered — stopping.", i + 1);
                return false;
            };
            if let Some(err) = done.get("error").and_then(Value::as_str) {
                // A refused press was not a press. Counted and reported, not
                // averaged in as if it had been fast.
                refusals += 1;
                eprintln!("Run {}: {err}", i + 1);
                continue;
            }
            // The service's own numbers, not subtractive guesses: a caller that
            // computed `press - act` would count the socket and the probe as
            // verification and report a verifier that is slower than it is.
            cycle.act_ms = done["act_ms"].as_f64().unwrap_or(0.0);
            cycle.verify_ms = done["verify_read_ms"].as_f64().unwrap_or(0.0)
                + done["verify_waited_ms"].as_f64().unwrap_or(0.0);
            cycle.walks = done["verify_walks"].as_u64().unwrap_or(0) as usize;
            cycle.probes = done["verify_probes"].as_u64().unwrap_or(0) as usize;
            cycle.probe_ms = done["verify_probe_ms"].as_f64().unwrap_or(0.0);
            cycle.green = done["green"].as_bool().unwrap_or(false);
            cycle.cut = done.get("cut").is_some_and(|v| !v.is_null());
        }

        cycles.push(cycle);
    }

    // ---- The report
    let green = cycles.iter().filter(|c| c.green).count();
    let pressed = cycles.iter().filter(|c| c.press_ms > 0.0).count();
    let cut = cycles.iter().filter(|c| c.cut).count();

    if settings.json {
        let of = |f: &dyn Fn(&Cycle) -> f64| -> Option<Stats> {
            Stats::of(cycles.iter().map(f).collect())
        };
        let stats = |s: Option<Stats>| -> Value {
            match s {
                Some(s) => json!({"n": s.n, "p50": s.p50, "p95": s.p95, "max": s.max}),
                None => Value::Null,
            }
        };
        let resolve = of(&|c| c.resolve_ms);
        let press = of(&|c| c.press_ms);
        let act = of(&|c| c.act_ms);
        let verify = of(&|c| c.verify_ms);
        let total = of(&|c| c.total_ms());
        let minute = |s: Option<Stats>| -> Value {
            match s.and_then(|s| per_minute(s.p50)) {
                Some(r) => json!(r),
                None => Value::Null,
            }
        };
        println!(
            "{}",
            json!({
                "ok": !cycles.is_empty(),
                "pid": pid,
                "goal": goal,
                "service": version,
                "target": {"id": id, "role": role, "label": label, "risk": risk},
                "mode": {
                    "press": settings.confirm && !settings.no_act,
                    "generation": !settings.cold && !settings.no_act,
                    "settle_ms": 180,
                },
                "runs": settings.runs,
                "cycles": cycles.len(),
                "green": green,
                "misses": misses,
                "refusals": refusals,
                "other_targets": other_targets,
                "ms": {
                    "resolve": stats(resolve),
                    "press": stats(press),
                    "act": stats(act),
                    "verify": stats(verify),
                    "cycle": stats(total),
                },
                "per_minute": {
                    "press_only": minute(act),
                    "press_verified": minute(press),
                    "goal_verified": minute(total),
                },
                "verdict": {
                    "walks": stats(Stats::of(cycles.iter().map(|c| c.walks as f64).collect())),
                    "probes": stats(Stats::of(cycles.iter().map(|c| c.probes as f64).collect())),
                    "probe_ms": stats(Stats::of(cycles.iter().map(|c| c.probe_ms).collect())),
                },
            })
        );
        return !cycles.is_empty();
    }

    println!("Target   {role} {label:?} · id {id} · {risk} → {decision}");
    // The mode is the measurement setup and therefore part of the output: a rate
    // whose press skipped the walk is not comparable with one that paid for it.
    let mode = if settings.no_act {
        "resolve only (--no-act)"
    } else if !settings.confirm {
        "dry run (no --confirm)"
    } else if settings.cold {
        "press without generation (--cold: the press walks the tree again)"
    } else {
        "press with tree generation"
    };
    println!("Mode     {mode} · service {version} · settle 180 ms");
    println!(
        "Runs     {} asked · {} cycles · {} green{}",
        settings.runs,
        cycles.len(),
        green,
        if misses + refusals > 0 {
            format!(" · {misses} without a target · {refusals} refused")
        } else {
            String::new()
        }
    );
    if cut > 0 {
        // A cut red is not an observed no-op: the ceiling never let the click
        // out. Whoever reads the rate has to know how many of the reds are that.
        println!(
            "         {cut} of {} cycles: the ceiling cut the click fallback (red, unproven)",
            cycles.len()
        );
    }
    if other_targets > 0 {
        println!(
            "         {other_targets} of {} cycles resolved to a different node — the goal is not stable",
            cycles.len()
        );
    }
    if !settings.confirm && !settings.no_act {
        println!();
        println!("Nothing pressed: without --confirm this is a dry run and there is no rate.");
        println!(
            "The target above is what --confirm would press {}.",
            settings.runs
        );
        return true;
    }
    println!();

    println!(
        "{:<14} {:>4} {:>10} {:>10} {:>10}",
        "Stage", "n", "p50", "p95", "max"
    );
    row(
        "resolve",
        &cycles.iter().map(|c| c.resolve_ms).collect::<Vec<_>>(),
    );
    if settings.no_act {
        println!();
        println!("Nothing pressed (--no-act): resolve only, so there is no click rate.");
        println!("This is the control: it shows what naming a target costs on its own.");
        return !cycles.is_empty();
    }
    row(
        "press",
        &cycles.iter().map(|c| c.press_ms).collect::<Vec<_>>(),
    );
    row(
        "  of it act",
        &cycles.iter().map(|c| c.act_ms).collect::<Vec<_>>(),
    );
    row(
        "  of it verify",
        &cycles.iter().map(|c| c.verify_ms).collect::<Vec<_>>(),
    );
    row(
        "cycle",
        &cycles.iter().map(|c| c.total_ms()).collect::<Vec<_>>(),
    );
    println!("  all numbers in ms · press = round trip, act = the AX action, verify = the check");

    let act = Stats::of(cycles.iter().map(|c| c.act_ms).collect());
    let press = Stats::of(cycles.iter().map(|c| c.press_ms).collect());
    let total = Stats::of(cycles.iter().map(|c| c.total_ms()).collect());
    let walks = Stats::of(cycles.iter().map(|c| c.walks as f64).collect());
    let probes = Stats::of(cycles.iter().map(|c| c.probes as f64).collect());
    let probe_ms = Stats::of(cycles.iter().map(|c| c.probe_ms).collect());

    println!();
    println!("Clicks per minute");
    rate_line("press only", act, "no press in this run");
    rate_line(
        "press + verified",
        press,
        if pressed == 0 {
            "no press in this run"
        } else {
            ""
        },
    );
    rate_line("goal → verified", total, "no cycle in this run");

    if let (Some(w), Some(p), Some(pm)) = (walks, probes, probe_ms) {
        println!();
        println!(
            "Verdict  {:.1} tree(s) read · {:.1} probe(s) · {:.1} ms probing per press",
            w.p50, p.p50, pm.p50
        );
    }
    if let (Some(s), true) = (total, pressed > 0) {
        println!(
            "Of one cycle: resolve {:.0}%, act {:.0}%, verify {:.0}%",
            share(
                cycles.iter().map(|c| c.resolve_ms).sum(),
                s.p50 * cycles.len() as f64
            ),
            share(
                cycles.iter().map(|c| c.act_ms).sum(),
                s.p50 * cycles.len() as f64
            ),
            share(
                cycles.iter().map(|c| c.verify_ms).sum(),
                s.p50 * cycles.len() as f64
            ),
        );
    }

    !cycles.is_empty()
}

/// A part as a percentage of the whole, without dividing by zero.
fn share(part: f64, whole: f64) -> f64 {
    if whole <= 0.0 {
        return 0.0;
    }
    part / whole * 100.0
}

#[cfg(test)]
mod tests {
    use super::{Cycle, Stats, per_minute, share};

    fn cycle(resolve: f64, press: f64) -> Cycle {
        Cycle {
            resolve_ms: resolve,
            press_ms: press,
            ..Cycle::default()
        }
    }

    /// The definition comes from `bench`: rounded index, clamped. One value is
    /// every percentile, which is what makes a small `--runs` honest instead of
    /// invented.
    #[test]
    fn one_value_is_every_percentile() {
        let s = Stats::of(vec![4.0]).expect("one value");
        assert_eq!((s.n, s.p50, s.p95, s.max), (1, 4.0, 4.0, 4.0));
    }

    /// Sorted first, so the caller may hand in the runs in any order.
    #[test]
    fn percentiles_need_the_sample_sorted_first() {
        let s = Stats::of(vec![9.0, 1.0, 5.0, 3.0, 7.0]).expect("five values");
        assert_eq!(s.p50, 5.0);
        assert_eq!(s.max, 9.0);
        assert!(s.p95 >= s.p50);
        // round((5-1) * 0.95) = 4 → the largest value, not a clamped guess
        assert_eq!(s.p95, 9.0);
    }

    #[test]
    fn no_sample_has_no_number() {
        assert!(Stats::of(Vec::new()).is_none());
    }

    /// A minute of presses, and no number at all when nothing was pressed: `inf`
    /// would be quoted as a result.
    #[test]
    fn a_rate_needs_a_positive_length() {
        assert_eq!(per_minute(0.2), Some(300_000.0));
        assert_eq!(per_minute(1000.0), Some(60.0));
        assert_eq!(per_minute(0.0), None);
        assert_eq!(per_minute(-1.0), None);
    }

    /// The cycle is what a caller waits: resolve plus press. Counting only one of
    /// them would publish a rate for half a step.
    #[test]
    fn the_cycle_is_both_round_trips() {
        assert_eq!(cycle(10.0, 90.0).total_ms(), 100.0);
    }

    #[test]
    fn a_share_of_nothing_is_zero_and_not_nan() {
        assert_eq!(share(5.0, 0.0), 0.0);
        assert_eq!(share(50.0, 200.0), 25.0);
    }
}
