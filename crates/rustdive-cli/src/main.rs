use std::process::ExitCode;

use rustdive::{
    bench, config, doctor, dump, latency, live, models, plan, press, replay, run, see, serve,
    session, stream, task, watch,
};

/// Exit codes, so a caller can tell three states apart that all used to be 1.
///
///   0   done
///   1   tried and failed
///   64  the call itself was wrong (a missing --pid, an unknown key)
///   69  no service is running (EX_UNAVAILABLE)
///   75  the brake is set (EX_TEMPFAIL) — retrying later is the right answer
///
/// A script that cannot tell them apart retries a stop and gives up on a crash.
const EX_UNAVAILABLE: u8 = 69;
const EX_STOPPED: u8 = 75;

const USAGE: &str = "rustdive - computer use, local. No account, no network, no key.

USAGE
    rustdive doctor [--fix]      Environment, permissions, inference, signature
    rustdive dump [--pid P]      Accessibility tree as JSONL; --all reads every
                                 window, the default is the focused one
    rustdive text [--pid P]      What the window says: one line per thing a person
                                 can read; --focus names the element that takes the
                                 next keystroke, --json gives one object per line
    rustdive watch [--pid P]     Long run over one connection, with percentiles
    rustdive live --pid P        The stream, not the step: one connection, the
                                 tree read continuously, one JSON line per change
                                 (--seconds S, --hz N)
    rustdive stream [--pid P]    The screen as a live stream: capture the front
                                 window, OCR, one JSON line per text change
                                 (--once, --seconds S, --hz N, --json)
    rustdive serve               Service: keeps connections and the cache warm
    rustdive quit                Quit this app session: service, menu, HUD and helpers
    rustdive status              Is the service running, and what does it know
    rustdive trust [--ask]       What the service may do; --ask asks the system
    rustdive latency --pid P ID  How late the system reports a change
    rustdive speech --file FILE  Speech to text, local, via the service
    rustdive say TEXT            Speak a sentence with the system voice. Presses
                                 nothing; no model and no network involved
    rustdive relay --bind ADDR:PORT --pid P [--token T]
                                 A goal from another device: POST /goal with
                                 Authorization: Bearer TOKEN (the session token
                                 by default). The goal runs through the same
                                 brake, gate and journal as a typed one
    rustdive listen [--file F]   Speech as it happens, partial results; without
                                 --file the microphone; --pid acts on the final
                                 result, and only with --confirm. --json prints
                                 one event per line, for a surface that draws it;
                                 --follow keeps one stream open across sentences;
                                 with --interrupt a sentence ends the step in
                                 flight instead of naming a goal
    rustdive stop [--clear]      The brake: nothing is pressed until --clear.
                                 --once ends the step in flight and nothing else
    rustdive pending [--json]    Open approval questions from the service, with
                                 the nonce a person answers by
    rustdive approve NONCE       Answer one from a terminal: allow (default) or
                                 --deny, with --irreversible for that class
    rustdive mark --pid P        A highlight on the screen: --label what to look
                                 at, --goal NAME to mark where an element is,
                                 --shape rect|circle|arrow|line, --color NAME|#hex,
                                 --seconds how long. Presses nothing
    rustdive ask --pid P GOAL    Like plan, but over the service
    rustdive replay              Check the journal: chain, head, last entries
    rustdive models              Which models are there, and how fast
    rustdive ui                  The window: state, brake, models, journal
    rustdive hud                 The floating composer: listens at once, answers
                                 questions, acts on spoken goals in the app in
                                 front — same brake, gate and journal
    rustdive bar                 Menu bar and HUD; ⌥⌘D stops, ⌥⌘R shows it
    rustdive autostart [--off]   Start menu bar and HUD at login, or stop doing that
    rustdive config              Which model endpoint is set, and where it comes from
    rustdive config set --role embed|llm|planner|decider|vision|caption --url HOST:PORT --model NAME \
                                 [--key K] [--kind ground|embed|caption]
    rustdive config unset --role embed|llm|planner|decider|vision|caption
    rustdive workflows           Recorded goals and their steps: list, forget GOAL,
                                 clear
    rustdive jobs                Durable tasks with checkpoints: list, or show ID
                                 (running, paused, blocked, done). Resume with
                                 `rustdive do --pid P --job ID` or --resume
    rustdive mail list [--limit N] [--json]
                                 Newest Mail.app inbox messages through Mail's
                                 scripting interface
    rustdive mail read INDEX|TERM [--json]
                                 One inbox message by index or subject/sender term
    rustdive mail draft --to ADDR --subject S --body TEXT --confirm
                                 Save a draft in Mail.app; never sends
    rustdive mail send --to ADDR --subject S --body TEXT --confirm
                                 Send through Mail.app; without --confirm only a
                                 preview is printed and nothing leaves or is saved
    rustdive scroll --pid P --confirm [--dy -5] [--dx 0] [--at X,Y]
                                 post a wheel event in that window; the middle of
                                 the window unless --at says where
    rustdive drag --pid P --confirm --from X,Y --to X,Y
                                 post a drag. A drag moves things, so it needs the
                                 same --confirm as a press
    rustdive see --pid P         What the pixels show: one JSON object per line,
                                 like dump. OCR first (no model), then the vision
                                 role for what has no text. --json gives one
                                 object with the measurements, --save FILE keeps
                                 the PNG, --goal TEXT focuses the question
    rustdive plan --pid P GOAL   Rank candidates; --semantic takes path 2
    rustdive press --pid P ID    Preview an action; with --confirm run it, unless
                                 the gate asks a human or the target is irreversible
    rustdive run --pid P GOAL    See, rank, check, act, verify. When several
                                 elements score the same it names them and presses
                                 nothing. --pixels falls back to the screen when the
                                 tree has nothing, and clicks the rectangle's centre
    rustdive task --pid P G1 G2  Several acts, each with its own postcondition.
                                 A goal that scores the same on several elements
                                 ends the chain. --yield-ms MS (or --yield-ms=MS)
                                 is how recent a human keystroke has to be for the
                                 chain to stand back (default 1500)
    rustdive do --pid P GOAL     The chat model plans one step per round trip;
                                 --confirm presses, --dry-run plans only, --json
                                 one object per step. Steps may search the web,
                                 open or read a URL, and fall back to OCR and a
                                 grounding model when the tree has no match. A
                                 step whose goal names several elements is
                                 retried once, then refused, not guessed. --job ID
                                 or --resume continues a durable task.
                                 --expect-click JSON runs one trusted native click
                                 with an exact action/observation proof; it cannot
                                 be combined with dry-run, jobs, resume or replay
    rustdive read-ahead --pid P [GOAL]
                                 Warm a trusted planner with one output token;
                                 no action, job or journal. Cold models only;
                                 --force measures even when warm. Local by default;
                                 read_ahead=remote explicitly allows Tailscale
    rustdive rate --pid P GOAL   Clicks per minute: resolve, press, verdict, with
                                 per-stage percentiles. --cold is the control that
                                 drops the tree generation, --no-act presses nothing
    rustdive bench --pid P GOAL  Measure: stages, percentiles, control with --no-act
    rustdive type --pid P --confirm --text TEXT  Type, only into that app, only if in front
    rustdive type --pid P --key NAME   One key: return, tab, escape, backspace, arrows
    rustdive type --pid P --field NAME --text TEXT  Resolve the field by name, focus
                                 it, type, and read the value back with --verify
    rustdive --version | --help

LANGUAGE
    Matching works in any language: the ranker searches the labels of the app
    itself, not a dictionary. Speech takes the system language; RUSTDIVE_LOCALE
    or --locale overrides it, and without either the fallback is en-US.

