//! `rustdive run` — one goal in one pass, with a postcondition.
//!
//! This is the smallest complete agent step: see, rank, check risk,
//! act, check whether it worked.
//!
//! Two deciders, in this order:
//!   1. the heuristic — 17 to 73 µs, covers literal hits
//!   2. the embedding — around 60 ms, only if 1 finds nothing and only
//!      with sufficient distance to the second candidate
//!
//! Both deciders have lived in `task::resolve` since the rework — the
//! same function that the chain and the service use. What stays here is
//! the measurement and the output; what gets chosen is no longer decided
//! in three places.
//!
//! Three answers leave that one place, not two: one element, a miss, or a tie —
//! the best score shared by several elements, which names none of them. A tie
//! ends this command before the gate and before any press, and the sentence it
//! prints names two or three of them and counts the rest. The reason it is the
//! third answer and not a kind of miss: a miss means "there is nothing here", and
//! this means "there are 291 of them" — the goal was too wide, not absent.
//!
//! The postcondition is the part that separates "correct" from "looked
//! correct": after the action the intent hash is rebuilt. If nothing
//! changed, the click was a silent no-op — and that is reported, not
//! swallowed. It holds for both deciders alike: even a model with a good
//! margin can be wrong, and then it has to be visible.
//!
//! `--pixels` adds one more decider at the very end, and only when the tree has
//! no candidate at all: the screen as a picture. OCR first (exact rectangles, no
//! model), then the vision role if one is configured. The action is a click at
//! the rectangle's centre, because there is no element to press.
//!
//! A pixel press gets a second, independent postcondition: the window's text is
//! read again and the two sets are compared. If the words changed, the click did
//! something — green. If they did not, the answer is "unverified" and not red:
//! OCR is conservative, a menu that opens with no new text reads exactly like a
//! click that did nothing, and a red would claim an observation nobody made.
//!
//! Three guards sit around that press, and each of them refuses rather than
//! guesses: the click is posted only if the app is still the frontmost one and
//! the window is still where the capture found it (global coordinates land on
//! whatever is in front), the second read counts only if it came from that same
//! window (another window's words differ by definition and would win a green for
//! nothing), and the tree contributes nothing to a pixel verdict (on a canvas it
//! reports a focus change, and a focus change is not about the thing clicked).

use rustdive_core::{Decision, Node, Platform, Risk, SceneSnapshot};

use crate::see::Stage;
use crate::task::{self, Miss};

/// What `run` decided to do, from either channel.
///
/// One shape for both paths: the gate, the brake and the postcondition are the
/// same questions whichever way the node was found, and two structs would be two
/// chances for them to drift apart.
struct Pick {
    node: Node,
    /// What the element is called on the screen — the string the ranker matched.
    ///
    /// Not `node.label`: measured, in a Finder window with 1200 files 3 of 918
    /// rankable elements carry a label while 291 carry their file name in
    /// `value`, so a report built from the label printed `""` for a file it had
    /// found correctly (docs/measurements/text.md).
    name: String,
    risk: Risk,
    decision: Decision,
    /// The line under "Source".
    source: String,
    /// What the screen looked like before the click, when the node came from
    /// pixels. `None` means: there is an element to press.
    pixels: Option<PixelBefore>,
}

/// The before-look of a pixel press: geometry, the image, and the text.
struct PixelBefore {
    frame: crate::see::Frame,
    capture: rustdive_mac::screen::Capture,
    /// The window's words before the click — the thing the postcondition
    /// compares against.
    text: crate::see::TextSet,
}

pub fn run(pid: i32, goal: &str, confirm: bool, settle_ms: u64) -> bool {
    run_with(pid, goal, confirm, settle_ms, false)
}

/// The tree's choice in the shape the rest of `run` works with.
fn tree_pick(c: &task::Choice<'_>) -> Pick {
    Pick {
        node: c.node.clone(),
        name: c.name.to_string(),
        risk: c.risk,
        decision: c.decision,
        source: c.source(),
        pixels: None,
    }
}

/// A real mouse click at the centre of a tree node — the fallback for a control
/// whose AX action is missing or was a silent no-op (web controls, canvases).
fn click_node_centre(
    pid: i32,
    node: &rustdive_core::Node,
    scale: rustdive_core::Scale,
) -> Option<(String, bool)> {
    if !node.enabled || !node.bounds.area().is_finite() || node.bounds.area() <= 0.0 {
        return None;
    }
    if !in_front(rustdive_mac::ax::frontmost_pid(), pid) {
        return None;
    }
    let Ok(scale) = scale.validate() else {
        return None;
    };
    let factor = scale.factor;
    let c = node.bounds.center();
    let (x, y) = (c.x / factor, c.y / factor);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let sent = rustdive_mac::input::click_at(x, y);
    let _ = crate::serve::journal_direct(
        rustdive_core::journal::Kind::Act,
        format!(
            "pid={pid} id={} action=click at={x:.0},{y:.0} posted={sent}",
            node.id.0
        ),
    );
    Some((format!("click {x:.0},{y:.0} pt"), sent))
}

