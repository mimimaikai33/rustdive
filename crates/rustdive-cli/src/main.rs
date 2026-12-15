use std::process::ExitCode;

use rustdive::{
    bench, doctor, dump, latency, models, plan, press, replay, run, serve, task, watch,
};

const USAGE: &str = "rustdive - computer use, local. No account, no network, no key.

USAGE
    rustdive doctor [--fix]      Environment, permissions, inference, signature
    rustdive dump [--pid P]      Accessibility tree as JSONL
    rustdive watch [--pid P]     Long run over one connection, with percentiles
    rustdive serve               Service: keeps connections and the cache warm
    rustdive status              Is the service running, and what does it know
    rustdive trust [--ask]       What the service may do; --ask asks the system
    rustdive latency --pid P ID  How late the system reports a change
    rustdive speech --file FILE  Speech to text, local, via the service
    rustdive ask --pid P GOAL    Like plan, but over the service
    rustdive replay              Check the journal: chain, head, last entries
    rustdive models              Which models are there, and how fast
    rustdive plan --pid P GOAL   Rank candidates; --semantic takes path 2
    rustdive press --pid P ID    Preview an action; with --confirm run it
    rustdive run --pid P GOAL    See, rank, check, act, verify
    rustdive task --pid P G1 G2  Several acts, each with its own postcondition
    rustdive bench --pid P GOAL  Measure: stages, percentiles, control with --no-act
    rustdive type --text TEXT    Type into the focused element
    rustdive type --key NAME     One key: return, tab, escape, backspace, up/down/left/right
    rustdive --version | --help

LANGUAGE
    Matching works in any language: the ranker searches the labels of the app
    itself, not a dictionary. Speech takes the system language; RUSTDIVE_LOCALE
    or --locale overrides it, and without either the fallback is en-US.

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
            if dump::run(limit, pid, a11y, repeat) {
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
            // Typing goes into the focused element and nowhere else. That is
            // why there is no --pid here: the target is whatever holds the
            // focus, and the caller is who sets it.
            let text = flag_value(&args, "--text");
            let key = flag_value(&args, "--key");

            match (text, key) {
                // Via the service, not from this process: an event needs the
                // permission of the program that posts it, and that is the
                // bundle. Without a service the direct path stays as a
                // fallback — it only works if the caller itself holds the
                // permission.
                (Some(t), None) => {
                    if let Some(v) = serve::type_text(&t) {
                        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                        let ms = v.get("ms").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        if ok {
                            println!("{} characters in {ms:.1} ms", t.chars().count());
                        } else {
                            eprintln!("The service could not type: {v}");
                        }
                        if ok {
                            ExitCode::SUCCESS
                        } else {
                            ExitCode::from(1)
                        }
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
                    if let Some(v) = serve::press_key(&name) {
                        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                        if !ok {
                            eprintln!("The service could not deliver the key: {v}");
                        }
                        return if ok {
                            ExitCode::SUCCESS
                        } else {
                            ExitCode::from(1)
                        };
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
                    eprintln!("Usage: rustdive type --text \"Hello\" | rustdive type --key return");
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