MODELS
    Six roles, all configurable: `embed` ranks the tree (default: local Ollama
    with embeddinggemma), `llm` is a chat model for wording, questions and
    one-word checks (default: none), `planner` plans `do` steps (falls back to
    `llm`), `decider` answers the one-word intent and safety checks (falls back
    to `llm`), `vision` reads the screen for the pixel path (default: none, and
    no default endpoint on purpose; kind defaults to `ground`), `caption`
    describes a visual-only keyframe for `stream` (default: none, so captioning
    is opt-in). On a 16 GB Mac one 4B chat model for `llm`/`planner` plus a 4B
    grounding `vision` model is the intended local setup; point `planner` at a
    larger host for heavy plans instead of loading a larger model locally.
    Order: environment, then ~/Library/Application Support/rustdive/config.json,
    then local. RUSTDIVE_EMBED_URL / _MODEL / _KEY,
    RUSTDIVE_LLM_URL / _MODEL / _KEY, RUSTDIVE_PLANNER_URL / _MODEL / _KEY,
    RUSTDIVE_DECIDER_URL / _MODEL / _KEY, RUSTDIVE_VISION_URL / _MODEL / _KEY / _KIND
    and RUSTDIVE_CAPTION_URL / _MODEL / _KEY.

POLICY
    A policy file tightens the gate: ~/Library/Application Support/rustdive/policy.json
    or RUSTDIVE_POLICY, with allow/ask/deny rules; it can only make the gate
    stricter, and an unreadable policy fails closed.
";

fn workflows_cmd(args: &[String]) -> Result<(), u8> {
    match args.first().map(String::as_str).unwrap_or("list") {
        "list" | "" => {
            let all = rustdive::workflows::load();
            if all.is_empty() {
                println!("No recorded workflows.");
                return Ok(());
            }
            for (i, w) in all.iter().enumerate() {
                println!("{}. {}", i + 1, w.goal);
                for (j, s) in w.steps.iter().enumerate() {
                    println!("   {}. {} -> {}", j + 1, s.action, s.goal);
                }
            }
            Ok(())
        }
        "forget" | "delete" => {
            let goal = args[1..].join(" ");
            if goal.trim().is_empty() {
                eprintln!("Usage: rustdive workflows forget GOAL");
                return Err(64);
            }
            match rustdive::workflows::delete(&goal) {
                Ok(true) => {
                    println!("Forgot: {goal}");
                    Ok(())
                }
                Ok(false) => {
                    eprintln!("No recorded workflow with that goal.");
                    Err(1)
                }
                Err(e) => {
                    eprintln!("Not forgotten: {e}");
                    Err(1)
                }
            }
        }
        "clear" => match rustdive::workflows::clear() {
            Ok(n) => {
                println!("Forgot {n} recorded workflow(s).");
                Ok(())
            }
            Err(e) => {
                eprintln!("Not cleared: {e}");
                Err(1)
            }
        },
        other => {
            eprintln!("Unknown workflows command: {other}");
            eprintln!("    rustdive workflows [list|forget GOAL|clear]");
            Err(64)
        }
    }
}

fn mail_cmd(args: &[String]) -> Result<(), u8> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let json = args.iter().any(|a| a == "--json");
    match sub {
        "list" => {
            let limit = flag_value(&args[1..], "--limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(10);
            let rows = rustdive::mail::list(limit).map_err(|e| {
                eprintln!("{e}");
                1
            })?;
            if json {
                let items: Vec<_> = rows
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "index": r.index,
                            "subject": r.subject,
                            "sender": r.sender,
                            "date": r.date,
                            "unread": r.unread,
                        })
                    })
                    .collect();
                println!("{}", serde_json::json!(items));
            } else if rows.is_empty() {
                println!("Inbox is empty.");
            } else {
                for r in rows {
                    println!(
                        "{:>2}. {}{} — {} ({})",
                        r.index,
                        if r.unread { "● " } else { "" },
                        r.subject,
                        r.sender,
                        r.date
                    );
                }
            }
            Ok(())
        }
        "read" => {
            let query = positional(&args[1..], &["--json"])
                .next()
                .cloned()
                .unwrap_or_default();
            let query = if query.trim().is_empty() {
                eprintln!("Usage: rustdive mail read INDEX|TERM [--json]");
                return Err(64);
            } else {
                query
            };
            let m = rustdive::mail::read(&query).map_err(|e| {
                eprintln!("{e}");
                1
            })?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "subject": m.subject,
                        "sender": m.sender,
                        "date": m.date,
                        "body": m.body,
                    })
                );
            } else {
                println!("Subject  {}", m.subject);
                println!("From     {}", m.sender);
                println!("Date     {}", m.date);
                println!();
                println!("{}", m.body);
            }
            Ok(())
        }
        "draft" | "send" => {
            let to = flag_value(&args[1..], "--to").unwrap_or_default();
            let subject = flag_value(&args[1..], "--subject").unwrap_or_default();
            let body = flag_value(&args[1..], "--body").unwrap_or_default();
            let kind = if sub == "send" {
                MailEffect::Send
            } else {
                MailEffect::Draft
            };
            let confirm = args.iter().any(|a| a == "--confirm");
            let outcome = mail_effect_guarded(
                &to,
                &subject,
                &body,
                &serve::journal_path(),
                kind,
                confirm,
                |to| match kind {
                    MailEffect::Send => rustdive::mail::send(to, &subject, &body),
                    MailEffect::Draft => rustdive::mail::draft(to, &subject, &body),
                },
            )
            .map_err(|e| {
                let code = e.exit_code();
                eprintln!("{}", e.message());
                code
            })?;
            println!("{outcome}");
            Ok(())
        }
        other => {
            eprintln!("Unknown mail command: {other}");
            eprintln!("    rustdive mail list|read|draft|send");
            Err(64)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MailEffect {
    Draft,
    Send,
}

impl MailEffect {
    fn tag(self) -> &'static str {
        match self {
            MailEffect::Draft => "draft",
            MailEffect::Send => "send",
        }
    }

    fn what(self) -> &'static str {
        match self {
            MailEffect::Draft => "drafted",
            MailEffect::Send => "sent",
        }
    }

    fn base_risk(self) -> rustdive_core::Risk {
        match self {
            MailEffect::Draft => rustdive_core::Risk::Unknown,
            MailEffect::Send => rustdive_core::Risk::Irreversible,
        }
    }
}

#[derive(Debug)]
enum MailError {
    Stopped(String),
    Failed(String),
}

impl MailError {
    fn message(&self) -> &str {
        match self {
            MailError::Stopped(message) | MailError::Failed(message) => message,
        }
    }

    fn exit_code(&self) -> u8 {
        match self {
            MailError::Stopped(_) => EX_STOPPED,
            MailError::Failed(_) => 1,
        }
    }

    fn from_guard(error: rustdive::guard::GuardError) -> MailError {
        match error.kind {
            rustdive::guard::GuardErrorKind::Brake => MailError::Stopped(error.message),
            rustdive::guard::GuardErrorKind::Gate | rustdive::guard::GuardErrorKind::Journal => {
                MailError::Failed(error.message)
            }
        }
    }
}