/// One goal in one pass, with `--pixels` deciding whether the screen may stand in
/// for the tree.
pub fn run_with(pid: i32, goal: &str, confirm: bool, settle_ms: u64, pixels: bool) -> bool {
    // The service first. It keeps the connection to every app and the
    // embedding cache warm; measured that is 3 to 8 ms against 37 ms from
    // a freshly started process. If none runs, it continues directly as
    // before — the service is a shortcut, not a requirement.
    //
    // Not with `--pixels`: the service knows the tree and nothing about the
    // screen, so it would answer a question this call did not ask.
    if !pixels && let Some(done) = crate::serve::run_via_daemon(pid, goal, confirm, settle_ms) {
        return done;
    }

    let display = rustdive_mac::display_info();
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Connection to app {pid} failed");
        return false;
    };

    // ---- 1. See
    let t_see = std::time::Instant::now();
    let before = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Tree not readable: {e}");
            return false;
        }
    };
    let see_ms = t_see.elapsed().as_secs_f64() * 1000.0;
    let snap_before = SceneSnapshot::seal_with(
        Platform::MacOs,
        display,
        before.nodes.clone(),
        before.degraded || before.truncated,
    );

    // ---- 2. Decide
    //
    // The resolution lives in `task::resolve` — the same function that
    // the chain and the service use. What stays here is the measurement
    // and the output: the numbers under "See" and "Rank" are what the
    // user compares, and they arise at the call site.
    // The tree's answer, or — with `--pixels` — the screen's. Both arrive as a
    // `Pick`, so the gate, the brake and the postcondition below run over one
    // shape and cannot drift apart by which path found the node.
    //
    // A robot check on the screen is a page widget, not a tree node: the browser's
    // tab title can carry the same word ("rd_captcha.html") and win the tree rank
    // while the checkbox itself stays invisible to Accessibility. The screen is
    // asked first for such a goal, so "click the captcha away" reaches the
    // checkbox and not the tab — and without paying an expansion round trip for
    // a goal the tree was never going to match.
    let captcha = if pixels && captcha_goal(goal) {
        captcha_pick(pid, goal)
    } else {
        None
    };
    let t_rank = std::time::Instant::now();
    // Tree first, the menu bar only when the tree has no answer — and the bar
    // before the model. An exact menu title is stronger evidence than a cosine
    // score: asked for "Neues Fenster" in a TextEdit whose only window was a
    // document called "fd.txt", path 2 offered that window with 0.613 and a
    // margin of 0.247, which is a confident wrong answer. Only the gate stopped
    // it. So the embedding stage runs after the bar has been read, never before.
    //
    // Reading the bar costs 7 to 10 ms warm, so it is read on a miss rather
    // than on every run.
    let (nodes, menus_read) = if captcha.is_some() {
        (before.nodes.clone(), 0)
    } else {
        task::candidates(&handle, &before.nodes, goal)
    };
    // With the screen as backup, the tree is asked without the expansion round
    // trip first: a canvas or CAPTCHA goal the tree cannot name must not pay a
    // chat-model call before the 150 ms OCR. The expansion only runs when the
    // screen answers nothing either.
    let quick = if captcha.is_none() && pixels {
        Some(task::resolve_deep_with(
            &nodes,
            goal,
            true,
            Vec::new(),
            None,
            None,
            None,
        ))
    } else {
        None
    };
    let resolved = if captcha.is_none() && !pixels {
        Some(task::resolve_expanded_deep(&nodes, goal, true))
    } else {
        None
    };
    let rank_us = t_rank.elapsed().as_secs_f64() * 1_000_000.0;

    let pick = if let Some(p) = captcha {
        p
    } else if let Some(q) = &quick {
        match q.verdict() {
            task::Outcome::One(c) => tree_pick(&c),
            // Several elements scored the same, so the words do not name one of them.
            // Two doubtful answers do not make one good one, so `--pixels` does not
            // step in here either: the screen would rank the same file list again.
            task::Outcome::Shared(tie) => return shared(&tie, pixels),
            // The tree had no confident answer — including the case where its
            // weak candidates were too close to call. The pixel stages carry their
            // own confidence gate, so the screen is asked as well: a canvas, a
            // CAPTCHA or a web surface can be the one place the target exists.
            task::Outcome::Missed(miss) => match by_pixels(pid, goal) {
                Ok(p) => p,
                Err(why) => {
                    // The screen did not help either. Now the phrasing expansion
                    // gets its turn on the tree, the way it always had before a
                    // miss was final.
                    let deep = task::resolve_expanded_deep(&nodes, goal, true);
                    match deep.verdict() {
                        task::Outcome::One(c) => tree_pick(&c),
                        task::Outcome::Shared(tie) => return shared(&tie, pixels),
                        task::Outcome::Missed(_) => {
                            println!("Goal not found: {goal:?}");
                            if let Some(note) = miss_note(&miss) {
                                println!("{note}");
                            }
                            eprintln!("{why}");
                            return false;
                        }
                    }
                }
            },
        }
    } else if let Some(r) = &resolved {
        match r.verdict() {
            task::Outcome::One(c) => tree_pick(&c),
            task::Outcome::Shared(tie) => return shared(&tie, pixels),
            task::Outcome::Missed(miss) => {
                println!("Goal not found: {goal:?}");
                if let Some(note) = miss_note(&miss) {
                    println!("{note}");
                }
                return false;
            }
        }
    } else {
        unreachable!("a pick came from the screen, a captcha, or the tree above")
    };

    let node = &pick.node;
    println!("Goal     {} {:?}", node.role_short(), pick.name);
    println!("Source   {}", pick.source);
    println!("Risk     {} → {}", pick.risk.tag(), pick.decision.tag());
    println!("See      {see_ms:.1} ms · rank {rank_us:.0} µs");
    if menus_read > 0 {
        println!("Menu     {menus_read} items read");
    }

    // ---- 3. Gate
    //
    // `Preview` and `Ask` both stop, and `--confirm` answers neither of
    // them. The difference is the information: `Preview` means I know
    // what this is and it is too dangerous. `Ask` means I do not know.
    // A switch on the command line is not an answer to a question that
    // goes to the human — otherwise `--confirm` would be a license for
    // everything the heuristic does not understand.
    let decision = pick.decision;
    // A disabled item is not a risk question. `AXPress` answers with success
    // and does nothing; that would be a silent no-op reported as an action.
    if !node.enabled {
        eprintln!("Gate: the item is disabled — pressing it would do nothing.");
        return false;
    }
    // A spoken or typed command is already the person's decision: the table's
    // "unknown" and "irreversible" no longer block it. Only a policy rule
    // refuses outright. Without --confirm the run stays a dry preview.
    if decision == Decision::Forbidden {
        eprintln!("Gate: the policy forbids this — nothing pressed.");
        return false;
    }
    if !confirm {
        println!();
        println!("Dry run. With --confirm it presses.");
        return true;
    }

    // The brake covers every path that can press, not only the service. A stop
    // that one command honours and the next ignores is no stop — and this is the
    // command an agent calls in a loop.
    if crate::serve::brake_is_set() {
        eprintln!("Stopped — nothing pressed. Clear it with `rustdive stop --clear`.");
        return false;
    }

    let front_before = rustdive_mac::ax::frontmost_pid();

    // ---- 4. Act
    //
    // Fail closed before the first side effect: the intent must be in the
    // verifiable journal, and the brake must still be clear. A journal that
    // cannot be written means no action — otherwise an agent leaves no trace.
    if crate::serve::brake_is_set() {
        eprintln!("Stopped — nothing pressed. Clear it with `rustdive stop --clear`.");
        return false;
    }
    if let Err(e) = crate::serve::journal_direct(
        rustdive_core::journal::Kind::Decide,
        format!(
            "intent action=run pid={pid} id={} label={:?} source={} risk={}",
            node.id.0,
            node.label,
            pick.source,
            pick.risk.tag()
        ),
    ) {
        eprintln!("Journal not writable ({e}) — nothing pressed.");
        return false;
    }
    if crate::serve::brake_is_set() {
        eprintln!("Stopped — nothing pressed. Clear it with `rustdive stop --clear`.");
        return false;
    }
    //
    // Two ways to the same element. A tree node has an element and an action;
    // a pixel node has a rectangle and nothing else, so the action is a click at
    // its centre — what a person does there, and the only thing a screen offers.
    let t_act = std::time::Instant::now();
    let mut used_mouse = pick.pixels.is_some();
    let (action, performed) = match &pick.pixels {
        None => {
            // A visible window element is clicked like a hand would: the
            // pointer glides there and the button goes down. Controls with no
            // frame (menu items) and windows that are not in front keep the AX
            // action, which needs neither coordinates nor the front.
            let clickable = node.bounds.area().is_finite() && node.bounds.area() > 0.0;
            let clicked = if clickable {
                click_node_centre(pid, node, scale)
            } else {
                None
            };
            if let Some((click, sent)) = clicked
                && sent
            {
                used_mouse = true;
                (click, true)
            } else {
                // The handle comes from the walk in which the node was found. A
                // second one would be the search a second time — measured 85 ms at
                // 124 nodes, for the same element.
                let outcome = match handle.element(node.id) {
                    Some(element) => match handle.press_resolved(&nodes, node, &element) {
                        Ok(o) => Some((o.action, o.performed)),
                        Err(e) => {
                            if std::env::var_os("RUSTDIVE_AX_DEBUG").is_some() {
                                eprintln!("Action failed: {e}");
                            }
                            None
                        }
                    },
                    None => None,
                };
                match outcome {
                    Some((act, ok)) if ok && !act.is_empty() => (act, ok),
                    Some((act, _)) => (act, false),
                    None => {
                        eprintln!("Element no longer in the tree — nothing pressed.");
                        return false;
                    }
                }
            }
        }
        Some(before) => {
            // A model looked at the image, so seconds passed between the grab
            // and this click. A window that moved in that time turns the
            // rectangle into a click at whatever is there now.
            if !before.capture.still_there() {
                eprintln!("The window moved between capture and click — nothing pressed.");
                return false;
            }
            // And a window that stayed put is still not enough: this click posts
            // global coordinates, so it lands on whatever is in front, and 0.3 s
            // or more passed since the capture. A banner, a dialog or an alt-tab
            // fits in that easily, and then the run would report on a window it
            // never touched. Every other click path here asks this question
            // first; a pixel press has to ask it too.
            let front = rustdive_mac::ax::frontmost_pid();
            if !in_front(front, pid) {
                let who = match front {
                    Some(other) => format!("pid {other} is in front"),
                    None => "no front app could be read".to_string(),
                };
                eprintln!(
                    "Front    {who}, the click was for pid {pid} — nothing pressed. \
                     Bring it forward and run again."
                );
                return false;
            }
            if crate::serve::brake_is_set() {
                eprintln!("Stopped — nothing clicked. Clear it with `rustdive stop --clear`.");
                return false;
            }
            let point = before.frame.to_points(node.bounds.center());
            let sent = rustdive_mac::input::click_at(point.x, point.y);
            (format!("click {:.0},{:.0} pt", point.x, point.y), sent)
        }
    };
    let act_ms = t_act.elapsed().as_secs_f64() * 1000.0;
    let _ = crate::serve::journal_direct(
        rustdive_core::journal::Kind::Act,
        format!("pid={pid} action={action} posted={performed}"),
    );
    println!("Action   {action} in {act_ms:.1} ms · sent {performed}");
    if !performed {
        eprintln!("The action was not accepted.");
        return false;
    }

    // ---- 5. Postcondition
    //
    // Two channels, and they are not the same evidence, so which of them may
    // decide depends on the press. A tree press is judged by the tree: look
    // until something shows up, instead of sleeping and then looking once — one
    // definition of "worked", in `postcondition`, so that the direct path and
    // the service do not drift apart. A pixel press is judged by the window's
    // words alone, because there is no element to watch — and because the tree
    // knows nothing about the thing that was clicked: on a canvas inside a page
    // it reports a focus change, and a focus change would turn a click into
    // green for moving the keyboard somewhere.
    //
    // Without an expectation: there is none here. The goal comes from the
    // ranker, and that one knows no target state — it only knows which node
    // is meant. So what "worked" means is decided by the signals.
    let text = match &pick.pixels {
        None => None,
        Some(before) => second_look(pid, before, settle_ms),
    };

    // The pixel verdict is the window's words; the tree is context only and
    // is not worth waiting the whole settle budget for.
    let tree_budget = if pick.pixels.is_some() { 80 } else { settle_ms };
    let mut tree = if snap_before.nodes.is_empty() {
        println!(
            "Check    no Accessibility node in this app · the click left nothing there to \
             read"
        );
        None
    } else {
        match crate::postcondition::check(
            &handle,
            &snap_before,
            node.id,
            front_before,
            tree_budget,
            None,
        ) {
            Ok(v) => {
                print_tree_check(&v, tree_budget);
                Some(v)
            }
            Err(e) => {
                eprintln!("Postcondition not measurable: {e}");
                None
            }
        }
    };

    // A press that reported success and moved nothing gets the other way once:
    // the mouse after an AX press, the AX action after a click that landed
    // without effect. The retry is a new side effect: the brake, the policy and
    // the journal intent are asked again before it, so a stop or a deny that
    // arrives after the first press also stops the retry.
    if !pick.pixels.is_some() && !tree.as_ref().is_some_and(|v| v.ok()) {
        let mut retried = false;
        match retry_gate(pid, node, &nodes) {
            Err(refusal) => eprintln!("{refusal}"),
            Ok(()) if used_mouse => {
                if let Some(element) = handle.element(node.id)
                    && let Ok(o) = handle.press_resolved(&nodes, node, &element)
                    && o.performed
                {
                    println!("Retry    {} after a click without effect", o.action);
                    retried = true;
                }
            }
            Ok(()) => {
                if let Some((click, sent)) = click_node_centre(pid, node, scale)
                    && sent
                {
                    println!("Retry    {click} after an AX press without effect");
                    retried = true;
                }
            }
        }
        if retried
            && !snap_before.nodes.is_empty()
            && let Ok(again) = crate::postcondition::check(
                &handle,
                &snap_before,
                node.id,
                front_before,
                settle_ms,
                None,
            )
        {
            print_tree_check(&again, settle_ms);
            tree = Some(again);
        }
    }

    if let Some((ms, change, _)) = text.as_ref() {
        println!("Text     {ms:.0} ms · {}", change.summary());
    }

    // The rule, in one place: green only if a channel saw the step land — and
    // only the channel that belongs to this press may count. For a pixel press
    // the tree is context: on an app that has a tree but no candidate for the
    // goal, a click on a canvas moves the keyboard focus, and `Verdict::ok()`
    // counts that. It is not evidence about the thing that was clicked.
    let pixel_press = pick.pixels.is_some();
    let (tree_ok, signal) = (
        tree.as_ref().map(|v| v.ok()),
        text.as_ref().map(|(_, change, _)| change.signal()),
    );
    if pixel_press && let Some(moved) = tree_ok {
        println!(
            "Tree     {} · context only, a pixel press is judged by the window's text",
            if moved { "moved" } else { "same" }
        );
    }
    if took_effect(pixel_press, tree_ok, signal) {
        let why = if pixel_press {
            "the window's text changed"
        } else {
            "the tree moved"
        };
        println!("Result green — {why}.");
        return true;
    }

    // A press on an element the tree knows is judged by the tree, and there a red
    // is a real observation: the element exists, and nothing about it moved.
    if !pixel_press {
        println!(
            "Result red — silent no-op. That is the case a click without a \
             postcondition does not notice."
        );
        return false;
    }

    // A pixel press is different. Nothing in the tree knew that element, so a red
    // would claim an observation nobody made; and the tree cannot make it green
    // either. What is left is the window's words, and where they say nothing the
    // answer is the absence of evidence.
    let reason = match signal {
        Some(crate::see::Signal::Unchanged) => {
            "the window's words are the same before and after".to_string()
        }
        Some(crate::see::Signal::NoSignal) => "no text could be read to compare".to_string(),
        Some(crate::see::Signal::OtherWindow) => {
            "the window that answered is not the one that was clicked".to_string()
        }
        // `Changed` returns green above; `None` means the second look failed.
        Some(crate::see::Signal::Changed) | None => {
            "the window could not be read again".to_string()
        }
    };
    println!("Result unverified — {reason}.");
    if matches!(
        signal,
        Some(crate::see::Signal::Unchanged) | Some(crate::see::Signal::NoSignal)
    ) {
        // Only for a read of the same window: for another window, or no read at
        // all, "OCR is conservative" is not the reason there is no verdict.
        println!(
            "         That is not proof the click did nothing: OCR is conservative, and a \
             menu that opens without new words reads the same."
        );
    }
    if let Some((_, _, shown)) = text.as_ref()
        && !shown.is_empty()
    {
        println!("{shown}");
    }
    false
}

