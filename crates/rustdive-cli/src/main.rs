use std::process::ExitCode;

use rustdive::{
    bench, config, doctor, dump, latency, live, models, plan, press, replay, run, serve, task,
    watch,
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
    rustdive watch [--pid P]     Long run over one connection, with percentiles
    rustdive live --pid P        The stream, not the step: one connection, the
                                 tree read continuously, one JSON line per change
                                 (--seconds S, --hz N)
    rustdive serve               Service: keeps connections and the cache warm
    rustdive status              Is the service running, and what does it know
    rustdive trust [--ask]       What the service may do; --ask asks the system
    rustdive latency --pid P ID  How late the system reports a change
    rustdive speech --file FILE  Speech to text, local, via the service
    rustdive listen [--file F]   Speech as it happens, partial results; without
                                 --file the microphone; --pid acts on the final
                                 result, and only with --confirm. --json prints
                                 one event per line, for a surface that draws it;
                                 --follow keeps one stream open across sentences
    rustdive stop [--clear]      The brake: nothing is pressed until --clear
    rustdive ask --pid P GOAL    Like plan, but over the service
    rustdive replay              Check the journal: chain, head, last entries
    rustdive models              Which models are there, and how fast
    rustdive autostart [--off]   Start the menu bar at login, or stop doing that
    rustdive ui                  The window: state, brake, models, journal
    rustdive bar                 Menu bar and HUD; ⌥⌘D stops, ⌥⌘R shows it
    rustdive autostart [--off]   Start menu bar and HUD at login, or stop doing that
    rustdive config              Which model endpoint is set, and where it comes from
    rustdive config set --role embed|llm --url HOST:PORT --model NAME [--key K]
    rustdive config unset --role embed|llm
    rustdive plan --pid P GOAL   Rank candidates; --semantic takes path 2
    rustdive press --pid P ID    Preview an action; with --confirm run it
    rustdive run --pid P GOAL    See, rank, check, act, verify
    rustdive task --pid P G1 G2  Several acts, each with its own postcondition
    rustdive bench --pid P GOAL  Measure: stages, percentiles, control with --no-act
    rustdive type --pid P --text TEXT  Type, only into that app, only if it is in front
    rustdive type --pid P --key NAME   One key: return, tab, escape, backspace, arrows
    rustdive --version | --help

LANGUAGE
    Matching works in any language: the ranker searches the labels of the app
    itself, not a dictionary. Speech takes the system language; RUSTDIVE_LOCALE
    or --locale overrides it, and without either the fallback is en-US.

MODELS
    Two roles, both configurable: `embed` ranks the tree (default: local Ollama
    with embeddinggemma), `llm` is a large chat model that names other phrasings
    for a goal (default: none). Order: environment, then
    ~/Library/Application Support/rustdive/config.json, then local.
    RUSTDIVE_EMBED_URL / _MODEL / _KEY and RUSTDIVE_LLM_URL / _MODEL / _KEY.

NOT BUILT YET
    menubar, policy compiler
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    match args.first().map(String::as_str) {
        Some("doctor") => {
            let fix = args.iter().any(|a| a == "--fix");
            if doctor::run(fix) {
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
            let goal = positional(&args, &["--pid", "--settle"])
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            match pid {
                Some(p) if !goal.trim().is_empty() => {
                    if run::run(p, goal.trim(), confirm, settle) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                _ => {
                    eprintln!("Usage: rustdive run --pid N GOAL [--confirm] [--settle 180]");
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
            let goals: Vec<String> = positional(&args, &["--pid"]).cloned().collect();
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

            match (text, key) {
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
            if serve::listen(file.as_deref(), &locale, pid, confirm, json, follow) {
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
                eprintln!(
                    "    swiftc -O -parse-as-library -o /tmp/rustdive-bar packaging/menubar/RustDiveBar.swift"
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
        Some("config") => {
            if config::cmd(&args[1..]) {
                ExitCode::SUCCESS
            } else {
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
