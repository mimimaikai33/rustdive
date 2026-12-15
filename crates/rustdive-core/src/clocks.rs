//! Six clocks per action, as durations — and the verdict that turns them into a lock.
//!
//! Freefall measures six phases per action (`src/freefall/clock.py`) and prints
//! them as a table (`freefall replay`, `brain/loop.py::timing_table`). That is
//! half the chain: it shows how long something took and decides nothing. A run
//! only counts as finished here once it (a) reproduces the recorded effect and
//! (b) is not slower. This module delivers (b): durations, shares, one JSONL line
//! per action and a named verdict against a budget declared beforehand.
//!
//! Four decisions that explain the rest:
//!
//! 1. **Durations, no timestamps.** Freefall stores marks (seconds since session
//!    start) and computes from them. We store the difference in microseconds: it
//!    can be added without the generator's clock and survives the end of its
//!    process. A number that can only be read with its generator's zero point is
//!    not a measurement but a reference.
//! 2. **A budget is not guessed, it is declared.** [`Budget`] deliberately has no
//!    `Default`. The budget comes from the path the run registered *beforehand*,
//!    not from the path the measurement shows afterwards — otherwise every
//!    overrun would be explained away in hindsight ("that was the VLM path").
//! 3. **`sum_us` is not the TTFA.** Freefall defines its total time as
//!    `frame_t -> dispatched_t`; `app_response` and `feedback` lie behind that
//!    and do not count there. [`Clocks::to_dispatch_us`] maps exactly this
//!    prefix, so that two tables are comparable at all. One place deviates and
//!    has to be known when comparing: Freefall's `inference` ends at the first
//!    token, their `line` row runs to the end of the command and sits in none of
//!    their six values. Our `inference_us` covers the whole model stage (first
//!    answer to command line finished), so `inference + line` there. Whoever lays
//!    the columns side by side has to add these two — otherwise our value looks
//!    larger than it is.
//! 4. **One phase is not ours.** `app_response_us` is the time a foreign app
//!    needs to draw. Its budget is deliberately wide and is reported, not
//!    optimized. A tight budget on a quantity one cannot influence produces false
//!    alarms, and a gate that fires wrongly often gets switched off — and then it
//!    is gone.
//!
//! Two gates, two jobs, do not confuse them: the three `Budget` constants catch a
//! **path change** (the tiny path has secretly become the VLM path).
//! [`Budget::from_records`] catches a **regression** against the recorded run. A
//! budget that sits exactly on the upper bound of its own path cannot fire by
//! nature — that is not a bug but the difference between a plausibility gate and
//! a regression gate.
//!
//! The JSONL line is written by hand instead of derived via `serde`: it is
//! produced on the hot path (one per action), and a derivation would be the only
//! place where a field name could wander unnoticed. The field order is fixed so
//! that `diff` of two runs stays readable line by line; `diff` is the step
//! between `record` and `gate`. `serde_json` checks in the test that the line is
//! valid JSON — the same role that the JSON Schema in `protocol/` plays in
//! Freefall for every implementation.

use std::fmt::Write as _;

use crate::gate::Decision;

/// The six phases of an action, in the order they happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    /// Read the latest state (for us: AX nodes, no image).
    Observation,
    /// Get the request on its way. In process, so close to zero.
    Transport,
    /// Model stage: first answer to command line finished. Without a model call,
    /// only the decision time of the gate.
    Inference,
    /// Post the event, including the gate and the risk decision.
    Dispatch,
    /// The foreign app has reacted visibly.
    AppResponse,
    /// New state read, postcondition checked.
    Feedback,
}

impl Phase {
    /// All six, in the order of the flow.
    pub const ALL: [Phase; 6] = [
        Phase::Observation,
        Phase::Transport,
        Phase::Inference,
        Phase::Dispatch,
        Phase::AppResponse,
        Phase::Feedback,
    ];

    pub const fn index(self) -> usize {
        match self {
            Phase::Observation => 0,
            Phase::Transport => 1,
            Phase::Inference => 2,
            Phase::Dispatch => 3,
            Phase::AppResponse => 4,
            Phase::Feedback => 5,
        }
    }