/// Checks before a retry press: brake, policy, journal intent, brake again.
///
/// The first press passed these; the retry is a second side effect and may not
/// inherit its permission. Re-assessing from the tree also refreshes the risk
/// context instead of trusting the decision cached before the first press.
fn retry_gate(pid: i32, node: &Node, nodes: &[Node]) -> Result<(), String> {
    let (risk, decision) = task::assess(node, nodes);
    crate::guard::before(
        risk,
        decision,
        "pressed",
        format!(
            "intent action=retry pid={pid} id={} role={} risk={}",
            node.id.0,
            node.role_short(),
            risk.tag()
        ),
    )
}

/// The second look for a pixel press: the window again, then the sets.
///
/// Returns the timing, the difference, and — only when the two sets are the same
/// window and comparable — the sets as text, for a person who wants to see what
/// was compared.
fn second_look(
    pid: i32,
    before: &PixelBefore,
    budget_ms: u64,
) -> Option<(f64, crate::see::Change, String)> {
    // A web view paints a click result a frame or two later; one immediate OCR
    // pass read the old words and reported a solved CAPTCHA as unverified.
    // Poll within the settle budget until the words move.
    let t = std::time::Instant::now();
    let budget = std::time::Duration::from_millis(budget_ms.clamp(120, 2000));
    loop {
        let Ok(second) = crate::see::look_again(pid, None) else {
            eprintln!("Second look failed — the window could not be read again.");
            return None;
        };
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        // The window the click was aimed at, not merely the process: a click that
        // opens a document hands back a different window, whose words would differ
        // from the first set by definition and would win a green for nothing.
        let change = crate::see::compare_in(&before.text, &before.capture.window, &second);
        let still_there = matches!(
            change.signal(),
            crate::see::Signal::Unchanged | crate::see::Signal::NoSignal
        );
        if !still_there || t.elapsed() >= budget {
            let mut shown = String::new();
            if still_there {
                // What it saw, so a person can judge it. The sets are printed on both
                // sides and capped: a window with 400 lines would otherwise bury the
                // verdict it belongs to. Not printed for a different window — those two
                // sets are not comparable, and side by side they would read as if they
                // were.
                shown = text_sets(&before.text, &second.text, 12);
            }
            return Some((ms, change, shown));
        }
        let left = budget.saturating_sub(t.elapsed());
        std::thread::sleep(left.min(std::time::Duration::from_millis(25)));
    }
}

