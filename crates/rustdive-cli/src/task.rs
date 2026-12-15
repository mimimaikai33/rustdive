//! The smallest chain: several steps, each with its own postcondition.
//!
//! One act plus one check is a demo. Three acts with one postcondition
//! each are a tool — for the first time a decision depends on the
//! previous one.
//!
//! What deliberately does not happen here:
//!
//! * **No state between steps except the number.** Node IDs
//!   are derived from (bundle, window, role, label, path) and do not
//!   survive an action: a dialog opens, a menu closes,
//!   and the same number then points at something else or at nothing.
//!   Every step therefore reads the tree fresh. That costs around 4 ms and
//!   is the only variant that does not eventually click on a dead node.
//! * **No replan and no retry.** After the first red step it is
//!   over, even if the next one would be harmless. A tool that continues
//!   after a failure turns one wrong click into three.
//! * **No concurrency.** The steps run one after another; they
//!   change the same screen that the next one reads again.
//! * **One app per chain.** The handle hangs on the PID from the
//!   command line. A step that switches the app is a second call
//!   and no continuation — otherwise step 2 reads the tree of an app
//!   that is no longer in front.
//!
//! Why the postcondition is not reinvented: `postcondition::check` is
//! the one definition, and an `Expect` may be passed. Today the
//! chain passes none — it knows a goal as text, not a target state. The
//! hook for that stands in `Host::settle`: the stub in the tests delivers
//! the verdict, the real host calls `check`.
//!
//! Why a trait and not `AppHandle` directly: `run` and `serve` still carry
//! their own orchestration, and merging them is a step of its own.
//! Until then this trait is the seam at which the chain can be tested
//! without a machine — and exactly the two properties that matter ("stops
//! at the first red step", "keeps the upper bound") can be proven with it
//! instead of asserted.

use std::io::Write;
use std::path::Path;
use std::time::Instant;

use rustdive_core::{
    Decision, Expect, Journal, Kind, Node, NodeId, Platform, Risk, SceneSnapshot, classify, decide,
    risk_input, tree_context,
};
use rustdive_mac::ax::AppHandle;

use crate::plan;
use crate::postcondition::{self, Verdict};

/// A chain does not accept more steps.
///
/// The number is not a measurement but an emergency brake: a chain that
/// extends itself is a bug, not a feature. Twelve steps cover
/// every flow this tool can meaningfully do today.
pub const MAX_STEPS: usize = 12;

/// What an action reported.
pub struct Press {
    pub action: String,
    pub performed: bool,
}

/// Everything the chain needs from the world.
///
/// Four methods, because a step does exactly four things: see, decide,
/// act, look. More interface would be a bet on a future
/// that nobody knows yet.
pub trait Host {
    /// Reads the tree and seals it.
    fn capture(&mut self) -> Result<SceneSnapshot, String>;

    /// Which app is in front? The focus change is one of the signals.
    fn front(&mut self) -> Option<i32>;

    /// Presses a node.
    fn press(&mut self, id: NodeId) -> Result<Press, String>;

    /// Looks whether the action took effect.
    ///
    /// The signature is that of `postcondition::check` without the handle —
    /// the real host only passes through. That way there is one definition
    /// of what "worked" means, and the chain can still run without a machine.
    fn settle(
        &mut self,
        before: &SceneSnapshot,
        node: NodeId,
        front_before: Option<i32>,
        budget_ms: u64,
        expect: Option<&Expect>,
    ) -> Result<Verdict, String>;

    /// The menu bar, read only when asked for.
    ///
    /// Separate from `capture`, because it hangs on the app and not on the
    /// window: the window walk never sees it. Hanging it into every capture
    /// would be the easy way and the wrong one — 116 to 176 points that
    /// are almost never the target, in every step. The default is empty,
    /// so that every stub manages without a menu and a host without a bar
    /// invents nothing.
    fn menus(&mut self) -> Vec<Node> {
        Vec::new()
    }
}

/// The real host: one opened connection to the app.
pub struct MacHost {
    handle: AppHandle,
    /// The tree of the last access.
    ///
    /// `press` takes the node and the handle to the element from it. Without
    /// it the press would have to read the tree a second time just to find
    /// the same node again — and that is the most expensive part of the action.
    tree: Option<rustdive_mac::ax::AxTree>,
    /// The menu items of the last menu access.
    ///
    /// They stand in no window tree, so `press` has to find them here:
    /// the node comes from `menus`, the handle from the handle.
    menus: Vec<Node>,
}

impl MacHost {
    pub fn attach(pid: i32, scale: rustdive_core::Scale) -> Result<MacHost, String> {
        AppHandle::attach(pid, scale)
            .map(|handle| MacHost {
                handle,
                tree: None,
                menus: Vec::new(),
            })
            .map_err(|e| e.to_string())
    }
}

impl Host for MacHost {
    fn capture(&mut self) -> Result<SceneSnapshot, String> {
        let tree = self.handle.capture().map_err(|e| e.to_string())?;
        // The nodes are cloned because the tree is needed beyond this:
        // it holds the handles with which the press manages without a second
        // walk. A clone over 124 nodes costs microseconds, the
        // second walk 85 ms.
        let snapshot = SceneSnapshot::seal_with(
            Platform::MacOs,
            rustdive_mac::display_info(),
            tree.nodes.clone(),
            tree.degraded || tree.truncated,
        );
        self.tree = Some(tree);
        Ok(snapshot)
    }

    fn menus(&mut self) -> Vec<Node> {
        // A read error is no reason to abort here: without a bar there is
        // nothing to find, and the caller reports the goal as not
        // found — the same information as "app without a menu bar".
        let nodes = self.handle.menu_nodes().unwrap_or_default();
        self.menus = nodes.clone();
        nodes
    }

    fn front(&mut self) -> Option<i32> {
        rustdive_mac::ax::frontmost_pid()
    }