    /// The name under which a finding is reported. Stable, ASCII, greppable.
    ///
    /// A finding without a name is a silent value; that is why this name stands
    /// both in the verdict and in the JSONL line.
    pub const fn name(self) -> &'static str {
        match self {
            Phase::Observation => "observation",
            Phase::Transport => "transport",
            Phase::Inference => "inference",
            Phase::Dispatch => "dispatch",
            Phase::AppResponse => "app-response",
            Phase::Feedback => "feedback",
        }
    }

    /// Short form for the table. The same abbreviations as in Freefall's `replay`
    /// (obs, net, inf, disp, app, fb), so that two tables are readable side by
    /// side without anybody having to rethink a column.
    pub const fn short(self) -> &'static str {
        match self {
            Phase::Observation => "obs",
            Phase::Transport => "net",
            Phase::Inference => "inf",
            Phase::Dispatch => "disp",
            Phase::AppResponse => "app",
            Phase::Feedback => "fb",
        }
    }
}

/// The six durations of one action, in microseconds.
///
/// `u64` and not seconds, because the phases in question lie between 200 us and
/// 1 s; in milliseconds the macro path would be 0 throughout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Clocks {
    pub observation_us: u64,
    pub transport_us: u64,
    pub inference_us: u64,
    pub dispatch_us: u64,
    pub app_response_us: u64,
    pub feedback_us: u64,
}

impl Clocks {
    /// All six at zero. A fully zeroed set is a valid set: it arises when an
    /// action touched nothing in a dry run.
    pub const ZERO: Clocks = Clocks {
        observation_us: 0,
        transport_us: 0,
        inference_us: 0,
        dispatch_us: 0,
        app_response_us: 0,
        feedback_us: 0,
    };

    pub const fn get(&self, phase: Phase) -> u64 {
        match phase {
            Phase::Observation => self.observation_us,
            Phase::Transport => self.transport_us,
            Phase::Inference => self.inference_us,
            Phase::Dispatch => self.dispatch_us,
            Phase::AppResponse => self.app_response_us,
            Phase::Feedback => self.feedback_us,
        }
    }

    /// The whole loop: observation to feedback.
    ///
    /// Not the number a foreign system is compared against — that is what
    /// [`Clocks::to_dispatch_us`] is for. This sum answers the other question:
    /// how much time the run bound in total.
    pub const fn sum_us(&self) -> u64 {
        self.observation_us
            + self.transport_us
            + self.inference_us
            + self.dispatch_us
            + self.app_response_us
            + self.feedback_us
    }

    /// The prefix that counts as response time: until the event is with the
    /// system. Corresponds to Freefall's `total` (`frame_t -> dispatched_t`).
    ///
    /// `app_response` and `feedback` are missing here on purpose: they measure
    /// whether the effect occurred, not how fast the reaction was. Whoever counts
    /// them measures a different quantity and gives it the same name.
    pub const fn to_dispatch_us(&self) -> u64 {
        self.observation_us + self.transport_us + self.inference_us + self.dispatch_us
    }

    /// Share of a phase in percent, as floating point.
    ///
    /// An empty set gives 0.0 and not `NaN`: the sum is zero then, and a division
    /// by zero is not a special case to be left to the caller here.
    pub fn share(&self, phase: Phase) -> f64 {
        let total = self.sum_us();
        if total == 0 {
            return 0.0;
        }
        self.get(phase) as f64 * 100.0 / total as f64
    }

    /// Shares as whole percent that add up to 100 **exactly**.
    ///
    /// Rounded shares that come to 101 are not a cosmetic flaw: they are proof
    /// that the display is not the measurement. So the distribution here uses the
    /// remainder method (largest remainders first, lower index on a tie), purely
    /// in integers, without floating point.
    pub fn shares_whole(&self) -> [u8; 6] {
        let total = self.sum_us();
        let mut out = [0u8; 6];
        if total == 0 {
            return out;
        }
        let total = u128::from(total);
        let mut rest = [0u128; 6];
        let mut given: u32 = 0;
        for (i, phase) in Phase::ALL.iter().enumerate() {
            let scaled = u128::from(self.get(*phase)) * 100;
            out[i] = (scaled / total) as u8;
            rest[i] = scaled % total;
            given += u32::from(out[i]);
        }
        let mut order = [0usize, 1, 2, 3, 4, 5];
        order.sort_by(|a, b| rest[*b].cmp(&rest[*a]).then(a.cmp(b)));
        for i in order.iter().take(100u32.saturating_sub(given) as usize) {
            out[*i] = out[*i].saturating_add(1);
        }
        out
    }