/// The two sets, side by side and capped.
pub(crate) fn text_sets(
    before: &crate::see::TextSet,
    after: &crate::see::TextSet,
    limit: usize,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "         before {} line(s) · after {} line(s)\n",
        before.len(),
        after.len()
    ));
    for (name, set) in [("before", before), ("after", after)] {
        out.push_str(&format!("         {name}:\n"));
        for line in set.lines.iter().take(limit) {
            out.push_str(&format!("           {line}\n"));
        }
        if set.len() > limit {
            out.push_str(&format!("           … {} more\n", set.len() - limit));
        }
    }
    out.trim_end().to_string()
}

/// The tree's numbers, printed whenever it could be read.
fn print_tree_check(verdict: &crate::postcondition::Verdict, settle_ms: u64) {
    println!(
        "Check    {:.1} ms reading in {} access(es) · waited {:.0} ms (upper bound {settle_ms})",
        verdict.read_ms, verdict.attempts, verdict.waited_ms
    );
    println!(
        "  Intent {} · exact {} · target node {} · focus {}",
        if verdict.intent_changed {
            "changed"
        } else {
            "same"
        },
        if verdict.exact_changed {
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
        }
    );
}

/// Is the app we aimed at the one in front?
///
/// A pixel press posts global coordinates, so the answer decides where the click
/// lands. Unknown is not in front: a check that cannot be made is a reason not
/// to press, not a reason to hope.
fn in_front(front: Option<i32>, pid: i32) -> bool {
    front == Some(pid)
}