    fn press(&mut self, id: NodeId) -> Result<Press, String> {
        // The chain presses in this process, so the service's guard never runs
        // for it. Checking here is the difference between a brake that stops the
        // next step and one that only stops the next command.
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        // The node stands in the tree of the last access, and the handle to
        // it in the handle. If one of the two is missing, that is a failure
        // and no reason to read the tree again: the chain has just read it.
        let Some(tree) = self.tree.as_ref() else {
            return Err("no tree read — nothing pressed".into());
        };
        // Window first, then menu: a menu item stands in no window.
        let node = tree
            .nodes
            .iter()
            .find(|n| n.id == id)
            .or_else(|| self.menus.iter().find(|n| n.id == id));
        let Some(node) = node else {
            return Err("node not in the tree of this step — nothing pressed".into());
        };
        let Some(element) = self.handle.element(id) else {
            return Err("element no longer in the tree — nothing pressed".into());
        };

        let outcome = self
            .handle
            .press_resolved(&tree.nodes, node, &element)
            .map_err(|e| e.to_string())?;

        Ok(Press {
            action: outcome.action,
            performed: outcome.performed,
        })
    }

    fn settle(
        &mut self,
        before: &SceneSnapshot,
        node: NodeId,
        front_before: Option<i32>,
        budget_ms: u64,
        expect: Option<&Expect>,
    ) -> Result<Verdict, String> {
        postcondition::check(&self.handle, before, node, front_before, budget_ms, expect)
    }
}

/// What the chain has to know without it standing in the code.
pub struct Settings<'a> {
    pub confirm: bool,
    /// How long a postcondition may look at most.
    pub budget_ms: u64,
    /// Consult path 2 when path 1 finds nothing. Off in the test, because it
    /// needs a local embedding service, and a test without one checks nothing.
    pub semantic: bool,
    /// Where the chain writes. As a parameter, so that a test does not
    /// write into the user's journal.
    pub journal: &'a Path,
}

/// Why the chain has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// All steps run or planned in a dry run.
    Kein,
    /// A step was red. From here nothing was pressed anymore.
    Rot,
    /// The chain was too long from the start.
    ZuVieleSchritte,
    /// The journal could not be read or written.
    KeinJournal,
}

/// The result of one step.
pub struct Report {
    pub index: usize,
    pub goal: String,
    pub green: bool,
    pub dry: bool,
    /// Short form for the journal: green, dry, goal, gate, sent, red.
    pub reason: &'static str,
}

/// What the chain yielded as a whole.
pub struct Summary {
    pub reports: Vec<Report>,
    pub stop: Stop,
    /// For `Stop::Red` the step at which it stopped (1-based).
    pub stopped_at: Option<usize>,
    pub green: usize,
    pub dry: usize,
    pub total_ms: f64,
}

impl Summary {
    /// Does the run count as success? A dry run counts as success — nothing
    /// went wrong, only nothing happened.
    pub fn ok(&self) -> bool {
        self.stop == Stop::Kein
    }
}

/// `rustdive task --pid P GOAL GOAL ...` — the entry from the command line.
pub fn run(pid: i32, goals: &[String], confirm: bool) -> bool {
    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let mut host = match MacHost::attach(pid, scale) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Connection to app {pid} failed: {e}");
            return false;
        }
    };

    let path = crate::serve::journal_path();
    let settings = Settings {
        confirm,
        budget_ms: 180,
        semantic: true,
        journal: &path,
    };

    run_chain(&mut host, goals, &settings).ok()
}

/// Runs the chain. Stops at the first red step.
pub fn run_chain(host: &mut dyn Host, goals: &[String], settings: &Settings) -> Summary {
    let t0 = Instant::now();
    let total = goals.len();

    let leer = |stop: Stop, t0: Instant| Summary {
        reports: Vec::new(),
        stop,
        stopped_at: None,
        green: 0,
        dry: 0,
        total_ms: t0.elapsed().as_secs_f64() * 1000.0,
    };

    if total == 0 {
        println!("No steps given.");
        return leer(Stop::Kein, t0);
    }

    // Before the first access, not in the middle: a chain that notices at
    // step 7 that it was too long has done six actions too many.
    if total > MAX_STEPS {
        println!("Chain rejected: {total} steps, at most {MAX_STEPS}. Nothing executed.");
        return leer(Stop::ZuVieleSchritte, t0);
    }

    let mut journal = match open_journal(settings.journal) {
        Ok(j) => j,
        Err(e) => {
            // Fail-closed as in the service: without verifiable proof nothing
            // is done. A run nobody can attest is a run one cannot later
            // distinguish from an accident.
            eprintln!("{e}");
            eprintln!("Nothing executed. Check with: rustdive replay");
            return leer(Stop::KeinJournal, t0);
        }
    };

    let mut reports: Vec<Report> = Vec::with_capacity(total);
    let mut green = 0usize;
    let mut dry = 0usize;
    let mut stop = Stop::Kein;
    let mut stopped_at = None;

    for (i, goal) in goals.iter().enumerate() {
        let n = i + 1;

        // A brake that only exists between commands is none: the chain asks
        // before every step, so a stop that arrives mid-run lands before the
        // next action and not after the last one. Without a service there is
        // nobody to ask, and the chain runs as before.
        if let Some(v) = crate::serve::stopped()
            && v.get("stopped").and_then(|b| b.as_bool()) == Some(true)
        {
            let reason = v
                .get("reason")
                .and_then(|r| r.as_str())
                .unwrap_or("stop")
                .to_string();
            let _ = record(
                &mut journal,
                settings.journal,
                Kind::Decide,
                format!("step={n}/{total} abort=stopped reason={reason}"),
            );
            println!("  Stopped by a human ({reason}) — nothing further.");
            stop = Stop::Rot;
            stopped_at = Some(n);
            break;
        }

        println!("Step {n}/{total}  {goal:?}");

        let report = match one_step(host, &mut journal, settings, n, total, goal) {
            Ok(r) => r,
            Err(e) => {
                // An abort without a verdict also belongs in the journal: otherwise
                // the chain later reads like one that simply stopped here,
                // without anyone being able to say why.
                let _ = record(
                    &mut journal,
                    settings.journal,
                    Kind::Decide,
                    format!("step={n}/{total} abort={e}"),
                );
                println!("  Abort: {e}");
                stop = Stop::Rot;
                stopped_at = Some(n);
                break;
            }
        };

        let ist_rot = !report.green && !report.dry;
        let ist_trocken = report.dry;
        let reason = report.reason;
        reports.push(report);

        if ist_trocken {
            dry += 1;
            continue;
        }
        if !ist_rot {
            green += 1;
            continue;
        }

        // The abort belongs in the journal, otherwise the chain later reads
        // like one that had three steps and not four.
        let _ = record(
            &mut journal,
            settings.journal,
            Kind::Decide,
            format!("step={n}/{total} abort={reason}"),
        );
        println!("  Chain stops at step {n} of {total}.");
        stop = Stop::Rot;
        stopped_at = Some(n);
        break;
    }

    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    print_summary(&reports, stop, stopped_at, green, dry, total, total_ms);

    Summary {
        reports,
        stop,
        stopped_at,
        green,
        dry,
        total_ms,
    }
}