    /// Verdict against a declared budget. An overrun is a finding with a name,
    /// not a silent value.
    pub fn verdict(&self, budget: &Budget) -> Verdict {
        let mut findings = Vec::new();
        for phase in Phase::ALL {
            let actual_us = self.get(phase);
            let budget_us = budget.get(phase);
            // A tie is within budget. A budget is a limit, not a target; whoever
            // writes `>=` reports every measurement that hits the limit exactly,
            // and that is arbitrary.
            if actual_us > budget_us {
                findings.push(Finding {
                    phase,
                    budget_us,
                    actual_us,
                });
            }
        }
        Verdict { findings }
    }
}

/// A declared budget per phase, in microseconds.
///
/// No `Default`, on purpose: a budget one does not have to write down is not
/// chosen but inherited — and then nobody knows what was measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub observation_us: u64,
    pub transport_us: u64,
    pub inference_us: u64,
    pub dispatch_us: u64,
    pub app_response_us: u64,
    pub feedback_us: u64,
}

impl Budget {
    /// Path without a model call: a macro hit or the AX heuristic.
    ///
    /// `dispatch_us` is not chosen freely: `InputSink::cancel` promises in
    /// `seam.rs` to take effect in under 10 ms. If sending alone already costs
    /// more than half of that, the promise no longer holds.
    pub const LOCAL: Budget = Budget {
        observation_us: 10_000,
        transport_us: 2_000,
        inference_us: 200,
        dispatch_us: 5_000,
        app_response_us: 120_000,
        feedback_us: 20_000,
    };

    /// Tiny-LM path.
    pub const TINY: Budget = Budget {
        inference_us: 300_000,
        ..Budget::LOCAL
    };

    /// VLM path.
    pub const VLM: Budget = Budget {
        inference_us: 1_200_000,
        ..Budget::LOCAL
    };

    pub const fn get(&self, phase: Phase) -> u64 {
        match phase {
            Phase::Observation => self.observation_us,
            Phase::Transport => self.transport_us,
            Phase::Inference => self.inference_us,
            Phase::Dispatch => self.dispatch_us,
            Phase::AppResponse => self.app_response_us,
            Phase::Feedback => self.feedback_us,
        }
    }

    /// Budget from recorded runs: p95 per phase plus a markup.
    ///
    /// That is the regression gate of the chain `profile -> record -> diff ->
    /// bench -> gate`: the next run must not be slower than the recorded one,
    /// plus a named tolerance. `slack_permille` is the tolerance in permille (100
    /// = ten percent).
    ///
    /// Method: nearest-rank p95, that is the smallest recorded value below which
    /// at least 95 percent of the runs lie. With fewer than 20 runs this value
    /// *is* the maximum — that is not a property of the method but a property of
    /// the sample, and that is why it stands here and not in the reader's head.
    ///
    /// `None` for an empty recording: no budget can be derived from zero
    /// measurements, and a budget of zero would report every action as a finding.
    pub fn from_records(runs: &[Clocks], slack_permille: u32) -> Option<Budget> {
        if runs.is_empty() {
            return None;
        }
        let pick = |f: fn(&Clocks) -> u64| -> u64 {
            let mut values: Vec<u64> = runs.iter().map(f).collect();
            values.sort_unstable();
            let rank = (95 * values.len()).div_ceil(100);
            let base = values[rank.saturating_sub(1)];
            let slack = 1000 + u64::from(slack_permille);
            (u128::from(base) * u128::from(slack) / 1000) as u64
        };
        Some(Budget {
            observation_us: pick(|c| c.observation_us),
            transport_us: pick(|c| c.transport_us),
            inference_us: pick(|c| c.inference_us),
            dispatch_us: pick(|c| c.dispatch_us),
            app_response_us: pick(|c| c.app_response_us),
            feedback_us: pick(|c| c.feedback_us),
        })
    }
}

/// A phase that has overrun its budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding {
    pub phase: Phase,
    pub budget_us: u64,
    pub actual_us: u64,
}

impl Finding {
    /// Only built for actual overruns, so the difference needs no sign check.
    pub const fn overrun_us(&self) -> u64 {
        self.actual_us - self.budget_us
    }