/// Did the channel that owns this press see the step take effect?
///
/// Modelled on `Verdict::ok`: an explicit observation decides, and where there is
/// none the answer is not green. Which observation counts depends on the press —
/// the tree for a tree press, the window's words for a pixel press — because a
/// pixel press is about something the tree never knew. The tree is still reported
/// for a pixel press, as context and nothing more.
///
/// The text channel is deliberately weaker in both directions: it can promote to
/// green, never demote to red, because a set of words that did not change is the
/// absence of a signal, not a signal of absence.
fn took_effect(pixel_press: bool, tree: Option<bool>, text: Option<crate::see::Signal>) -> bool {
    if !pixel_press && tree == Some(true) {
        return true;
    }
    text.and_then(crate::see::Signal::decides) == Some(true)
}

/// The tie, in the three lines `run` prints — and the answer: nothing is pressed.
///
/// A function and not a branch, because it is the one place in `run` that ends
/// without a press and without a miss, and a test can hold the answer to account.
/// `--pixels` is named in the message but does not change the answer: the screen
/// would rank the same rows again, and a click at the centre of a guess is worse
/// than no click.
fn shared(tie: &task::Tie, pixels: bool) -> bool {
    println!("Goal     {}", tie.headline());
    println!("Among    {}", tie.named_line());
    println!("Do       {}", tie.advice());
    if pixels {
        eprintln!(
            "--pixels not used: the tree offered several elements at one score. \
             Nothing on the screen was ranked."
        );
    }
    false
}

/// The screen's answer, when the tree had none.
///
/// OCR always — it costs 230 ms and needs no endpoint. The vision role only when
/// one is configured. A refusal here names the line that would configure one: a
/// pixel press that silently does nothing is worse than a message.
fn by_pixels(pid: i32, goal: &str) -> Result<Pick, String> {
    let (role, _) = crate::see::configured();
    // OCR first: 230 ms, no model. The vision role is asked only when the text
    // on the window did not already name the goal — a caption round trip is
    // seconds, and a CAPTCHA's words are exactly what OCR reads.
    let first = crate::see::look(pid, Some(goal), false)?;
    let first_ocr_found = first.ocr_found;
    match pick_from_look(first, goal, role.as_ref(), first_ocr_found) {
        Ok(pick) => Ok(pick),
        Err(without_vision) => {
            let Some(_) = role.as_ref() else {
                return Err(without_vision);
            };
            // A caption round trip on a full Retina window was measured at 24
            // to 52 s on this Mac — never a live step. A window OCR already
            // read text from is not a pure icon surface, so the slow model is
            // asked only when OCR read nothing at all.
            // A grounding model is fast enough for a live step when the image
            // prefix is cached (0.74–0.76 s warm measured), so it may answer
            // even when OCR read other text on the window. A caption round
            // trip on a full Retina window was measured at 24 to 52 s — never
            // a live step — so caption and embed stay restricted to windows
            // where OCR read nothing at all.
            let ground = role
                .as_ref()
                .is_some_and(|m| crate::see::Kind::of(m) == crate::see::Kind::Ground);
            if first_ocr_found > 0 && !ground {
                return Err(without_vision);
            }
            let second = crate::see::look(pid, Some(goal), true)?;
            let ocr_found = second.ocr_found;
            pick_from_look(second, goal, role.as_ref(), ocr_found)
                .map_err(|with_vision| format!("{with_vision}\nOCR alone: {without_vision}"))
        }
    }
}

/// Ranks what one look produced. Split from [`by_pixels`] so the OCR-only look
/// and the look with the vision role go through the same ranking, gate and
/// confidence checks.
fn pick_from_look(
    look: crate::see::Look,
    goal: &str,
    role: Option<&crate::config::Model>,
    ocr_found: usize,
) -> Result<Pick, String> {
    println!(
        "Pixels   {}x{} px · {} of {} text line(s) became elements in {:.0} ms",
        look.frame.pixels.0, look.frame.pixels.1, ocr_found, look.lines, look.ocr_ms
    );
    if let Some(asked) = &look.asked {
        println!("Vision   {asked}");
    }
    if let Some(note) = &look.note {
        eprintln!("Note     {note}");
    }

    if crate::see::stage(ocr_found, role) == Stage::None {
        return Err(format!(
            "No pixel path: no text could be read on this window and no vision role is \
             configured.\nSet one with: {}",
            crate::see::CONFIG_LINE
        ));
    }
    if look.nodes.is_empty() {
        return Err(match &look.note {
            Some(note) => format!("No pixel candidate. {note}"),
            None => "No pixel candidate on this screen.".to_string(),
        });
    }

    // `embed` mode has already ranked and thresholded; the same
    // `vector::assess` that path 2 uses decided, so it is not asked twice.
    if let Some(conf) = look.confidence {
        if !conf.confident {
            return Err(format!(
                "Image comparison is not sure enough: best {:.3}, margin {:.3} — I do not click.",
                conf.best, conf.margin
            ));
        }
        let nodes = look.nodes;
        let node = match nodes.first() {
            Some(n) => n.clone(),
            None => return Err("No pixel candidate on this screen.".to_string()),
        };
        let (risk, decision) = task::assess(&node, &nodes);
        return Ok(Pick {
            source: format!(
                "pixels · image {:.3} · margin {:.3} · {} candidate(s)",
                conf.best,
                conf.margin,
                nodes.len()
            ),
            name: node.label.clone(),
            node,
            risk,
            decision,
            pixels: Some(PixelBefore {
                frame: look.frame,
                capture: look.capture,
                text: look.text,
            }),
        });
    }

    // The tree's ranker and gate, over pixel nodes. It is the same function that
    // ranked the tree, so a label that would have matched an AXButton matches an
    // OCR line the same way.
    let ranked = look.nodes.len();
    let outcome = task::outcome(&look.nodes, goal, true);
    let (node, source) = match outcome {
        task::Outcome::One(c) => (c.node.clone(), format!("pixels · {}", c.source())),
        // One score on several lines: the screen does not separate them either,
        // and a click at the centre of a guess is worse than no click — unless
        // the words the person said appear in exactly one line.
        task::Outcome::Shared(tie) => match ocr_text_hit(&look.nodes, goal) {
            Some(n) => (n.clone(), format!("pixels · text hit for {goal:?}")),
            None => {
                return Err(format!(
                    "No pixel candidate for {goal:?}: {} · {}\n\
                     {ranked} text line(s) on the window were ranked.",
                    tie.headline(),
                    tie.advice()
                ));
            }
        },
        task::Outcome::Missed(miss) => match ocr_text_hit(&look.nodes, goal) {
            Some(n) => (n.clone(), format!("pixels · text hit for {goal:?}")),
            None => {
                return Err(format!(
                    "No pixel candidate for {goal:?}: {miss}\n\
                     {ranked} text line(s) on the window were ranked."
                ));
            }
        },
    };
    let (risk, decision) = task::assess(&node, &look.nodes);
    Ok(Pick {
        name: node.label.clone(),
        node,
        risk,
        decision,
        source,
        pixels: Some(PixelBefore {
            frame: look.frame,
            capture: look.capture,
            text: look.text,
        }),
    })
}