/// One step: see, decide, act, look.
///
/// `Err` means infrastructure broken (tree not readable, journal not
/// writable). A goal that is not found, in contrast, is a regular red
/// result — it is the answer, not the outage.
fn one_step(
    host: &mut dyn Host,
    journal: &mut Journal,
    settings: &Settings,
    n: usize,
    total: usize,
    goal: &str,
) -> Result<Report, String> {
    let before = host
        .capture()
        .map_err(|e| format!("Tree not readable: {e}"))?;

    // First in the window, then in the menu bar. The bar costs an
    // access of its own (measured 7 to 10 ms warm), so only when the
    // window tree yields nothing — and not in every step.
    // Bound only in the menu branch; the borrow of `choice` hangs on it.
    let mut erweitert: Vec<Node>;
    // Literal first, and the menu bar before the model — same reason as in
    // `run`: an exact menu title beats a cosine score, and the bar is only read
    // once the tree has nothing to say.
    let choice = match resolve(&before.nodes, goal, false) {
        Ok(c) => c,
        Err(miss) => {
            let menus = host.menus();
            if menus.is_empty() {
                println!("  {}", miss_line(&miss, goal));
                return Ok(Report {
                    index: n,
                    goal: goal.to_string(),
                    green: false,
                    dry: false,
                    reason: "goal",
                });
            }
            println!("  Menu     {} items read", menus.len());
            erweitert = before.nodes.clone();
            erweitert.extend(menus);
            match resolve(&erweitert, goal, settings.semantic) {
                Ok(c) => c,
                Err(zweit) => {
                    println!("  {}", miss_line(&zweit, goal));
                    return Ok(Report {
                        index: n,
                        goal: goal.to_string(),
                        green: false,
                        dry: false,
                        reason: "goal",
                    });
                }
            }
        }
    };

    println!(
        "  Goal     {} {:?}",
        choice.node.role_short(),
        choice.node.label
    );
    println!("  Source   {}", choice.source());
    println!(
        "  Risk     {} -> {}",
        choice.risk.tag(),
        choice.decision.tag()
    );

    // The same gate as in the single act, and both ways of stopping:
    // `Preview` means I know what this is and it is too dangerous; `Ask`
    // means I do not know. Checking only `Preview` would mean the chain
    // presses exactly what the heuristic does not understand — a license by
    // omission. In the chain both are an abort, not a skip:
    // the next step would build on a state that was never reached.
    if choice.decision == Decision::Preview || choice.decision == Decision::Ask {
        println!("  Gate     stops: {}", choice.risk.tag());
        return Ok(Report {
            index: n,
            goal: goal.to_string(),
            green: false,
            dry: false,
            reason: "gate",
        });
    }

    if !settings.confirm {
        record(
            journal,
            settings.journal,
            Kind::Decide,
            format!(
                "step={n}/{total} goal={goal:?} dryrun id={} risk={}",
                choice.node.id.0,
                choice.risk.tag()
            ),
        )?;
        println!("  Dry run: nothing pressed");
        return Ok(Report {
            index: n,
            goal: goal.to_string(),
            green: true,
            dry: true,
            reason: "dry",
        });
    }

    let front_before = host.front();

    let pressed = host.press(choice.node.id)?;
    record(
        journal,
        settings.journal,
        Kind::Act,
        format!(
            "step={n}/{total} goal={goal:?} id={} action={} sent={}",
            choice.node.id.0, pressed.action, pressed.performed
        ),
    )?;

    println!("  Action   {} · sent {}", pressed.action, pressed.performed);
    if !pressed.performed {
        return Ok(Report {
            index: n,
            goal: goal.to_string(),
            green: false,
            dry: false,
            reason: "sent",
        });
    }

    let verdict = host.settle(
        &before,
        choice.node.id,
        front_before,
        settings.budget_ms,
        None,
    )?;

    record(
        journal,
        settings.journal,
        Kind::Verify,
        format!(
            "step={n}/{total} green={} accesses={} read={:.1}ms",
            verdict.ok(),
            verdict.attempts,
            verdict.read_ms
        ),
    )?;

    println!(
        "  Check {} · {} access(es) · {:.1} ms reading",
        if verdict.ok() { "green" } else { "red" },
        verdict.attempts,
        verdict.read_ms
    );

    Ok(Report {
        index: n,
        goal: goal.to_string(),
        green: verdict.ok(),
        dry: false,
        reason: if verdict.ok() { "green" } else { "red" },
    })
}

/// How the goal was found.
///
/// The variant carries the numbers, not the finished sentence: `run` shows
/// the reasons, the chain does not, and the service passes them on as JSON.
/// The sentence arises at the caller, the decision arises here.
#[derive(Debug, Clone)]
pub enum Found {
    Heuristic {
        score: i32,
        reasons: Vec<&'static str>,
    },
    Semantic {
        score: f32,
        margin: f32,
        call_ms: f64,
    },
    /// A menu item, found by title.
    Menu {
        /// Reachable, but not triggerable: greyed out.
        disabled: bool,
    },
}