    /// The sentence a human reads. Contains the name of the phase, the measured
    /// value, the budget and the difference — four numbers, so nobody has to work
    /// out whether it was close.
    pub fn describe(&self) -> String {
        format!(
            "{}: {} us > {} us (over by {} us)",
            self.phase.name(),
            self.actual_us,
            self.budget_us,
            self.overrun_us()
        )
    }
}

/// The verdict on a set of durations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Verdict {
    findings: Vec<Finding>,
}

impl Verdict {
    pub fn is_ok(&self) -> bool {
        self.findings.is_empty()
    }

    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// The names of the overrun phases, in the order of the flow.
    pub fn names(&self) -> Vec<&'static str> {
        self.findings.iter().map(|f| f.phase.name()).collect()
    }

    /// One sentence for the display. Empty does not mean "good" but "no finding"
    /// — the difference lives in the caller, not here.
    pub fn summary(&self) -> String {
        if self.findings.is_empty() {
            return "within budget".to_string();
        }
        self.findings
            .iter()
            .map(Finding::describe)
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// What came out of the action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Postcondition met.
    Ok,
    /// Postcondition violated. A finding, not a crash.
    Failed,
    /// Aborted, for instance by the human via the kill switch.
    Aborted,
}

impl Outcome {
    pub const fn tag(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Failed => "fehlgeschlagen",
            Outcome::Aborted => "abgebrochen",
        }
    }
}

/// An action as it goes into the recording.
///
/// Borrowed instead of owned: the line is written and forgotten, and a copy per
/// action would be noise in the memory profile of a tool that starts with 8.9 MB
/// RSS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    pub action: &'a str,
    pub target: &'a str,
    /// The decision of the gate, not its text: a new variant there breaks the
    /// translation here instead of silently writing an unknown string into the
    /// recording.
    pub decision: Decision,
    pub clocks: Clocks,
    pub outcome: Outcome,
}

impl Record<'_> {
    /// One JSONL line, without a line break — the caller sets that.
    ///
    /// Besides the six durations it also carries the budget and the verdict. That
    /// is deliberate: only so can a third party run the gate over the recording
    /// again without knowing our constants. A recording that can only be checked
    /// with its generator's code is a log.
    pub fn to_jsonl(&self, budget: &Budget) -> String {
        let verdict = self.clocks.verdict(budget);
        let mut s = String::with_capacity(320);

        s.push_str("{\"v\":1,\"action\":");
        push_json_str(&mut s, self.action);
        s.push_str(",\"target\":");
        push_json_str(&mut s, self.target);
        s.push_str(",\"decision\":");
        push_json_str(&mut s, self.decision.tag());

        // Fixed order, see the module head: `diff` between two runs should stay
        // readable line by line.
        for phase in Phase::ALL {
            let _ = write!(s, ",\"{}_us\":{}", phase.short(), self.clocks.get(phase));
        }
        let _ = write!(s, ",\"sum_us\":{}", self.clocks.sum_us());
        let _ = write!(s, ",\"to_dispatch_us\":{}", self.clocks.to_dispatch_us());

        s.push_str(",\"outcome\":");
        push_json_str(&mut s, self.outcome.tag());

        s.push_str(",\"budget\":");
        push_json_str(&mut s, if verdict.is_ok() { "ok" } else { "over-budget" });

        s.push_str(",\"findings\":[");
        for (i, name) in verdict.names().iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            push_json_str(&mut s, name);
        }
        s.push(']');

        s.push_str(",\"budget_us\":{");
        for (i, phase) in Phase::ALL.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "\"{}\":{}", phase.short(), budget.get(*phase));
        }
        s.push_str("}}");
        s
    }
}