/// Whether the goal asks for the robot check on screen.
///
/// "Captcha" is a loanword speech recognizers rarely know: German mouths it as
/// "Picture", "Fleck", "Frage" or "Kaptscha". A dismissive click towards
/// something picture- or spot-like counts too, because the only visible robot
/// check on a page is what a person clicks away.
fn captcha_goal(goal: &str) -> bool {
    const SOFT: &[&str] = &[
        "picture", "pictures", "bild", "bilder", "image", "images", "photo", "photos", "foto",
        "fotos", "fleck", "flecken", "rätsel", "raetsel", "puzzle",
    ];
    const CLICKY: &[&str] = &[
        "klick", "klicke", "klicken", "click", "clicke", "clicken", "tap", "tippe", "tippen",
        "drück", "drueck", "drücke", "druecke", "press", "lös", "loes", "solve", "check",
    ];
    const DISMISS: &[&str] = &[
        "weg", "away", "dismiss", "close", "schliess", "schließ", "entfern", "remove", "kill",
    ];
    // A window, a tab, a button: a dismissive click on one of those is not the
    // robot check, even when the sentence contains both "click" and "away".
    const UI_NOUNS: &[&str] = &[
        "fenster",
        "window",
        "tab",
        "tabs",
        "reiter",
        "knopf",
        "button",
        "menü",
        "menu",
        "menue",
        "datei",
        "file",
        "ordner",
        "folder",
        "app",
        "programm",
        "program",
        "seite",
        "page",
        "dialog",
        "popup",
        "hinweis",
        "banner",
        "leiste",
        "toolbar",
        "sidebar",
        "seitenleiste",
    ];
    let words: Vec<String> = goal
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let strong = words.iter().any(|w| {
        w.contains("captcha")
            || w.contains("capcha")
            || w.contains("roboter")
            || w.contains("robot")
            || w.contains("verif")
    });
    let soft = words.iter().any(|w| SOFT.contains(&w.as_str()));
    let clicky = words
        .iter()
        .any(|w| CLICKY.iter().any(|p| w == p || w.starts_with(p)));
    let dismiss = words
        .iter()
        .any(|w| DISMISS.iter().any(|p| w == p || w.starts_with(p)));
    let ui = words.iter().any(|w| UI_NOUNS.contains(&w.as_str()));
    strong || (clicky && (soft || (dismiss && !ui)))
}

/// A file name or a web address, not the label of a control: a browser's tab
/// title or sidebar entry can carry "captcha" in its name while the checkbox
/// the person means is elsewhere on the page.
fn looks_like_address(label: &str) -> bool {
    let low = label.to_lowercase();
    low.contains(".html")
        || low.contains(".htm")
        || low.contains("://")
        || low.contains("www.")
        || low.contains(".com")
        || low.contains(".org")
        || low.contains(".net")
}

/// One line on the window that is the robot check, and not one already solved.
fn is_captcha_line(label: &str) -> bool {
    const SOLVED: &[&str] = &[
        "gelöst",
        "geloest",
        "erfolgreich",
        "solved",
        "verified",
        "bestätigt",
        "bestaetigt",
        "success",
    ];
    let low = label.to_lowercase();
    if SOLVED.iter().any(|s| low.contains(s)) {
        return false;
    }
    low.contains("captcha")
        || low.contains("capcha")
        || low.contains("roboter")
        || low.contains("robot")
        || low.contains("verify you are human")
        || low.contains("are you human")
        || low.contains("human verification")
}

/// The sentence a robot-check checkbox actually shows.
fn is_robot_sentence(label: &str) -> bool {
    let low = label.to_lowercase();
    [
        "kein roboter",
        "not a robot",
        "are you human",
        "verify you are human",
        "human verification",
        "sind sie ein mensch",
        "sind sie kein roboter",
        "i am human",
    ]
    .iter()
    .any(|s| low.contains(s))
}

/// The one robot-check line on the window, if there is one.
///
/// A page can show the word "Captcha" in a heading beside the checkbox text; the
/// checkbox sentence wins when both are present. A solved check is skipped
/// already (`is_captcha_line`), and a file name or tab title is no control.
fn captcha_hit(nodes: &[Node]) -> Option<&Node> {
    let mut hits: Vec<&Node> = nodes
        .iter()
        .filter(|n| is_captcha_line(&n.label) && !looks_like_address(&n.label))
        .collect();
    if hits.len() != 1 {
        hits.retain(|n| is_robot_sentence(&n.label));
    }
    (hits.len() == 1).then(|| hits[0])
}

/// The robot check as a pixel pick: OCR only (230 ms, no model), one line.
///
/// More than one line is not a coin flip: a captcha shows its checkbox text and
/// a status line, and only the first is the control. Both are captured when the
/// goal is not unambiguous, so the pick falls back to the tree rather than
/// guessing between them.
fn captcha_pick(pid: i32, goal: &str) -> Option<Pick> {
    let look = crate::see::look(pid, Some(goal), false).ok()?;
    println!(
        "Pixels   {}x{} px · {} of {} text line(s) became elements in {:.0} ms",
        look.frame.pixels.0, look.frame.pixels.1, look.ocr_found, look.lines, look.ocr_ms
    );
    let node = captcha_hit(&look.nodes)?.clone();
    let (risk, decision) = task::assess(&node, &look.nodes);
    Some(Pick {
        name: node.label.clone(),
        node,
        risk,
        decision,
        source: format!("pixels · robot check for {goal:?}"),
        pixels: Some(PixelBefore {
            frame: look.frame,
            capture: look.capture,
            text: look.text,
        }),
    })
}