/// What became of a goal in the tree: a node, its risk, the
/// verdict of the gate.
#[derive(Debug)]
pub struct Choice<'a> {
    pub node: &'a Node,
    pub risk: Risk,
    pub decision: Decision,
    pub how: Found,
}

impl Choice<'_> {
    /// The origin as one line.
    ///
    /// Exactly this line stands under "Source" for every caller. Building
    /// it here is the reason it looks the same everywhere: before, it stood
    /// three times in the code, with three chances to drift apart.
    pub fn source(&self) -> String {
        match &self.how {
            Found::Heuristic { score, reasons } => {
                format!("path 1 · score {score} · {}", reasons.join(", "))
            }
            Found::Semantic {
                score,
                margin,
                call_ms,
            } => format!("path 2 · embedding {score:.3} · margin {margin:.3} · {call_ms:.1} ms"),
            Found::Menu { disabled } => {
                if *disabled {
                    "path 1 · menu bar · disabled: reachable, not triggerable".to_string()
                } else {
                    "path 1 · menu bar · title exact".to_string()
                }
            }
        }
    }
}

/// Why no node was chosen.
#[derive(Debug)]
pub enum Miss {
    /// Path 2 was not asked.
    NotAsked,
    /// Path 2 ran and returned nothing.
    Nothing,
    /// Path 2 found something, but the margin carries no decision.
    Insecure {
        best: String,
        score: f32,
        margin: f32,
        hits: Vec<(String, f32)>,
    },
    /// Path 2 was not reachable.
    Unavailable(String),
}

impl std::fmt::Display for Miss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Miss::NotAsked => write!(f, "no goal in the tree"),
            Miss::Nothing => write!(f, "path 2 returned no candidate"),
            Miss::Unavailable(e) => write!(f, "path 2 not available: {e}"),
            Miss::Insecure {
                best,
                score,
                margin,
                ..
            } => write!(
                f,
                "path 2 found {best:?} with {score:.3}, margin only {margin:.3} — too close, I do not act"
            ),
        }
    }
}

/// Risk and gate verdict of a node.
///
/// The second half of what previously stood in three places: `classify` with
/// a context from the tree, then `decide`. Whoever wants to press a node
/// asks here — and not the heuristic afterwards.
pub fn assess(node: &Node, nodes: &[Node]) -> (Risk, Decision) {
    let risk = classify(&risk_input(node, tree_context(nodes)));
    (risk, decide(risk))
}

/// The title of a menu item without its shortcut.
///
/// Menu items often carry their shortcut in the same field: "Save  Cmd-S".
/// Two spaces separate title and shortcut, a tab as well. Everything after
/// that is display, not name — and whoever says "Save" does not mean "Save  Cmd-S".
fn menu_title(label: &str) -> &str {
    let without_tab = match label.find('\t') {
        Some(i) => &label[..i],
        None => label,
    };
    let without_shortcut = match without_tab.find("  ") {
        Some(i) => &without_tab[..i],
        None => without_tab,
    };
    // "Drucken …" names the same command as "Drucken": the ellipsis says a
    // dialog follows, it is not part of the name. Without this, half a File menu
    // is unreachable — measured on TextEdit, where "Drucken …" stood in the bar
    // and `run "Drucken"` found nothing at all.
    without_shortcut
        .trim_end()
        .trim_end_matches('…')
        .trim_end_matches("...")
        .trim_end()
}

/// The menu item whose title is exactly the goal.
///
/// An active exact hit beats a greyed-out one; a greyed-out one
/// is returned when there is no active one, so that the caller can report it
/// as "reachable, not triggerable" instead of skipping it.
pub(crate) fn exact_menu<'a>(nodes: &'a [Node], goal: &str) -> Option<&'a Node> {
    let gesucht = menu_title(goal).to_lowercase();
    if gesucht.is_empty() {
        return None;
    }
    let mut ausgegraut: Option<&'a Node> = None;
    for n in nodes {
        if n.role != "AXMenuItem" {
            continue;
        }
        if menu_title(&n.label).to_lowercase() != gesucht {
            continue;
        }
        if n.enabled {
            return Some(n);
        }
        if ausgegraut.is_none() {
            ausgegraut = Some(n);
        }
    }
    ausgegraut
}

/// Path 1 first, path 2 only when path 1 finds nothing and is sure.
///
/// This is the only place where a goal becomes a node. `run`, the
/// chain and the service ask here; before, the rule stood three times in the
/// code, and every copy had its own opinion about when a margin suffices.
/// The nodes a goal is resolved against: the windows' tree and, only when the
/// tree has no literal answer, the menu bar.
///
/// One place, because five commands had their own copy and every one of them
/// forgot it at least once: `run`, `plan`, `ask` and `bench` all reported
/// "not found" for a menu command that `task` could press, and `run` even
/// offered a foreign window for it. A menu item stands in no window, so a
/// command that never reads the bar cannot see one — that is not a detail a
/// caller should have to remember.
///
/// `press` is not a caller: it looks a node up by id, not by goal, and reads
/// the bar for the id it was given.
pub fn candidates(
    handle: &rustdive_mac::ax::AppHandle,
    tree: &[Node],
    goal: &str,
) -> (Vec<Node>, usize) {
    let mut nodes = tree.to_vec();
    if !crate::plan::rank(&nodes, goal).is_empty() {
        return (nodes, 0);
    }
    let menus = handle.menu_nodes().unwrap_or_default();
    let read = menus.len();
    nodes.extend(menus);
    (nodes, read)
}