/// Applies the same policy/brake/intent order to drafts and sends, then journals
/// the outcome. The body is used only by the effect itself: neither its text nor
/// an error that could echo it is written to the journal.
fn mail_effect_guarded(
    to: &str,
    subject: &str,
    body: &str,
    journal: &std::path::Path,
    kind: MailEffect,
    confirm: bool,
    operation: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, MailError> {
    mail_effect_guarded_with(
        to,
        subject,
        body,
        journal,
        rustdive_core::Policy::active(),
        kind,
        confirm,
        rustdive::guard::brake_clear,
        operation,
    )
}

#[allow(clippy::too_many_arguments)]
fn mail_effect_guarded_with(
    to: &str,
    subject: &str,
    body: &str,
    journal: &std::path::Path,
    policy: &rustdive_core::Policy,
    kind: MailEffect,
    confirm: bool,
    brake: impl Fn(&str) -> Result<(), String>,
    operation: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, MailError> {
    let to = rustdive::mail::normalize_recipient(to).map_err(MailError::Failed)?;
    let to = to.as_str();
    let chars = body.chars().count();
    if !confirm {
        return Err(MailError::Failed(format!(
            "Without --confirm nothing is {}. Preview: to {to} · subject {subject:?} · {chars} chars",
            kind.what()
        )));
    }
    let actions = Vec::new();
    let input = rustdive_core::RiskInput {
        role: "Mail",
        subrole: kind.tag(),
        label: kind.tag(),
        value: to,
        actions: &actions,
        dialog_open: false,
        undo_available: false,
    };
    let risk = policy.adjust(&input, kind.base_risk());
    let decision = rustdive_core::decide_with(policy, &input, risk);
    let intent = format!(
        "intent mail {} to={to} subject={subject:?} chars={chars} risk={} decision={}",
        kind.tag(),
        risk.tag(),
        decision.tag()
    );
    let write_intent = |payload: String, what: &str| {
        rustdive_core::journal::append_to(journal, rustdive_core::Kind::Decide, payload)
            .map(|_| ())
            .map_err(|e| format!("Journal not writable ({e}) — nothing {what}."))
    };
    rustdive::guard::before_with(risk, decision, kind.what(), intent, brake, write_intent)
        .map_err(MailError::from_guard)?;

    // AppleScript errors can echo the script, including the message body. Keep
    // the failure visible without copying that stderr into the terminal or a
    // caller's error value; the journal records only the bounded metadata.
    let outcome = operation(to).map_err(|_| {
        MailError::Failed(format!(
            "mail {} failed; no outcome was verified — nothing was retried",
            kind.tag()
        ))
    });
    let result = match &outcome {
        Ok(_) => format!(
            "mail {} to={to} subject={subject:?} chars={chars} result={}",
            kind.tag(),
            kind.what()
        ),
        Err(_) => format!(
            "mail {} to={to} subject={subject:?} chars={chars} result=failed",
            kind.tag()
        ),
    };
    if let Err(e) = rustdive_core::journal::append_to(journal, rustdive_core::Kind::Act, result) {
        eprintln!(
            "Journal outcome not written ({e}) — the mail {} attempt already happened.",
            kind.tag()
        );
    }
    outcome
}

fn jobs_cmd(args: &[String]) -> Result<(), u8> {
    let all = rustdive::jobs::load();
    match args.first().map(String::as_str).unwrap_or("list") {
        "list" | "" => {
            if all.is_empty() {
                println!("No jobs.");
                return Ok(());
            }
            for j in &all {
                println!(
                    "{}  {:<8}  {}/{} step(s)  {}",
                    j.id,
                    j.status.tag(),
                    j.completed_steps().len(),
                    j.steps.len(),
                    j.goal
                );
                if !j.phase.trim().is_empty() {
                    println!("    phase: {}", j.phase);
                }
            }
            Ok(())
        }
        "show" => {
            let id = args.get(1).map(String::as_str).unwrap_or("");
            let Some(j) = all.iter().find(|j| j.id == id) else {
                eprintln!("No job {id:?}.");
                return Err(1);
            };
            println!("Id        {}", j.id);
            println!("Goal      {}", j.goal);
            println!("Status    {}", j.status.tag());
            println!("Phase     {}", j.phase);
            if !j.subgoals.is_empty() {
                println!("Subgoals  {}", j.subgoals.join(" · "));
            }
            for (i, s) in j.steps.iter().enumerate() {
                println!(
                    "  {}. {} {:?} -> {}{}",
                    i + 1,
                    s.action,
                    s.goal,
                    s.result,
                    if s.note.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", s.note)
                    }
                );
            }
            if !j.open_goals().is_empty() {
                println!("Open      {}", j.open_goals().join(" · "));
            }
            for d in &j.decisions {
                println!("Decision  {d}");
            }
            for a in &j.artifacts {
                println!("Artifact  {a}");
            }
            if !j.result.trim().is_empty() {
                println!("Result    {}", j.result);
            }
            Ok(())
        }
        other => {
            eprintln!("Unknown jobs command: {other}");
            eprintln!("    rustdive jobs [list|show ID]");
            Err(64)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    match args.first().map(String::as_str) {
        Some("doctor") => {
            let fix = args.iter().any(|a| a == "--fix");
            let speed = args.iter().any(|a| a == "--speed");
            if doctor::run(fix, speed) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("dump") => {
            let limit = flag_value(&args, "--limit").and_then(|v| v.parse::<usize>().ok());
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let a11y = args.iter().any(|a| a == "--a11y");
            let repeat = flag_value(&args, "--repeat")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            let all = args.iter().any(|a| a == "--all");
            if dump::run(limit, pid, a11y, repeat, all) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("watch") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let seconds = flag_value(&args, "--for")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(5.0);
            if watch::run(pid, seconds) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("press") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let confirm = args.iter().any(|a| a == "--confirm");
            // The ID is the first free argument — but not the value of
            // --pid. Without that distinction the command clicks node 673.
            let id = positional(&args, &["--pid"]).find(|a| a.parse::<u64>().is_ok());
            match (pid, id) {
                (Some(p), Some(i)) => {
                    if press::run(p, i, confirm) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Usage: rustdive press --pid N <node-id> [--confirm]");
                    ExitCode::from(64)
                }
            }
        }
        Some("plan") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let top = flag_value(&args, "--top")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(5);
            let semantic = args.iter().any(|a| a == "--semantic");
            let goal = positional(&args, &["--pid", "--top"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if plan::run(p, goal.trim(), top, semantic) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Usage: rustdive plan --pid N \"what should happen\" [--top 5] [--semantic]"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("run") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let settle = flag_value(&args, "--settle")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(180);
            let confirm = args.iter().any(|a| a == "--confirm");
            let pixels = args.iter().any(|a| a == "--pixels");
            let goal = positional(&args, &["--pid", "--settle"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if run::run_with(p, goal.trim(), confirm, settle, pixels) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Usage: rustdive run --pid N GOAL [--confirm] [--settle 180] [--pixels]"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("read-ahead") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let force = args.iter().any(|a| a == "--force");
            let goal = positional(&args, &["--pid"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if p > 0 => match rustdive::read_ahead::warm_up_with_force(p, goal.trim(), force) {
                    Ok(rustdive::read_ahead::Outcome::Warm(report)) => {
                        println!(
                            "{}",
                            serde_json::json!({
                                "status": "warm",
                                "model": report.model,
                                "capture_ms": report.capture_ms,
                                "model_ms": report.model_ms,
                                "ms": report.total_ms,
                                "prompt_chars": report.prompt_chars,
                                "elements": report.elements,
                                "menu_items": report.menu_items,
                                "max_tokens": 1,
                            })
                        );
                        ExitCode::SUCCESS
                    }
                    Ok(rustdive::read_ahead::Outcome::Skipped(reason)) => {
                        println!(
                            "{}",
                            serde_json::json!({"status": "skipped", "reason": reason})
                        );
                        ExitCode::SUCCESS
                    }
                    Err(error) => {
                        eprintln!("Read-ahead failed: {error}");
                        ExitCode::from(1)
                    }
                },
                _ => {
                    eprintln!("Usage: rustdive read-ahead --pid N [GOAL] [--force]");
                    ExitCode::from(64)
                }
            }
        }
        Some("do") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let confirm = args.iter().any(|a| a == "--confirm");
            // Plan and rank, press nothing. Separate from the missing
            // --confirm, because a dry run says so before anything is read.
            let dry = args.iter().any(|a| a == "--dry-run");
            let json = args.iter().any(|a| a == "--json");
            let settle = flag_value(&args, "--settle")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(180);
            let max_steps = flag_value(&args, "--max-steps")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let budget_s = flag_value(&args, "--budget-s")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            // One goal, glued together: `do` breaks it down itself, so the
            // words belong to the same sentence.
            let done = flag_values(&args, "--done");
            let prefetch = flag_value(&args, "--prefetch");
            let job = flag_value(&args, "--job");
            let resume = args.iter().any(|a| a == "--resume");
            let expect_click = match single_flag_value(&args, "--expect-click") {
                Ok(Some(raw)) => match rustdive::native::parse_click_expectation(&raw) {
                    Ok(expectation) => Some(expectation),
                    Err(error) => {
                        eprintln!("{error}");
                        return ExitCode::from(64);
                    }
                },
                Ok(None) => None,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::from(64);
                }
            };
            let goal = positional(
                &args,
                &[
                    "--pid",
                    "--settle",
                    "--max-steps",
                    "--budget-s",
                    "--done",
                    "--prefetch",
                    "--job",
                    "--expect-click",
                ],
            )
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
            let job_requested = job.is_some();
            let options = rustdive::planner::Options {
                confirm,
                dry,
                json,
                budget_ms: settle,
                max_steps,
                budget_s,
                ask_stdin: args.iter().any(|a| a == "--ask-stdin"),
                done,
                prefetch,
                job,
                resume,
                expect_click,
            };
            if let Err(error) = rustdive::planner::validate_expected_options(&options) {
                eprintln!("{error}");
                return ExitCode::from(64);
            }
            match pid {
                Some(p) if !goal.trim().is_empty() || resume || job_requested => {
                    if rustdive::planner::run(p, goal.trim(), &options) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Usage: rustdive do --pid N GOAL [--confirm] [--dry-run] [--json] \
                         [--max-steps 0=auto] [--budget-s 0=off] [--ask-stdin] [--settle 180] [--done STEP]… \
                         [--job ID | --resume] [--expect-click JSON]"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("task") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let confirm = args.iter().any(|a| a == "--confirm");
            // Every free argument is a step. Unlike `run`, nothing is glued
            // together here: "Save as" would otherwise be one goal made of
            // two steps.
            //
            // `--yield-ms` is named with its value, so `--yield-ms 400` cannot
            // turn `400` into a step of its own. A bare number no flag precedes
            // stays a goal: only the token right behind the flag is taken.
            let goals: Vec<String> = positional(&args, &["--pid", "--yield-ms"])
                .cloned()
                .collect();
            match pid {
                Some(p) if !goals.is_empty() => {
                    if task::run(p, &goals, confirm) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Usage: rustdive task --pid N GOAL [GOAL ...] [--confirm]");
                    ExitCode::from(64)
                }
            }
        }
        Some("rate") => {
            // The rate is the other axis to `bench`: same step, repeated, and
            // measured through the service because that is the path a product
            // takes. `--cold` is the control — it drops the tree generation, so
            // the press walks the tree again as it did before the cache.
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let runs = flag_value(&args, "--runs")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(5);
            let settings = rustdive::rate::Settings {
                runs,
                confirm: args.iter().any(|a| a == "--confirm"),
                no_act: args.iter().any(|a| a == "--no-act"),
                cold: args.iter().any(|a| a == "--cold"),
                a11y: args.iter().any(|a| a == "--a11y"),
                json: args.iter().any(|a| a == "--json"),
            };
            let goal = positional(&args, &["--pid", "--runs"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if rustdive::rate::run(p, goal.trim(), &settings) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Usage: rustdive rate --pid N GOAL [--runs 5] [--confirm] [--no-act] \
                         [--cold] [--a11y] [--json]"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("bench") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let runs = flag_value(&args, "--runs")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1);
            let settle = flag_value(&args, "--settle")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(180);
            let repeat = args.iter().any(|a| a == "--repeat");
            let no_act = args.iter().any(|a| a == "--no-act");
            let confirm = args.iter().any(|a| a == "--confirm");
            let goal = positional(&args, &["--pid", "--runs", "--settle"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if bench::run(p, goal.trim(), runs, repeat, no_act, confirm, settle) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Usage: rustdive bench --pid N GOAL [--runs N] [--repeat] [--no-act] [--confirm]"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("serve") => {
            if serve::serve() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("quit") => match session::quit_current_bundle() {
            Ok(count) => {
                println!("RustDive session quit ({count} process(es) signalled).");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("RustDive could not finish quitting: {e}");
                ExitCode::from(1)
            }
        },
        Some("status") => {
            if serve::status_cmd() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("latency") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let runs = flag_value(&args, "--runs")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(8);
            // The nodes are a value after --nodes, not free arguments. The
            // positional parser skips the values of flags, and with several
            // nodes behind one flag value it swallowed them — a bug that
            // looks like a usage error.
            let ids: Vec<String> = flag_value(&args, "--nodes")
                .map(|v| {
                    v.split(',')
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            match (pid, ids.is_empty()) {
                (Some(p), false) => {
                    if latency::run(p, &ids, runs) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Usage: rustdive latency --pid N --nodes id1,id2,... [--runs 8]");
                    ExitCode::from(64)
                }
            }
        }
        Some("type") => {
            // A keystroke needs a target. It used to have none: the service
            // wrote into whatever held the focus, and on this machine that was
            // a document the user had open. `--pid` is required now, and the
            // app has to be the one in front — raising it ourselves would steal
            // the focus the user is working in, which is the same mistake with
            // better manners.
            let Some(pid) = flag_value(&args, "--pid").and_then(|p| p.parse::<i32>().ok()) else {
                eprintln!("Usage: rustdive type --pid P --text TEXT");
                eprintln!("       rustdive type --pid P --key NAME");
                eprintln!("A keystroke without a target writes into whatever holds the focus.");
                return ExitCode::from(64);
            };
            if serve::brake_is_set() {
                eprintln!("Stopped — nothing typed. Clear it with `rustdive stop --clear`.");
                return ExitCode::from(EX_STOPPED);
            }
            let text = flag_value(&args, "--text");
            let key = flag_value(&args, "--key");
            if !args.iter().any(|a| a == "--confirm") {
                eprintln!("Typing is an un-undoable change. Add --confirm to type or press a key.");
                return ExitCode::from(64);
            }

            // A field by name instead of by focus. The resolution, the focus and
            // the read-back live in `text`; the keystroke still goes through the
            // service, for the same reason as below.
            if let Some(field) = flag_value(&args, "--field") {
                let Some(t) = text.clone() else {
                    eprintln!("Usage: rustdive type --pid P --field NAME --text TEXT [--verify]");
                    eprintln!("--field needs --text: a field is typed into, not pressed.");
                    return ExitCode::from(64);
                };
                // Text and key together would otherwise drop the key in silence,
                // and a caller who asked for both believes both happened.
                if key.is_some() {
                    eprintln!("--text and --key are two commands: type the text, then the key.");
                    return ExitCode::from(64);
                }
                let verify = args.iter().any(|a| a == "--verify");
                return if rustdive::text::type_into_field(pid, &field, &t, verify) {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                };
            }

            // Without a name the focused element is the target, and then
            // --verify has to read its value before the first keystroke: after
            // the fact there is nothing left to compare with.
            let verify = args.iter().any(|a| a == "--verify") && text.is_some();
            if args.iter().any(|a| a == "--verify") && !verify {
                // A key is not a text: there is no value to compare it with, and
                // a flag that is ignored in silence looks like one that worked.
                eprintln!("--verify needs --text: a key has no value to read back.");
            }
            let typed = text.clone();
            let before = verify.then(|| rustdive::text::read_focus(pid));

            let code = match (text, key) {
                // Via the service, not from this process: an event needs the
                // permission of the program that posts it, and that is the
                // bundle. Without a service the direct path stays as a
                // fallback — it only works if the caller itself holds the
                // permission.
                (Some(t), None) => {
                    let replied = match serve::type_text(&t, pid) {
                        Ok(v) => v,
                        Err(e) => {
                            // Not "no service": an answer was lost. The text may
                            // already be in a window, and typing it again is the one
                            // mistake this command must not make.
                            eprintln!("Nothing typed twice: {e}.");
                            eprintln!("The service may have typed already — nothing is repeated.");
                            return ExitCode::from(1);
                        }
                    };
                    if let Some(v) = replied {
                        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                        let ms = v.get("ms").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        if ok {
                            println!("{} characters in {ms:.1} ms", t.chars().count());
                        } else if v.get("stopped").and_then(|x| x.as_bool()) == Some(true) {
                            // The same state the line above the service call prints
                            // as a sentence. A JSON blob here reads like a crash.
                            eprintln!(
                                "Stopped — nothing typed. Clear it with `rustdive stop --clear`."
                            );
                        } else {
                            eprintln!(
                                "The service could not type: {}",
                                v.get("error")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("no reason given")
                            );
                        }
                        if ok {
                            ExitCode::SUCCESS
                        } else if v.get("stopped").and_then(|x| x.as_bool()) == Some(true) {
                            ExitCode::from(EX_STOPPED)
                        } else {
                            ExitCode::from(1)
                        }
                    } else if rustdive_mac::ax::frontmost_pid() != Some(pid) {
                        eprintln!("The app in front is not {pid} — nothing typed.");
                        ExitCode::from(1)
                    } else if rustdive_mac::input::type_text(&t) {
                        ExitCode::SUCCESS
                    } else {
                        eprintln!(
                            "Nothing typed. Either the Accessibility permission is \
                             missing, or the event could not be created."
                        );
                        ExitCode::from(1)
                    }
                }
                (None, Some(name)) => {
                    let replied = match serve::press_key(&name, pid) {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("Nothing pressed twice: {e}.");
                            return ExitCode::from(1);
                        }
                    };
                    if let Some(v) = replied {
                        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                        if !ok {
                            eprintln!(
                                "The service could not deliver the key: {}",
                                v.get("error")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("no reason given")
                            );
                        }
                        return if ok {
                            ExitCode::SUCCESS
                        } else {
                            ExitCode::from(1)
                        };
                    }
                    if rustdive_mac::ax::frontmost_pid() != Some(pid) {
                        eprintln!("The app in front is not {pid} — nothing typed.");
                        return ExitCode::from(1);
                    }
                    match rustdive_mac::input::Key::from_name(&name) {
                        Some(k) => {
                            if rustdive_mac::input::press_key(k) {
                                ExitCode::SUCCESS
                            } else {
                                eprintln!("Key {name} could not be delivered.");
                                ExitCode::from(1)
                            }
                        }
                        None => {
                            eprintln!("Unknown key: {name}");
                            eprintln!(
                                "Known: return, tab, escape, backspace, left, right, up, down"
                            );
                            ExitCode::from(64)
                        }
                    }
                }
                _ => {
                    eprintln!("Usage: rustdive type --pid P --text \"Hello\"");
                    eprintln!("       rustdive type --pid P --key return");
                    eprintln!("Both forms need a target: without --pid the keystroke");
                    eprintln!("would go into whichever app holds the focus.");
                    ExitCode::from(64)
                }
            };

            match (before, typed) {
                (Some(before), Some(t)) => {
                    // A comparison that fails is a failed step: the text may be
                    // nowhere, and the exit code is where a script reads that.
                    if rustdive::text::report_focus(pid, &before, &t) {
                        code
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => code,
            }
        }
        Some("text") => {
            // Reading text has no consequence, so --pid may be left out and the
            // frontmost app is read, as `dump` does. Typing never may be.
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let focus = args.iter().any(|a| a == "--focus");
            let json = args.iter().any(|a| a == "--json");
            let limit = flag_value(&args, "--limit").and_then(|v| v.parse::<usize>().ok());
            if rustdive::text::run(pid, focus, json, limit) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("speech") => {
            let file = flag_value(&args, "--file")
                .or_else(|| positional(&args, &["--locale"]).next().cloned());
            // No locale means: the service asks the system. Passing a hard
            // "de-DE" here would decide for every user of this tool.
            let locale = flag_value(&args, "--locale").unwrap_or_default();
            match file {
                Some(f) => {
                    if serve::speech_cmd(&f, &locale) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                None => {
                    eprintln!("Usage: rustdive speech --file FILE [--locale LL-CC]");
                    ExitCode::from(64)
                }
            }
        }
        Some("stop") => {
            let clear = args.iter().any(|a| a == "--clear");
            // `--once` is the ephemeral half: it ends the step in flight and is
            // used up by whoever sees it. It is never sent to the service as a
            // stop request, because a service that does not know the flag would
            // answer it by latching — and a one-shot that latches is the exact
            // failure this command exists to avoid. The marker is the state, and
            // every chain reads it with or without a service.
            if args.iter().any(|a| a == "--once") {
                if clear {
                    eprintln!("--once ends one step, --clear releases the brake. Not both.");
                    return ExitCode::from(64);
                }
                return match serve::stop_once() {
                    Ok(()) => {
                        println!(
                            "Interrupted. The step in flight ends at its next look; no brake was set, nothing stays blocked."
                        );
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("The interrupt could not be written: {e}");
                        ExitCode::from(1)
                    }
                };
            }
            if serve::stop_cmd(clear) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("listen") => {
            let file = flag_value(&args, "--file");
            let locale = flag_value(&args, "--locale").unwrap_or_default();
            let confirm = args.iter().any(|a| a == "--confirm");
            // `--json` prints one event per line instead of prose, for a caller
            // that draws what it hears while it hears it (the menu bar HUD).
            // Acting on the result stays with `rustdive run`: a stream that mixes
            // events with a run report is a stream nobody can parse.
            let json = args.iter().any(|a| a == "--json");
            // `--follow` keeps one stream open across utterances: a live session
            // instead of one sentence per call.
            let follow = args.iter().any(|a| a == "--follow");
            // `--interrupt` makes a sentence in that live session end the step in
            // flight instead of naming a goal. Acting on a goal said into a chain
            // would press things on a screen the chain has already changed; "stop"
            // is the one instruction that is valid at any moment of any run.
            let interrupt = args.iter().any(|a| a == "--interrupt");
            if interrupt && !follow {
                eprintln!("--interrupt belongs to --follow: a single sentence is `rustdive run`.");
                return ExitCode::from(64);
            }
            // Speech only works through the service, which is the program holding
            // the microphone permission. Saying that with 69 lets a script tell
            // "start the app" from "the recognizer heard nothing".
            if serve::status().is_none() {
                eprintln!("No service. Start: open -a RustDive.app");
                return ExitCode::from(EX_UNAVAILABLE);
            }
            let pid = match flag_value(&args, "--pid") {
                Some(p) => match p.parse::<i32>() {
                    Ok(pid) => Some(pid),
                    Err(_) => {
                        eprintln!("--pid needs a number, got {p:?}");
                        return ExitCode::from(64);
                    }
                },
                None => None,
            };
            if json && pid.is_some() {
                eprintln!("--json prints events; acting on the result is `rustdive run`.");
                return ExitCode::from(64);
            }
            if follow && pid.is_some() {
                eprintln!(
                    "--follow keeps listening; acting on every segment is not a flag. \
                     Use one `rustdive run` per goal."
                );
                return ExitCode::from(64);
            }
            if serve::listen(
                file.as_deref(),
                &locale,
                pid,
                confirm,
                json,
                follow,
                interrupt,
            ) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("live") => {
            let pid = match flag_value(&args, "--pid") {
                Some(p) => match p.parse::<i32>() {
                    Ok(pid) => pid,
                    Err(_) => {
                        eprintln!("--pid needs a number, got {p:?}");
                        return ExitCode::from(64);
                    }
                },
                None => {
                    eprintln!("live needs --pid. Example: rustdive live --pid 679 --seconds 5");
                    return ExitCode::from(64);
                }
            };
            let seconds = flag_value(&args, "--seconds")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(10.0);
            let hz = flag_value(&args, "--hz")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(3.0);
            if live::run(pid, seconds, hz) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("trust") => {
            let ask = args.iter().any(|a| a == "--ask");
            if serve::trust_cmd(ask) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("ask") => {
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let top = flag_value(&args, "--top")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(3);
            let semantic = args.iter().any(|a| a == "--semantic");
            let goal = positional(&args, &["--pid", "--top"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if serve::ask(p, goal.trim(), semantic, top) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Usage: rustdive ask --pid N GOAL [--semantic] [--top 3]");
                    ExitCode::from(64)
                }
            }
        }
        Some("replay") => {
            let path = flag_value(&args, "--journal");
            let expect = flag_value(&args, "--assert-hash");
            let show = flag_value(&args, "--last")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(12);
            if replay::run(path, expect, show) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("autostart") => {
            if autostart(!args.iter().any(|a| a == "--off")) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("bar") => {
            // The menu bar is a program of its own, like the window: one agent
            // per surface, and no event loop inside the command line.
            let Ok(own) = std::env::current_exe() else {
                eprintln!("Own path unknown — start RustDive.app instead.");
                return ExitCode::from(1);
            };
            let bar = own.with_file_name("rustdive-bar");
            if !bar.exists() {
                eprintln!(
                    "The menu bar is not next to this command ({}).",
                    bar.display()
                );
                eprintln!("In the bundle it is Contents/MacOS/rustdive-bar. From source:");
                eprintln!("    cargo build --release -p rustdive-menubar");
                eprintln!("    cp target/release/rustdive-menubar target/release/rustdive-bar");
                eprintln!(
                    "    ./scripts/package.sh  # builds the bundle with rustdive-bar beside this command"
                );
                return ExitCode::from(1);
            }
            match std::process::Command::new(&bar).status() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(_) => ExitCode::from(1),
                Err(e) => {
                    eprintln!("The menu bar could not start: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("see") => {
            if see::cmd(&args[1..]) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("scroll") => {
            let Some(pid) = flag_value(&args, "--pid").and_then(|p| p.parse::<i32>().ok()) else {
                eprintln!("Usage: rustdive scroll --pid P --confirm [--dy -5] [--dx 0] [--at X,Y]");
                return ExitCode::from(64);
            };
            let at = match flag_value(&args, "--at") {
                Some(raw) => match rustdive::pointer::point(&raw) {
                    Some(p) => Some(p),
                    None => {
                        eprintln!("--at needs x,y in points, got {raw:?}");
                        return ExitCode::from(64);
                    }
                },
                None => None,
            };
            let dx = flag_value(&args, "--dx")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0);
            let dy = flag_value(&args, "--dy")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(-5);
            let confirm = args.iter().any(|a| a == "--confirm");
            if rustdive::pointer::scroll(pid, at, dx, dy, confirm) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("drag") => {
            let Some(pid) = flag_value(&args, "--pid").and_then(|p| p.parse::<i32>().ok()) else {
                eprintln!("Usage: rustdive drag --pid P --confirm --from X,Y --to X,Y");
                return ExitCode::from(64);
            };
            let from = flag_value(&args, "--from").and_then(|raw| rustdive::pointer::point(&raw));
            let to = flag_value(&args, "--to").and_then(|raw| rustdive::pointer::point(&raw));
            let (Some(from), Some(to)) = (from, to) else {
                eprintln!("Usage: rustdive drag --pid P --confirm --from X,Y --to X,Y");
                eprintln!("Both points are in points, the same space every rectangle here uses.");
                return ExitCode::from(64);
            };
            let confirm = args.iter().any(|a| a == "--confirm");
            if rustdive::pointer::drag(pid, from, to, confirm) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("ui") => {
            // The window is a program of its own in the bundle. This command only
            // finds it: a CLI that grew its own event loop would be a second app.
            let Ok(own) = std::env::current_exe() else {
                eprintln!("Own path unknown — start RustDive.app instead.");
                return ExitCode::from(1);
            };
            let ui = own.with_file_name("rustdive-ui");
            if !ui.exists() {
                eprintln!("The window is not next to this command ({}).", ui.display());
                eprintln!("In the bundle it is Contents/MacOS/rustdive-ui. From source:");
                eprintln!("    cargo run --release -p rustdive-ui");
                return ExitCode::from(1);
            }
            match std::process::Command::new(&ui).status() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(_) => ExitCode::from(1),
                Err(e) => {
                    eprintln!("The window could not start: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("hud") => {
            let Ok(own) = std::env::current_exe() else {
                eprintln!("Own path unknown — start RustDive.app instead.");
                return ExitCode::from(1);
            };
            let ui = own.with_file_name("rustdive-ui");
            if !ui.exists() {
                eprintln!(
                    "The composer is not next to this command ({}).",
                    ui.display()
                );
                eprintln!("In the bundle it is Contents/MacOS/rustdive-ui --hud. From source:");
                eprintln!("    cargo run --release -p rustdive-ui -- --hud");
                return ExitCode::from(1);
            }
            match std::process::Command::new(&ui).arg("--hud").status() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(_) => ExitCode::from(1),
                Err(e) => {
                    eprintln!("The composer could not start: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("workflows") => match workflows_cmd(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        },
        Some("jobs") => match jobs_cmd(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        },
        Some("mail") => match mail_cmd(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        },
        Some("config") => {
            if config::cmd(&args[1..]) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("mark") => {
            // A highlight on the screen and nothing else: no gate, no keystroke,
            // no journal entry. The overlay draws it and fades it out; a person
            // is the only thing that can act on it.
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let label = flag_value(&args, "--label").unwrap_or_default();
            let goal = flag_value(&args, "--goal").unwrap_or_default();
            let shape = flag_value(&args, "--shape").unwrap_or_else(|| "rect".to_string());
            let color = flag_value(&args, "--color").unwrap_or_default();
            let shape = match shape.trim().to_lowercase().as_str() {
                "rect" | "box" | "rectangle" => "rect",
                "circle" | "oval" | "ellipse" => "circle",
                "arrow" | "pfeil" => "arrow",
                "line" | "linie" => "line",
                other => {
                    eprintln!("--shape is rect, circle, arrow or line, not {other:?}.");
                    return ExitCode::from(64);
                }
            };
            let color = color.trim();
            let color = if color.is_empty()
                || (color.starts_with('#')
                    && color.len() == 7
                    && color[1..].chars().all(|c| c.is_ascii_hexdigit()))
                || color.chars().all(|c| c.is_ascii_alphabetic())
            {
                color.to_string()
            } else {
                eprintln!("--color is a name (blue, yellow, …) or #rrggbb.");
                return ExitCode::from(64);
            };
            let seconds = flag_value(&args, "--seconds")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(serve::MARK_HOLD);
            let Some(p) = pid else {
                eprintln!(
                    "Usage: rustdive mark --pid N (--label \"what to look at\" | --goal NAME) \
                     [--shape rect|circle|arrow|line] [--color blue] [--seconds 3]"
                );
                return ExitCode::from(64);
            };
            if !goal.trim().is_empty() {
                if serve::mark_goal(p, &goal, &label, seconds, shape, &color) {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                }
            } else {
                if label.trim().is_empty() {
                    eprintln!(
                        "Usage: rustdive mark --pid N (--label \"what to look at\" | --goal NAME) \
                         [--shape rect|circle|arrow|line] [--color blue] [--seconds 3]"
                    );
                    return ExitCode::from(64);
                }
                if serve::mark_styled(p, &label, seconds, shape, &color) {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                }
            }
        }
        Some("stream") => {
            if stream::cmd(&args) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("say") => {
            let text = args[1..].join(" ");
            if text.trim().is_empty() {
                eprintln!("Usage: rustdive say \"sentence\"   speaks it with the system voice");
                return ExitCode::from(64);
            }
            match rustdive::voice::speak(&text) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("relay") => {
            let bind = flag_value(&args, "--bind").unwrap_or_else(|| "127.0.0.1:8787".to_string());
            let pid = flag_value(&args, "--pid").and_then(|v| v.parse::<i32>().ok());
            let token = flag_value(&args, "--token").or_else(|| {
                std::fs::read_to_string(rustdive::serve::session_token_path())
                    .ok()
                    .map(|s| s.trim().to_string())
            });
            match (pid, token) {
                (Some(pid), Some(token)) if !token.is_empty() && pid > 0 => {
                    if rustdive::relay::serve(&bind, &token, pid) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!(
                        "Usage: rustdive relay --bind ADDR:PORT --pid P [--token T]   \
                         (token defaults to this session's)"
                    );
                    ExitCode::from(64)
                }
            }
        }
        Some("pending") => {
            let json_out = args.iter().any(|a| a == "--json");
            let Some(reply) = serve::request(&serde_json::json!({"op": "pending"})) else {
                eprintln!("No service is running — no approval questions to list.");
                return ExitCode::from(1);
            };
            if json_out {
                println!("{reply}");
                return ExitCode::SUCCESS;
            }
            if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                eprintln!(
                    "{}",
                    reply
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("pending failed")
                );
                return ExitCode::from(1);
            }
            let rows = reply
                .get("pending")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if rows.is_empty() {
                println!("No pending approvals.");
                return ExitCode::SUCCESS;
            }
            println!(
                "Pending approvals ({}) — answer with `rustdive approve NONCE [--deny] [--irreversible]`:",
                rows.len()
            );
            for row in rows {
                let s = |k: &str| {
                    row.get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let n = |k: &str| row.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
                let answered = row
                    .get("answered")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let allow = row.get("allow").and_then(|v| v.as_bool());
                let state = match (answered, allow) {
                    (false, _) => "open",
                    (true, Some(true)) => "allowed",
                    (true, _) => "denied",
                };
                println!(
                    "  {}  pid {} id {}  risk {}  decision {}  {}  expires in {} s",
                    s("nonce"),
                    n("pid"),
                    n("id"),
                    s("risk"),
                    s("decision"),
                    state,
                    n("expires_in_s")
                );
            }
            ExitCode::SUCCESS
        }
        Some("approve") => {
            let allow = !args.iter().any(|a| a == "--deny");
            let irreversible = args.iter().any(|a| a == "--irreversible");
            let Some(nonce) = positional(&args, &[]).next().cloned() else {
                eprintln!("Usage: rustdive approve NONCE [--deny] [--irreversible]");
                return ExitCode::from(64);
            };
            let Some(reply) = serve::request(&serde_json::json!({
                "op": "approve",
                "nonce": nonce,
                "allow": allow,
                "confirm_irreversible": irreversible
            })) else {
                eprintln!("No service is running — nothing to approve.");
                return ExitCode::from(1);
            };
            if reply.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                println!(
                    "{} · pid {} id {} risk {} decision {} — send the same press again with this nonce",
                    if reply.get("approved").and_then(|v| v.as_bool()) == Some(true) {
                        "Approved"
                    } else {
                        "Denied"
                    },
                    reply.get("pid").and_then(|v| v.as_i64()).unwrap_or(0),
                    reply.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                    reply.get("risk").and_then(|v| v.as_str()).unwrap_or(""),
                    reply.get("decision").and_then(|v| v.as_str()).unwrap_or("")
                );
                ExitCode::SUCCESS
            } else {
                eprintln!(
                    "Not approved: {}",
                    reply
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown refusal")
                );
                ExitCode::from(1)
            }
        }
        Some("models") => {
            let cold = args.iter().any(|a| a == "--cold");
            if models::run(cold) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Some("--version") | Some("-V") => {
            println!("rustdive {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unknown command: {other}\n");
            print!("{USAGE}");
            ExitCode::from(64)
        }
        None => {
            print!("{USAGE}");
            ExitCode::from(64)
        }
    }
}

/// Free arguments, without flags and without their values.
fn positional<'a>(
    args: &'a [String],
    flags_with_value: &'a [&'a str],
) -> impl Iterator<Item = &'a String> {
    let mut skip_next = false;
    // `filter`, not `filter_map`: every branch either passes the argument
    // through unchanged or not at all. An `Option<&String>` that only knows
    // Some(a) and None is a filter condition with a detour.
    args.iter().skip(1).filter(move |a| {
        if skip_next {
            skip_next = false;
            return false;
        }
        if a.starts_with("--") {
            skip_next = flags_with_value.contains(&a.as_str());
            return false;
        }
        true
    })
}

/// Value of a flag in both spellings: `--limit 5` and `--limit=5`.
fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
        if let Some(rest) = a.strip_prefix(&format!("{name}=")) {
            return Some(rest.to_string());
        }
    }
    None
}

/// Value of a flag that may occur only once, in either spelling. Unlike the
/// compatibility helpers above, duplicates and a missing value are errors.
fn single_flag_value(args: &[String], name: &str) -> Result<Option<String>, String> {
    let mut value = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let next = if arg == name {
            Some(
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{name} needs one JSON value"))?,
            )
        } else {
            arg.strip_prefix(&format!("{name}=")).map(str::to_string)
        };
        if let Some(next) = next {
            if value.is_some() {
                return Err(format!("{name} may be supplied only once"));
            }
            value = Some(next);
        }
    }
    Ok(value)
}

/// Every value of a repeatable flag, in order: `--done A --done B`.
fn flag_values(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            if let Some(v) = it.next() {
                out.push(v.clone());
            }
        } else if let Some(rest) = a.strip_prefix(&format!("{name}=")) {
            out.push(rest.to_string());
        }
    }
    out
}

/// Writes or removes a LaunchAgent, so the menu bar is there after a login.
///
/// A LaunchAgent and not a login item: a login item needs a bundle that
/// LaunchServices knows, and this bundle is signed but not notarized. A plist in
/// `~/Library/LaunchAgents` is a file the user can read, edit and delete — which
/// is the property that matters for something that starts on its own.
fn autostart(on: bool) -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        eprintln!("HOME is not set, so there is no LaunchAgents directory to write.");
        return false;
    };
    let dir = std::path::PathBuf::from(home).join("Library/LaunchAgents");
    let plist = dir.join("dev.rustdive.bar.plist");

    if !on {
        return match std::fs::remove_file(&plist) {
            Ok(()) => {
                println!("Autostart off. {}", plist.display());
                println!("Already running: quit the menu bar from its panel.");
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                println!("Autostart was not set.");
                true
            }
            Err(e) => {
                eprintln!("Could not remove {}: {e}", plist.display());
                false
            }
        };
    }

    let Ok(own) = std::env::current_exe() else {
        eprintln!("Own path unknown — start the app once, then try again.");
        return false;
    };
    let bar = own.with_file_name("rustdive-bar");
    if !bar.exists() {
        eprintln!(
            "The menu bar is not next to this command ({}).",
            bar.display()
        );
        return false;
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("{}: {e}", dir.display());
        return false;
    }

    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>dev.rustdive.bar</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
</dict>
</plist>
"#,
        bar.display()
    );

    match std::fs::write(&plist, body) {
        Ok(()) => {
            println!("Autostart on, from the next login. {}", plist.display());
            println!("Turn it off with: rustdive autostart --off");
            true
        }
        Err(e) => {
            eprintln!("Could not write {}: {e}", plist.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rustdive-mail-{}-{name}", std::process::id()))
    }

    #[test]
    fn mail_send_refuses_before_sending_when_the_journal_is_not_writable() {
        let dir = temp_path("journaldir");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut called = false;
        let out = mail_effect_guarded_with(
            "a@example.com",
            "Subject",
            "Hello",
            &dir,
            &rustdive_core::Policy::default(),
            MailEffect::Send,
            true,
            |_| Ok(()),
            |_to| {
                called = true;
                Ok("sent".into())
            },
        );
        let err = out.expect_err("unwritable journal refuses");
        assert!(err.message().contains("Journal not writable"), "{err:?}");
        assert!(
            !called,
            "send must not run when the journal cannot be written"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mail_send_journals_intent_before_and_outcome_after() {
        let path = temp_path("ok.jsonl");
        let _ = std::fs::remove_file(&path);
        let mut seen = String::new();
        let out = mail_effect_guarded_with(
            "a@example.com",
            "Subject",
            "Hello",
            &path,
            &rustdive_core::Policy::default(),
            MailEffect::Send,
            true,
            |_| Ok(()),
            |_to| {
                seen = std::fs::read_to_string(&path).unwrap_or_default();
                Ok("sent to a@example.com".into())
            },
        );
        assert_eq!(out.unwrap(), "sent to a@example.com");
        assert!(
            seen.contains("intent mail send to=a@example.com")
                && seen.contains("chars=5")
                && seen.contains("risk=irreversible")
                && seen.contains("decision=preview")
                && seen.contains("\"kind\":\"decide\""),
            "intent must be on disk before send runs: {seen}"
        );
        let all = std::fs::read_to_string(&path).unwrap();
        assert!(all.contains("result=sent"), "{all}");
        assert!(
            !all.contains("Hello"),
            "mail body leaked into journal: {all}"
        );

        let failed_path = temp_path("fail.jsonl");
        let _ = std::fs::remove_file(&failed_path);
        let out = mail_effect_guarded_with(
            "a@example.com",
            "Subject",
            "Hello",
            &failed_path,
            &rustdive_core::Policy::default(),
            MailEffect::Send,
            true,
            |_| Ok(()),
            |_to| Err("Mail refused Hello".into()),
        );
        let error = out.expect_err("the operation failed");
        assert!(error.message().contains("mail send failed"), "{error:?}");
        assert!(
            !error.message().contains("Hello"),
            "operation stderr echoed the body: {error:?}"
        );
        let all = std::fs::read_to_string(&failed_path).unwrap();
        assert!(all.contains("intent mail send"), "{all}");
        assert!(all.contains("result=failed"), "{all}");
        assert!(!all.contains("Hello"), "error echoed the body: {all}");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&failed_path);
    }

    #[test]
    fn mail_draft_uses_the_same_guard_without_journaling_the_body() {
        let path = temp_path("draft.jsonl");
        let _ = std::fs::remove_file(&path);
        let mut seen = String::new();
        let out = mail_effect_guarded_with(
            "a@example.com",
            "Subject",
            "Draft body secret",
            &path,
            &rustdive_core::Policy::default(),
            MailEffect::Draft,
            true,
            |_| Ok(()),
            |_to| {
                seen = std::fs::read_to_string(&path).unwrap_or_default();
                Ok("draft saved".into())
            },
        );
        assert_eq!(out.unwrap(), "draft saved");
        assert!(
            seen.contains("intent mail draft")
                && seen.contains("risk=unknown")
                && seen.contains("decision=ask")
                && seen.contains("\"kind\":\"decide\""),
            "draft intent must precede the effect: {seen}"
        );
        let all = std::fs::read_to_string(&path).unwrap();
        assert!(all.contains("result=drafted"), "{all}");
        assert!(!all.contains("Draft body secret"), "{all}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mail_policy_deny_refuses_before_the_effect() {
        let path = temp_path("denied.jsonl");
        let _ = std::fs::remove_file(&path);
        let policy =
            rustdive_core::Policy::from_json(r#"{"deny":[{"role":"Mail","label":"send"}]}"#)
                .expect("policy");
        let mut called = false;
        let out = mail_effect_guarded_with(
            "a@example.com",
            "Subject",
            "Hello",
            &path,
            &policy,
            MailEffect::Send,
            true,
            |_| Ok(()),
            |_to| {
                called = true;
                Ok("sent".into())
            },
        );
        assert!(out.expect_err("denied").message().contains("policy"));
        assert!(!called, "a policy denial must prevent the effect");
        assert!(!path.exists(), "a denied effect writes no intent");
    }

    #[test]
    fn mail_recipient_is_normalized_before_policy_and_operation() {
        let denied_path = temp_path("denied-whitespace.jsonl");
        let _ = std::fs::remove_file(&denied_path);
        let denied = rustdive_core::Policy::from_json(
            r#"{"deny":[{"role":"Mail","value":"a@example.com"}]}"#,
        )
        .expect("policy");
        let mut called = false;
        let out = mail_effect_guarded_with(
            "  a@example.com  ",
            "Subject",
            "Hello",
            &denied_path,
            &denied,
            MailEffect::Send,
            true,
            |_| Ok(()),
            |_to| {
                called = true;
                Ok("sent".into())
            },
        );
        assert!(
            out.expect_err("whitespace must not bypass deny")
                .message()
                .contains("policy")
        );
        assert!(!called);

        let path = temp_path("normalized.jsonl");
        let _ = std::fs::remove_file(&path);
        let mut seen = String::new();
        let out = mail_effect_guarded_with(
            "  a@example.com  ",
            "Subject",
            "Hello",
            &path,
            &rustdive_core::Policy::default(),
            MailEffect::Send,
            true,
            |_| Ok(()),
            |to| {
                seen = to.to_string();
                Ok("sent".into())
            },
        );
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(seen, "a@example.com");
        let journal = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(journal.contains("to=a@example.com"), "{journal}");
        assert!(!journal.contains("to=  a@example.com"), "{journal}");
        let _ = std::fs::remove_file(&denied_path);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mail_second_brake_stops_before_the_effect() {
        let path = temp_path("second-brake.jsonl");
        let _ = std::fs::remove_file(&path);
        let brakes = std::cell::Cell::new(0);
        let brake = |what: &str| {
            let n = brakes.get() + 1;
            brakes.set(n);
            if n == 2 {
                Err(format!("Stopped — nothing {what}"))
            } else {
                Ok(())
            }
        };
        let mut called = false;
        let out = mail_effect_guarded_with(
            "a@example.com",
            "Subject",
            "Hello",
            &path,
            &rustdive_core::Policy::default(),
            MailEffect::Send,
            true,
            brake,
            |_to| {
                called = true;
                Ok("sent".into())
            },
        );
        let error = out.expect_err("second brake");
        assert!(error.message().contains("Stopped"));
        assert_eq!(error.exit_code(), EX_STOPPED);
        assert!(!called, "the effect must wait for the second brake");
        let all = std::fs::read_to_string(&path).unwrap();
        assert!(all.contains("intent mail send"), "{all}");
        assert!(!all.contains("result=sent"), "{all}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mail_draft_and_send_both_require_confirmation() {
        for sub in ["draft", "send"] {
            let args = vec![
                sub.to_string(),
                "--to".into(),
                "a@example.com".into(),
                "--subject".into(),
                "Subject".into(),
                "--body".into(),
                "Hello".into(),
            ];
            assert_eq!(mail_cmd(&args), Err(1), "{sub} ran without --confirm");
        }
        for kind in [MailEffect::Draft, MailEffect::Send] {
            let path = temp_path(&format!("confirm-{}", kind.tag()));
            let _ = std::fs::remove_file(&path);
            let mut called = false;
            let out = mail_effect_guarded_with(
                "a@example.com",
                "Subject",
                "Hello",
                &path,
                &rustdive_core::Policy::default(),
                kind,
                false,
                |_| Ok(()),
                |_to| {
                    called = true;
                    Ok("effect".into())
                },
            );
            assert!(!called, "{} ran inside the helper", kind.tag());
            assert_eq!(out.expect_err("confirmation required").exit_code(), 1);
            assert!(!path.exists());
        }
    }
}