/// A direct OCR text hit: the words the person said appear in exactly one line
/// on the window. Bridges speech noise and inflection ("robot" vs "Roboter"),
/// and maps the everyday word "captcha" to the words a CAPTCHA actually shows.
fn ocr_text_hit<'a>(nodes: &'a [Node], goal: &str) -> Option<&'a Node> {
    const NOISE: &[&str] = &[
        "klick", "clicke", "click", "drück", "drueck", "press", "auf", "den", "die", "das", "der",
        "the", "a", "an", "to", "on", "bitte", "please", "mal", "button", "knopf", "da",
    ];
    let tokens: Vec<String> = goal
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 && !NOISE.contains(w))
        .map(str::to_string)
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut needles = tokens.clone();
    if tokens
        .iter()
        .any(|t| t.starts_with("captcha") || t.starts_with("robot"))
    {
        needles.extend(
            ["robot", "roboter", "captcha", "verif", "verify"]
                .iter()
                .map(|s| s.to_string()),
        );
    }
    let mut hits = Vec::new();
    for node in nodes {
        let label = node.label.to_lowercase();
        if needles.iter().any(|n| label.contains(n.as_str())) && !hits.contains(&node) {
            hits.push(node);
        }
    }
    (hits.len() == 1).then(|| hits[0])
}