/// What a resolution did, and who helped.
///
/// The phrases are carried out of the ranking because the person in front of the
/// screen has to see when a model was asked: a silent answer from a large model
/// looks exactly like a lucky hit.
pub struct Resolution<'a> {
    pub choice: Result<Choice<'a>, Miss>,
    /// The phrasings the model named. Empty when it was not asked or failed.
    pub phrases: Vec<String>,
    /// `model · ms`, when the model was asked.
    pub label: Option<String>,
    /// Why the model gave nothing, when it was asked and did not deliver.
    pub note: Option<String>,
    /// How long the model took, so a caller can report the ranking without it.
    /// Without this the model's 370 ms land in the number that says how fast the
    /// tree was read — a measurement that flatters nothing and explains nothing.
    pub expand_ms: Option<f64>,
}

/// The phrasings a goal has to be translated into, when nothing matched.
///
/// The one place a large chat model earns its round trip. "mach das Fenster zu"
/// shares no word with "Schließen", and an embedding cannot invent a word it has
/// never seen — a chat model can. What comes back is words, not a decision: the
/// same ranking and the same gate run over them as over the goal itself.
///
/// Empty when no model is configured: then nothing is asked and nothing is
/// slower.
pub fn expand_goal(goal: &str) -> (Vec<String>, Option<String>, Option<String>) {
    let (Some(model), source) = crate::llm::configured() else {
        return (Vec::new(), None, None);
    };
    let mut llm = match crate::llm::Llm::connect(model.clone()) {
        Ok(l) => l,
        Err(e) => {
            return (
                Vec::new(),
                None,
                Some(format!("{} · {source}: {e}", model.model)),
            );
        }
    };
    let t0 = std::time::Instant::now();
    match crate::llm::expand(&mut llm, goal) {
        Ok(phrases) => (
            phrases,
            Some(format!(
                "{} · {:.0} ms",
                model.model,
                t0.elapsed().as_secs_f64() * 1000.0
            )),
            None,
        ),
        Err(e) => (
            Vec::new(),
            None,
            Some(format!(
                "{} · {source}: {e} · {:.0} ms",
                model.model,
                t0.elapsed().as_secs_f64() * 1000.0
            )),
        ),
    }
}

/// `resolve`, and when it misses, the same resolve over the model's phrasings.
///
/// A miss is the only case worth a round trip: a goal that already matched
/// literally is not sent anywhere.
pub fn resolve_deep<'a>(nodes: &'a [Node], goal: &str, semantic: bool) -> Resolution<'a> {
    let first = resolve(nodes, goal, semantic);
    if first.is_ok() {
        return missed_without_model(first);
    }
    let asked = std::time::Instant::now();
    let (phrases, label, note) = expand_goal(goal);
    let expand_ms = asked.elapsed().as_secs_f64() * 1000.0;
    retry_with(
        nodes,
        first,
        semantic,
        phrases,
        label,
        note,
        Some(expand_ms),
    )
}

/// `resolve_deep`, with the expansion bought earlier.
///
/// The expansion is a pure function of the goal and the vocabulary it has to be
/// matched against, and it costs a model roundtrip: measured 417–638 ms against
/// a 35B model on a local server, while the ranking itself takes 350–700 µs and
/// the tree read 0–6 ms from the warm cache. A miss therefore paid twenty times
/// the cost of the whole rest of the pipeline, every single attempt, for the same
/// answer. The service keeps that answer and hands it in here.
///
/// The retry loop is shared with `resolve_deep` on purpose: two loops that retry
/// differently are two products, and the phrase that matched on the first attempt
/// would stop matching on the second.
pub fn resolve_deep_with<'a>(
    nodes: &'a [Node],
    goal: &str,
    semantic: bool,
    phrases: Vec<String>,
    label: Option<String>,
    note: Option<String>,
    expand_ms: Option<f64>,
) -> Resolution<'a> {
    let first = resolve(nodes, goal, semantic);
    if first.is_ok() {
        return missed_without_model(first);
    }
    retry_with(nodes, first, semantic, phrases, label, note, expand_ms)
}

/// The answer when the deterministic pass already found it: no model involved,
/// and nothing that says one was.
fn missed_without_model(choice: Result<Choice<'_>, Miss>) -> Resolution<'_> {
    Resolution {
        choice,
        phrases: Vec::new(),
        label: None,
        note: None,
        expand_ms: None,
    }
}

fn retry_with<'a>(
    nodes: &'a [Node],
    first: Result<Choice<'a>, Miss>,
    semantic: bool,
    phrases: Vec<String>,
    label: Option<String>,
    note: Option<String>,
    expand_ms: Option<f64>,
) -> Resolution<'a> {
    for phrase in &phrases {
        if let Ok(choice) = resolve(nodes, phrase, semantic) {
            return Resolution {
                choice: Ok(choice),
                phrases,
                label,
                note,
                expand_ms,
            };
        }
    }
    Resolution {
        choice: first,
        phrases,
        label,
        note,
        expand_ms,
    }
}

/// `resolve_deep`, with the expansion printed — the shape the command line uses.
pub fn resolve_expanded<'a>(
    nodes: &'a [Node],
    goal: &str,
    semantic: bool,
) -> Result<Choice<'a>, Miss> {
    let deep = resolve_deep(nodes, goal, semantic);
    if let Some(note) = &deep.note {
        eprintln!("Expand failed — {note}");
    }
    if let Some(label) = &deep.label {
        println!(
            "Expand   {} phrasing(s) from {label} · {}",
            deep.phrases.len(),
            deep.phrases.join(" / ")
        );
    }
    deep.choice
}