/// Writes a string as an escaped JSON string.
///
/// Written by hand does not mean naive: an AX label is text from a foreign app
/// and contains quotation marks, backslashes and line breaks. A line that breaks
/// on that does not stand out — it is simply one line fewer, and the recording is
/// quietly shorter.
fn push_json_str(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Everything below 0x20 is not allowed in JSON, and certainly not raw.
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> Budget {
        Budget::LOCAL
    }

    fn sample() -> Clocks {
        Clocks {
            observation_us: 3_000,
            transport_us: 200,
            inference_us: 0,
            dispatch_us: 1_800,
            app_response_us: 25_000,
            feedback_us: 4_000,
        }
    }

    fn record() -> Record<'static> {
        Record {
            action: "click",
            target: "AXButton#4711",
            decision: Decision::Allow,
            clocks: sample(),
            outcome: Outcome::Ok,
        }
    }

    #[test]
    fn the_sum_is_the_sum_of_the_six() {
        let c = sample();
        assert_eq!(c.sum_us(), (3_000 + 200) + 1_800 + 25_000 + 4_000);
        assert_eq!(c.sum_us(), 34_000);
    }

    #[test]
    fn shares_add_up_to_a_hundred() {
        let c = sample();
        let total: f64 = Phase::ALL.iter().map(|p| c.share(*p)).sum();
        assert!(
            (total - 100.0).abs() < 1e-6,
            "shares add up to {total}, not to 100"
        );
    }

    #[test]
    fn whole_shares_add_up_to_exactly_a_hundred() {
        // Three equal phases: 33.33 percent each add up to 99 as rounded
        // numbers. The remainder method has to hand out the missing unit exactly
        // once.
        let c = Clocks {
            observation_us: 1,
            transport_us: 1,
            inference_us: 1,
            ..Clocks::ZERO
        };
        let whole = c.shares_whole();
        assert_eq!(whole.iter().map(|v| u32::from(*v)).sum::<u32>(), 100);
        assert_eq!(whole, [34, 33, 33, 0, 0, 0]);

        // And with unequal values that give no round percentages.
        let c = sample();
        let whole = c.shares_whole();
        assert_eq!(whole.iter().map(|v| u32::from(*v)).sum::<u32>(), 100);
    }

    #[test]
    fn zero_values_cause_no_division_by_zero() {
        let c = Clocks::ZERO;
        assert_eq!(c.sum_us(), 0);
        assert_eq!(c.share(Phase::Observation), 0.0);
        assert!(!c.share(Phase::Feedback).is_nan());
        assert!(!c.share(Phase::Inference).is_infinite());
        assert_eq!(c.shares_whole(), [0; 6]);
        assert!(c.verdict(&local()).is_ok(), "zero is within budget");
    }

    #[test]
    fn an_overrun_is_reported_with_its_name() {
        let c = Clocks {
            dispatch_us: 9_000,
            ..Clocks::ZERO
        };
        let v = c.verdict(&local());
        assert!(!v.is_ok());
        assert_eq!(v.names(), vec!["dispatch"]);
        assert_eq!(v.findings()[0].overrun_us(), 4_000);
        assert!(v.summary().contains("dispatch"), "{}", v.summary());
        assert!(v.summary().contains("over by"), "{}", v.summary());
    }

    #[test]
    fn exactly_at_the_budget_is_no_finding() {
        let c = Clocks {
            dispatch_us: Budget::LOCAL.dispatch_us,
            ..Clocks::ZERO
        };
        assert!(c.verdict(&local()).is_ok(), "the limit is within budget");
        let c = Clocks {
            dispatch_us: Budget::LOCAL.dispatch_us + 1,
            ..Clocks::ZERO
        };
        assert!(!c.verdict(&local()).is_ok(), "one us above is a finding");
    }

    #[test]
    fn a_tie_stays_within_budget_and_several_findings_come_in_flow_order() {
        let c = Clocks {
            inference_us: 500,
            dispatch_us: 6_000,
            feedback_us: 30_000,
            ..Clocks::ZERO
        };
        let v = c.verdict(&local());
        assert_eq!(v.names(), vec!["inference", "dispatch", "feedback"]);
    }

    #[test]
    fn same_sum_different_phases_different_verdict() {
        // The heart of the whole thing: two actions with an identical total
        // duration are not equally good. Whoever checks only the sum sees 6 ms
        // twice here; whoever checks the phases sees a problem on dispatch once
        // and on the model once.
        let im_budget = Clocks {
            observation_us: 3_000,
            dispatch_us: 3_000,
            ..Clocks::ZERO
        };
        let zu_langsam = Clocks {
            observation_us: 1_000,
            inference_us: 5_000,
            ..Clocks::ZERO
        };
        assert_eq!(im_budget.sum_us(), zu_langsam.sum_us());
        assert!(im_budget.verdict(&local()).is_ok());
        let v = zu_langsam.verdict(&local());
        assert!(!v.is_ok());
        assert_eq!(v.names(), vec!["inference"]);
    }

    #[test]
    fn ttfa_ends_at_dispatch() {
        let c = sample();
        assert_eq!(c.to_dispatch_us(), 5_000);
        // The two downstream phases must not inflate the response time,
        // otherwise we compare a different quantity.
        assert!(c.sum_us() > c.to_dispatch_us());
        let langsam_gezeichnet = Clocks {
            app_response_us: 900_000,
            ..c
        };
        assert_eq!(langsam_gezeichnet.to_dispatch_us(), c.to_dispatch_us());
    }

    #[test]
    fn jsonl_is_valid_json_with_all_fields() {
        let line = record().to_jsonl(&local());
        assert!(!line.contains('\n'), "one line is one line");
        let v: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
        assert_eq!(v["v"], 1);
        assert_eq!(v["action"], "click");
        assert_eq!(v["target"], "AXButton#4711");
        assert_eq!(v["decision"], Decision::Allow.tag());
        assert_eq!(v["obs_us"], 3_000);
        assert_eq!(v["net_us"], 200);
        assert_eq!(v["inf_us"], 0);
        assert_eq!(v["disp_us"], 1_800);
        assert_eq!(v["app_us"], 25_000);
        assert_eq!(v["fb_us"], 4_000);
        assert_eq!(v["sum_us"], 34_000);
        assert_eq!(v["to_dispatch_us"], 5_000);
        assert_eq!(v["outcome"], "ok");
        assert_eq!(v["budget"], "ok");
        assert_eq!(v["findings"].as_array().expect("field").len(), 0);
        for phase in Phase::ALL {
            assert_eq!(v["budget_us"][phase.short()], Budget::LOCAL.get(phase));
        }
    }

    #[test]
    fn jsonl_escapes_characters_in_the_target() {
        // A label from a foreign app: quotation mark, backslash, line break,
        // non-ASCII letter. All four have to survive the line.
        let label = "Save \"under\" \\ new\nline\u{0007}é";
        let r = Record {
            target: label,
            ..record()
        };
        let line = r.to_jsonl(&local());
        let v: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
        assert_eq!(v["target"], label, "the target has to come back unchanged");
        assert!(
            !line.contains('\n'),
            "the break may not stand in the line raw"
        );
    }

    #[test]
    fn jsonl_names_the_overrun_phase() {
        let r = Record {
            clocks: Clocks {
                dispatch_us: 9_000,
                ..Clocks::ZERO
            },
            outcome: Outcome::Failed,
            ..record()
        };
        let line = r.to_jsonl(&local());
        let v: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
        assert_eq!(v["budget"], "over-budget");
        assert_eq!(v["outcome"], "fehlgeschlagen");
        let names: Vec<&str> = v["findings"]
            .as_array()
            .expect("field")
            .iter()
            .map(|n| n.as_str().expect("name"))
            .collect();
        assert_eq!(names, vec!["dispatch"]);
        assert!(
            line.contains("\"disp_us\":9000"),
            "the number stands in the line"
        );
    }

    #[test]
    fn budget_from_records_is_p95_plus_markup() {
        let runs: Vec<Clocks> = (1..=20)
            .map(|i| Clocks {
                dispatch_us: i * 1_000,
                ..Clocks::ZERO
            })
            .collect();
        // p95 of 1..20 (ms 1000..20000) is 19000; a ten percent markup gives
        // 20900 us.
        let b = Budget::from_records(&runs, 100).expect("budget");
        assert_eq!(b.dispatch_us, 20_900);
        assert_eq!(
            b.observation_us, 0,
            "a phase without a measurement stays zero"
        );
    }

    #[test]
    fn an_empty_recording_has_no_budget() {
        assert!(Budget::from_records(&[], 100).is_none());
    }

    #[test]
    fn budget_from_records_catches_a_regression() {
        let alt: Vec<Clocks> = (0..20)
            .map(|_| Clocks {
                dispatch_us: 2_000,
                ..Clocks::ZERO
            })
            .collect();
        let b = Budget::from_records(&alt, 100).expect("budget");
        assert!(alt[0].verdict(&b).is_ok());
        let neu = Clocks {
            dispatch_us: 2_500,
            ..Clocks::ZERO
        };
        assert!(!neu.verdict(&b).is_ok(), "25 percent slower is a finding");
    }
}