/// The reason no node was chosen — in the wording that
/// `run` shows.
///
/// `Miss` carries the numbers, the words stand here: the chain says the
/// same thing differently, and both texts were already different before
/// the rework. What is shared is the decision, not the sentence.
fn miss_note(miss: &Miss) -> Option<String> {
    Some(match miss {
        // Without path 2 there was never a second attempt — then there is
        // nothing to explain either.
        Miss::NotAsked => return None,
        Miss::Nothing => "Path 2 returned no candidate.".to_string(),
        Miss::Unavailable(e) => format!("Path 2 not available: {e}"),
        Miss::Insecure {
            best,
            score,
            margin,
            hits,
        } => format!(
            "Path 2 found {best:?} with {score:.3}, but margin only {margin:.3} — too \
             close, I do not act. Candidates: {}",
            hits.iter()
                .map(|(l, s)| format!("{l}={s:.3}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tie ends `run` before the gate, before the brake and before any press.
    ///
    /// The answer is the point: `shared` returns `false` whatever `--pixels`
    /// says, so no branch below it — the gate, the brake, the action — is
    /// reached. And the thing that would have been pressed does not exist: the
    /// two-way shape of the same finding is an `Err`, so a caller that forgot
    /// this branch still holds nothing to press.
    #[test]
    fn a_tie_stops_run_without_a_press() {
        let tie = task::Tie {
            kind: task::TieKind::Score(45),
            named: vec![
                ("TextField".to_string(), "f1.txt".to_string()),
                ("TextField".to_string(), "f77.txt".to_string()),
                ("TextField".to_string(), "notiz.txt".to_string()),
            ],
            total: 291,
        };
        assert!(!shared(&tie, false), "a tie is not a run that happened");
        assert!(!shared(&tie, true), "and `--pixels` does not lift it");
        assert!(
            task::Outcome::Shared(tie.clone()).into_result().is_err(),
            "there is no element to press"
        );

        // What the message says: the score, the names, the count, and what a
        // person can do about it.
        let line = tie.named_line();
        assert!(
            line.contains("f1.txt") && line.ends_with("and 288 more"),
            "{line}"
        );
        assert!(
            tie.headline().contains("291 element(s) score 45"),
            "{}",
            tie.headline()
        );
        assert!(
            tie.sentence().contains("rustdive plan"),
            "{}",
            tie.sentence()
        );
    }

    #[test]
    fn the_two_sets_print_side_by_side_and_capped() {
        let set = |lines: &[&str]| crate::see::TextSet {
            lines: lines.iter().map(|l| (*l).to_string()).collect(),
        };
        let both = set(&["bearbeiten", "datei"]);
        let expected = r"         before 2 line(s) · after 2 line(s)
         before:
           bearbeiten
           datei
         after:
           bearbeiten
           datei";
        assert_eq!(text_sets(&both, &both, 12), expected);

        // A long window is capped and says how much it left out, so a person
        // reads the verdict above the sets instead of scrolling past them.
        let long = crate::see::TextSet {
            lines: (0..30).map(|i| format!("line {i:02}")).collect(),
        };
        let capped = text_sets(&long, &both, 12);
        assert!(capped.contains("… 18 more"), "{capped}");
    }

    #[test]
    fn a_step_is_green_only_when_a_channel_saw_it_land() {
        use crate::see::Signal;
        // The tree moved: the old evidence for a tree press, unchanged.
        assert!(took_effect(false, Some(true), None));
        // The window's words moved: the only evidence a pixel press can produce.
        assert!(took_effect(true, None, Some(Signal::Changed)));
        assert!(took_effect(false, None, Some(Signal::Changed)));
        // Neither channel can prove a negative, so no combination here is red —
        // and none of these is green.
        assert!(!took_effect(false, Some(false), None));
        assert!(!took_effect(true, Some(false), Some(Signal::Unchanged)));
        assert!(!took_effect(true, None, Some(Signal::Unchanged)));
        // Nothing was read at all: unverified, never green.
        assert!(!took_effect(true, None, Some(Signal::NoSignal)));
        assert!(!took_effect(true, None, Some(Signal::OtherWindow)));
        assert!(!took_effect(true, None, None));
    }

    #[test]
    fn the_tree_cannot_make_a_pixel_press_green() {
        use crate::see::Signal;
        // The case that was wrong: an app with a tree but no candidate for the
        // goal, so the press went over pixels. A click on a canvas moves the
        // keyboard focus, `Verdict::ok()` counts that, and the old rule printed
        // "green — the tree moved" for a click on an element the tree never saw.
        assert!(!took_effect(true, Some(true), Some(Signal::Unchanged)));
        assert!(!took_effect(true, Some(true), None));
        assert!(!took_effect(true, Some(true), Some(Signal::NoSignal)));
        // The same observation on a tree press still decides: there the element
        // is known, and its movement is about the thing that was pressed.
        assert!(took_effect(false, Some(true), None));
    }

    /// Not a test: what the two new checks cost, so the doc's table stays
    /// measured instead of asserted.
    ///
    /// ```text
    /// cargo test -p rustdive probe_check_costs -- --ignored --nocapture
    /// ```
    ///
    /// The frontness check is one `frontmost_pid()`, the window identity check
    /// one window list — the same call `still_there()` already makes, which is
    /// why the pair costs less than a millisecond against a 179 ms look.
    #[test]
    #[ignore]
    fn probe_check_costs() {
        let Some(pid) = rustdive_mac::ax::frontmost_pid() else {
            eprintln!("no front app to measure against");
            return;
        };
        let (mut front, mut list) = (Vec::new(), Vec::new());
        for _ in 0..40 {
            let t = std::time::Instant::now();
            let _ = rustdive_mac::ax::frontmost_pid();
            front.push(t.elapsed().as_secs_f64() * 1e6);
            let t = std::time::Instant::now();
            let _ = rustdive_mac::screen::focused_window(pid);
            list.push(t.elapsed().as_secs_f64() * 1e6);
        }
        front.sort_by(f64::total_cmp);
        list.sort_by(f64::total_cmp);
        eprintln!(
            "frontmost_pid  med {:6.1} µs · {:.1} to {:.1} · n = 40",
            front[20], front[0], front[39]
        );
        eprintln!(
            "focused_window med {:6.1} µs · {:.1} to {:.1} · n = 40 · pid {pid}",
            list[20], list[0], list[39]
        );
    }

    #[test]
    fn the_front_pid_decides_whether_a_pixel_click_is_posted() {
        // A stub, because the real answer changes while this runs: what is being
        // held is that another pid in front is a refusal, not a click.
        assert!(!in_front(Some(92459), 679));
        assert!(in_front(Some(679), 679));
        // Unknown is not in front: a check that cannot be made is a reason not
        // to press, not a reason to hope.
        assert!(!in_front(None, 679));
    }

    #[test]
    fn a_robot_check_goal_finds_the_checkbox_and_not_a_tab() {
        // What the recognizer makes of "Captcha": the picture-like word plus a
        // dismissive verb still names the robot check.
        assert!(captcha_goal("Klick den Picture weg"));
        assert!(captcha_goal("Klick den Fleck schon weg"));
        assert!(captcha_goal("Click the picture away"));
        assert!(captcha_goal("Klick den Captcha weg"));
        assert!(captcha_goal("Click the robot"));
        assert!(captcha_goal("Klicke das Bild weg"));
        assert!(captcha_goal("solve the captcha"));
        // Not every picture sentence is a captcha.
        assert!(!captcha_goal("Öffne das Bild"));
        assert!(!captcha_goal("Move the picture"));
        assert!(!captcha_goal("Klick auf Speichern"));
        assert!(!captcha_goal("Schließe das Fenster"));
        assert!(!captcha_goal("Klick das Fenster weg"));
        assert!(!captcha_goal("Click the tab away"));
    }

    #[test]
    fn a_solved_check_is_not_clicked_again() {
        assert!(is_captcha_line("Ich bin kein Roboter"));
        assert!(is_captcha_line("I'm not a robot"));
        assert!(is_captcha_line("Verify you are human"));
        assert!(!is_captcha_line("Captcha geloest"));
        assert!(!is_captcha_line("Status: erfolgreich"));
        assert!(!is_captcha_line("Status: ausstehend"));
        assert!(!is_captcha_line("Speichern"));
        // A tab title is not the checkbox.
        assert!(looks_like_address("@ rd_captcha.html"));
        assert!(looks_like_address("https://example.com/captcha"));
        assert!(!looks_like_address("Ich bin kein Roboter"));
    }

    #[test]
    fn the_checkbox_sentence_wins_over_a_captcha_heading() {
        use rustdive_core::{NodeId, Rect};
        let line = |label: &str| Node {
            id: NodeId(label.len() as u64),
            role: "AXStaticText".into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        };
        let two = vec![line("Captcha"), line("Ich bin kein Roboter")];
        assert_eq!(
            captcha_hit(&two).map(|n| n.label.as_str()),
            Some("Ich bin kein Roboter")
        );
        let solved = vec![line("Captcha geloest"), line("Status: erfolgreich")];
        assert!(captcha_hit(&solved).is_none());
        let tab = vec![line("@ rd_captcha.html")];
        assert!(captcha_hit(&tab).is_none());
    }

    fn retry_node(label: &str) -> Node {
        use rustdive_core::{NodeId, Rect};
        Node {
            id: NodeId(7),
            role: "AXButton".into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    /// The retry press is refused after a policy deny and after a stop.
    ///
    /// Run in child processes: the policy is a process-wide `OnceLock` and the
    /// brake marker lives under `HOME`, so the parent gives each child its own
    /// temporary home and policy file instead of touching the real ones.
    #[test]
    fn a_retry_never_runs_after_a_stop_or_a_deny() {
        let exe = std::env::current_exe().expect("test binary path");
        let dir = std::env::temp_dir().join(format!("rustdive-retry-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for mode in ["deny", "brake"] {
            let home = dir.join(format!("home-{mode}"));
            let support = home.join("Library/Application Support/rustdive");
            std::fs::create_dir_all(&support).unwrap();
            let policy = dir.join(format!("policy-{mode}.json"));
            let mut cmd = std::process::Command::new(&exe);
            cmd.args([
                "--ignored",
                "--exact",
                "run::tests::retry_gate_child",
                "--nocapture",
            ])
            .env("HOME", &home)
            .env("RUSTDIVE_TEST_MODE", mode);
            if mode == "deny" {
                std::fs::write(&policy, r#"{"deny":[{"label":"Sichern"}]}"#).unwrap();
                cmd.env("RUSTDIVE_POLICY", &policy);
            } else {
                std::fs::write(support.join("stopped"), "stop\n").unwrap();
                cmd.env_remove("RUSTDIVE_POLICY");
            }
            let out = cmd.output().expect("child test runs");
            let log = format!(
                "stdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                out.status.success(),
                "mode {mode} did not refuse the retry: {log}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn retry_gate_child() {
        let mode = std::env::var("RUSTDIVE_TEST_MODE").unwrap_or_default();
        let node = retry_node("Sichern");
        let nodes = vec![node.clone()];
        let refusal = retry_gate(7, &node, &nodes).expect_err("retry refused");
        match mode.as_str() {
            "deny" => assert!(refusal.contains("policy"), "{refusal}"),
            "brake" => assert!(refusal.contains("Stopped"), "{refusal}"),
            other => panic!("unknown mode {other}"),
        }
    }
}