pub fn resolve<'a>(nodes: &'a [Node], goal: &str, semantic: bool) -> Result<Choice<'a>, Miss> {
    // Menu items first, but only on exact equality. A menu is a
    // list of commands, and "Save" next to "Save as ..." is the case
    // where any similarity grabs the wrong one: a prefix is a different
    // command with different consequences. So equality decides here, not
    // closeness — and a greyed-out item still wins against the prefix,
    // so that "Save as ..." is not pressed because "Save" is grey.
    if let Some(node) = exact_menu(nodes, goal) {
        let (risk, decision) = assess(node, nodes);
        return Ok(Choice {
            node,
            risk,
            // A disabled item is a silent no-op: `AXPress` reports
            // success and does nothing. It is found and then stopped,
            // not pressed and counted as success.
            decision: if node.enabled {
                decision
            } else {
                Decision::Ask
            },
            how: Found::Menu {
                disabled: !node.enabled,
            },
        });
    }

    if let Some(c) = plan::rank(nodes, goal).first() {
        return Ok(Choice {
            node: c.node,
            risk: c.risk,
            decision: decide(c.risk),
            how: Found::Heuristic {
                score: c.score,
                reasons: c.reasons.clone(),
            },
        });
    }

    if !semantic {
        return Err(Miss::NotAsked);
    }

    match plan::semantic_scan(nodes, goal, 3) {
        Ok(scan) => match scan.hits.first() {
            Some(hit) if scan.confidence.confident => {
                let node = &nodes[hit.node_index];
                let (risk, decision) = assess(node, nodes);
                Ok(Choice {
                    node,
                    risk,
                    decision,
                    how: Found::Semantic {
                        score: hit.score,
                        margin: scan.confidence.margin,
                        call_ms: scan.call_ms,
                    },
                })
            }
            Some(hit) => Err(Miss::Insecure {
                best: nodes[hit.node_index].label.clone(),
                score: hit.score,
                margin: scan.confidence.margin,
                hits: scan
                    .hits
                    .iter()
                    .map(|h| (nodes[h.node_index].label.clone(), h.score))
                    .collect(),
            }),
            None => Err(Miss::Nothing),
        },
        Err(e) => Err(Miss::Unavailable(e.to_string())),
    }
}

/// The reason in the wording that the chain shows.
///
/// Deliberately not via `Display`: `run` says the same thing differently,
/// and both texts already stood that way in the output before. What is
/// shared is the decision, not the sentence.
fn miss_line(miss: &Miss, goal: &str) -> String {
    match miss {
        Miss::NotAsked => format!("Goal not found: {goal:?}"),
        Miss::Unavailable(e) => format!("Goal not found: {goal:?} ({e})"),
        other => other.to_string(),
    }
}

/// Reads the chain from disk, or starts an empty one.
fn open_journal(path: &Path) -> Result<Journal, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Journal::from_jsonl(&text)
            .map_err(|e| format!("Journal {} not readable: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Journal::new()),
        Err(e) => Err(format!("Journal {} not readable: {e}", path.display())),
    }
}

/// Appends an entry to the chain and to the file.
///
/// The file is only appended to, never rewritten: a file that is replaced
/// on every step is half written exactly when the power goes out. Unlike in
/// the service, an error is not swallowed here — the chain stops, because a
/// step without an entry cannot be attested later.
///
/// This is the second writer on the same file. `serve::record` and this
/// function belong together as soon as the two orchestrators are
/// merged; today they are connected by the file name and not by code.
fn record(journal: &mut Journal, path: &Path, kind: Kind, payload: String) -> Result<(), String> {
    let entry = journal
        .append(kind, payload)
        .map_err(|b| format!("Journal refused the entry: {b}"))?;

    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("Journal {} not writable: {e}", path.display()))?;

    let line = serde_json::to_string(&entry).map_err(|e| format!("entry not serializable: {e}"))?;

    writeln!(file, "{line}").map_err(|e| format!("entry not writable: {e}"))
}

fn print_summary(
    reports: &[Report],
    stop: Stop,
    stopped_at: Option<usize>,
    green: usize,
    dry: usize,
    total: usize,
    total_ms: f64,
) {
    println!();
    let stand = match (dry, stop) {
        (d, _) if d > 0 => format!("{d} of {total} planned, nothing pressed"),
        (_, Stop::Rot) => format!("{green} of {total} green"),
        (_, Stop::ZuVieleSchritte) => "nothing executed".to_string(),
        (_, Stop::KeinJournal) => "nothing executed, journal not available".to_string(),
        _ => format!("{green} of {total} green, complete"),
    };

    // The reason stands at the last report. If the chain aborts earlier (tree
    // not readable), there is none — then the step stays without a bracket,
    // instead of showing a question mark that looks like an error.
    let wo = match stopped_at {
        Some(n) => match reports.last() {
            Some(r) => format!(" · stopped at step {n} ({})", r.reason),
            None => format!(" · stopped at step {n}"),
        },
        None => String::new(),
    };

    println!("Chain   {stand}{wo} · {total_ms:.1} ms");
    // A line one recognizes later: the journal is the source,
    // this output is the summary of it.
    println!("Journal {}", crate::serve::journal_path().display());
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdive_core::{DisplayInfo, Rect, Scale};
    use std::path::PathBuf;

    fn knopf(label: &str) -> Node {
        Node {
            id: NodeId::derive("app", "win", "AXButton", label, &[0]),
            role: "AXButton".into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(10.0, 100.0, 80.0, 24.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    fn snapshot(nodes: Vec<Node>) -> SceneSnapshot {
        SceneSnapshot::seal(
            Platform::MacOs,
            Some(DisplayInfo {
                physical_w: 3024,
                physical_h: 1964,
                scale: Scale::new(2.0),
            }),
            nodes,
        )
    }

    fn verdict(gruen: bool) -> Verdict {
        Verdict {
            intent_changed: gruen,
            exact_changed: false,
            node_gone: false,
            focus_changed: false,
            expect_met: None,
            attempts: 1,
            read_ms: 1.0,
            waited_ms: 0.0,
        }
    }

    /// The stub: the same tree on every access, a given verdict
    /// per step, and a log of the presses. That makes the chain testable
    /// without a machine and without an app.
    struct Attrappe {
        nodes: Vec<Node>,
        urteil: Vec<bool>,
        gelesen: usize,
        gedrueckt: Vec<NodeId>,
    }

    impl Attrappe {
        fn neu(nodes: Vec<Node>, urteil: Vec<bool>) -> Attrappe {
            Attrappe {
                nodes,
                urteil,
                gelesen: 0,
                gedrueckt: Vec::new(),
            }
        }
    }

    impl Host for Attrappe {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            Ok(snapshot(self.nodes.clone()))
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, id: NodeId) -> Result<Press, String> {
            self.gedrueckt.push(id);
            Ok(Press {
                action: "AXPress".into(),
                performed: true,
            })
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            let gruen = self.urteil.get(self.gelesen).copied().unwrap_or(true);
            self.gelesen += 1;
            Ok(verdict(gruen))
        }
    }

    /// A journal of its own per test: `cargo test` runs in parallel, and two
    /// tests on the same file would be an error that looks like chance.
    fn journal(name: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("rustdive-task-{}-{name}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn einstellungen(path: &Path, confirm: bool) -> Settings<'_> {
        Settings {
            confirm,
            budget_ms: 50,
            semantic: false,
            journal: path,
        }
    }

    /// The core requirement: after the first red step nothing happens anymore.
    /// Proven in three places — the press counter, the length of the
    /// reports and the abort line in the journal.
    #[test]
    fn kette_haelt_beim_ersten_roten_schritt() {
        let path = journal("red");
        let mut host = Attrappe::neu(vec![knopf("next")], vec![true, false, true]);
        let goals = vec!["next".to_string(), "next".into(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(2));
        assert_eq!(summary.green, 1);
        assert_eq!(summary.reports.len(), 2, "step 3 must not run anymore");
        assert_eq!(host.gedrueckt.len(), 2, "exactly two presses, not three");

        let text = std::fs::read_to_string(&path).expect("journal must be there");
        assert!(
            text.contains("step=2/3"),
            "the abort names the step: {text}"
        );
        assert!(text.contains("abort=red"), "{text}");
        assert!(!text.contains("step=3/3"), "step 3 never happened: {text}");
    }

    /// The upper bound takes effect before the first access, not in the middle.
    #[test]
    fn obergrenze_greift_vor_dem_ersten_schritt() {
        let path = journal("cap");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals: Vec<String> = (0..MAX_STEPS + 1).map(|_| "next".to_string()).collect();

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::ZuVieleSchritte);
        assert!(summary.reports.is_empty());
        assert!(host.gedrueckt.is_empty(), "not a single press");
    }

    /// Dry run: every step is planned, none is pressed.
    #[test]
    fn trockenlauf_plant_alles_und_drueckt_nichts() {
        let path = journal("dry");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals: Vec<String> = vec!["next".into(), "next".into(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, false));

        assert!(summary.ok());
        assert_eq!(summary.dry, 3);
        assert_eq!(summary.reports.len(), 3);
        assert!(host.gedrueckt.is_empty(), "nothing is pressed in a dry run");
    }

    /// A goal nobody finds is red — and stops the chain.
    #[test]
    fn nicht_gefundenes_ziel_ist_rot() {
        let path = journal("goal");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals = vec!["doesnotexist".to_string(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1));
        assert_eq!(summary.reports.len(), 1);
        assert!(host.gedrueckt.is_empty());
    }

    /// The shared resolution must yield the same node as the copy in `run`
    /// did before — and the same line under "Source". The text is the
    /// part the user sees; if it changes, the rework changed something
    /// nobody wanted.
    #[test]
    fn gemeinsame_aufloesung_zeigt_denselben_text_wie_vorher() {
        let nodes = vec![knopf("Next"), knopf("Next back"), knopf("Back")];
        let choice = resolve(&nodes, "next back", false).expect("must find");

        // This is how `run` built the line before it moved here.
        let alt = plan::rank(&nodes, "next back");
        let erwartet = format!(
            "path 1 · score {} · {}",
            alt[0].score,
            alt[0].reasons.join(", ")
        );

        assert_eq!(choice.source(), erwartet);
        assert_eq!(choice.node.id, alt[0].node.id);
        assert_eq!(choice.risk, alt[0].risk);
        assert_eq!(choice.decision, decide(alt[0].risk));
    }

    /// The gate verdict belongs to the resolution, not to the caller: otherwise
    /// every caller would have to call `decide` again and could
    /// forget it.
    #[test]
    fn aufloesung_traegt_das_gate_urteil_mit() {
        let nodes = vec![knopf("Delete all")];
        let choice = resolve(&nodes, "delete", false).expect("must find");
        assert_eq!(choice.risk, Risk::Irreversible);
        assert_eq!(choice.decision, Decision::Preview);
    }

    /// A goal without a hit is not an exception but a `Miss` — the
    /// callers form their sentence from it.
    /// A handle that disappears between resolution and press is a
    /// failure and not a silent no-op: the chain stops at step 1,
    /// and `settle` is not asked at all. Whoever did not press has
    /// nothing to look at either — a look at an unchanged tree
    /// would only confirm that nothing happened.
    struct Verschwunden;

    impl Host for Verschwunden {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            Ok(snapshot(vec![knopf("next")]))
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, _id: NodeId) -> Result<Press, String> {
            // The sentence `rustdive_mac` produces for AX error -25202. The fake
            // has to fail like the real host, otherwise the test proves a chain
            // nobody runs.
            Err("element vanished between resolution and press".into())
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            unreachable!("without a press there is nothing to look at")
        }
    }

    #[test]
    fn verschwundenes_element_bricht_die_kette_ab_ohne_nachzusehen() {
        let path = journal("gone");
        let mut host = Verschwunden;
        let goals = vec!["next".to_string(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1), "abort at the first step");
        assert!(summary.reports.is_empty(), "no report without a press");

        let text = std::fs::read_to_string(&path).expect("journal must be there");
        assert!(
            text.contains("abort="),
            "the abort stands in the journal: {text}"
        );
        assert!(text.contains("vanished"), "and with the reason: {text}");
        assert!(!text.contains("sent="), "nothing was sent: {text}");
    }

    /// A menu item as the bar delivers it: role, title, enabled.
    fn menue(label: &str, enabled: bool) -> Node {
        let mut n = knopf(label);
        n.role = "AXMenuItem".into();
        n.id = NodeId::derive("app", "menubar", "AXMenuItem", label, &[0, 0, 0]);
        n.enabled = enabled;
        n
    }

    /// The trap where any similarity grabs the wrong one: "Save" must
    /// not hit "Save as ...". A prefix is a different command.
    #[test]
    fn menue_titel_genau_vor_praefix() {
        let nodes = vec![menue("Save as ...", true), menue("Save", true)];
        let choice = resolve(&nodes, "Save", false).expect("Save must find itself");
        assert_eq!(choice.node.label, "Save");
        assert!(
            matches!(choice.how, Found::Menu { disabled: false }),
            "from the bar, not from the window"
        );
    }

    /// The shortcut often stands in the same field. It is display, not name.
    #[test]
    fn menue_titel_haelt_ein_kuerzel_aus() {
        let nodes = vec![menue("Save  Cmd-S", true)];
        let choice = resolve(&nodes, "Save", false).expect("Save despite the shortcut");
        assert_eq!(choice.node.label, "Save  Cmd-S");
    }

    /// A greyed-out item is reachable, but not triggerable. It is
    /// found and stopped — and it wins against the prefix, so that
    /// "Save as ..." is not pressed because "Save" is grey.
    #[test]
    fn ausgegrauter_menuepunkt_wird_angehalten_statt_gedrueckt() {
        let nodes = vec![menue("Save as ...", true), menue("Save", false)];
        let choice = resolve(&nodes, "Save", false).expect("found, only not triggerable");
        assert_eq!(choice.node.label, "Save");
        assert!(
            choice.decision == Decision::Ask,
            "a silent no-op is not a pass"
        );
        assert!(
            choice.source().contains("disabled"),
            "the source says why: {}",
            choice.source()
        );
    }

    /// A host in whose window the goal does not exist — only in the bar.
    struct NurMenue {
        punkte: Vec<Node>,
        gedrueckt: usize,
    }

    impl Host for NurMenue {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            Ok(snapshot(Vec::new()))
        }

        fn menus(&mut self) -> Vec<Node> {
            self.punkte.clone()
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, _id: NodeId) -> Result<Press, String> {
            self.gedrueckt += 1;
            Ok(Press {
                action: "AXPress".into(),
                performed: true,
            })
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            Ok(verdict(true))
        }
    }

    /// The chain finds the item in the bar and stops at the gate: no
    /// press, no look, and the abort stands in the journal.
    #[test]
    fn a_trailing_ellipsis_is_not_part_of_the_name() {
        // Measured on TextEdit: the bar says "Drucken …" and "Sichern unter …",
        // and `run "Drucken"` found nothing at all. The ellipsis announces a
        // dialog, it is not part of the command name.
        assert_eq!(menu_title("Drucken …"), "Drucken");
        assert_eq!(menu_title("Sichern unter …"), "Sichern unter");
        assert_eq!(menu_title("Öffnen..."), "Öffnen");
        assert_eq!(menu_title("Sichern"), "Sichern");
        // A shortcut stays display: two spaces or a tab separate it.
        assert_eq!(menu_title("Save  Cmd-S"), "Save");
        assert_eq!(menu_title("Save\tCmd-S"), "Save");
    }

    #[test]
    fn kette_haelt_bei_einem_ausgegrauten_menuepunkt() {
        let path = journal("menu");
        let mut host = NurMenue {
            punkte: vec![menue("Save", false), menue("Save as ...", true)],
            gedrueckt: 0,
        };
        let goals = vec!["Save".to_string()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(host.gedrueckt, 0, "a greyed-out item is not pressed");
        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1));
        assert_eq!(summary.reports.len(), 1);
        assert_eq!(summary.reports[0].reason, "gate");

        let text = std::fs::read_to_string(&path).expect("journal must be there");
        assert!(text.contains("abort=gate"), "{text}");
    }

    #[test]
    fn aufloesung_ohne_treffer_ist_ein_miss() {
        let nodes = vec![knopf("Next")];
        let miss = resolve(&nodes, "doesnotexist", false).expect_err("must find nothing");
        assert!(matches!(miss, Miss::NotAsked));
    }

    /// A bought phrase list must do the work a fresh one would — without a model.
    ///
    /// No model is configured in a test run, so `resolve_deep` cannot find this
    /// label: the phrase "Weiter" is nowhere in the goal. That makes the test
    /// proof rather than decoration — a miss here would mean `resolve_deep_with`
    /// ignored the phrases it was handed.
    #[test]
    fn gekaufte_phrase_loest_ohne_modell_auf() {
        let nodes = vec![knopf("Weiter")];
        assert!(
            resolve_deep(&nodes, "click the next button", false)
                .choice
                .is_err(),
            "without phrases and without a model this goal must miss"
        );

        let deep = resolve_deep_with(
            &nodes,
            "click the next button",
            false,
            vec!["Weiter".to_string()],
            Some("stub · remembered".to_string()),
            None,
            None,
        );
        let choice = deep.choice.expect("the bought phrase must resolve");
        assert_eq!(choice.node.label, "Weiter");
        assert_eq!(deep.phrases, vec!["Weiter".to_string()]);
    }

    /// A deterministic hit does not consult the phrases, even when it has some.
    ///
    /// This is what keeps the common case at 1.2 ms: the cache must not turn a
    /// free answer into a replay of a stale list, and the report must not claim a
    /// model was involved when the tree already said it.
    #[test]
    fn treffer_im_baum_ignoriert_die_gekauften_phrasen() {
        let nodes = vec![knopf("Save")];
        let deep = resolve_deep_with(
            &nodes,
            "Save",
            false,
            vec!["Something else".to_string()],
            Some("stub · remembered".to_string()),
            None,
            None,
        );
        let choice = deep.choice.expect("exact label must be found");
        assert_eq!(choice.node.label, "Save");
        assert!(deep.phrases.is_empty(), "no phrase was needed");
        assert!(deep.label.is_none(), "and no model may be claimed");
        assert!(deep.expand_ms.is_none());
    }
}
