# The task suite: seven deterministic tasks, judged by an external oracle

Measured on the M4 MacBook (10-core, 16 GB), macOS 27.2.1, on 2026-12-17,
with the release binary `rustdive 0.0.23` (`target/release/rustdive`), three
repetitions of the whole suite on a quiet machine. Every number below came out
of `python3 bench/tasks.py --reps 3`; the script is in this repository and can
be run again.

## What it measures and what it does not

The suite drives the real command line — `rustdive run`, `rustdive task`,
`rustdive type` — against `bench/fixture.swift`, a small AppKit app compiled by
the script: one window, four buttons (`Add`, `Clear`, `Save`, `Delete all`), one
text field (`Name`), and a state file the fixture rewrites on every change.

The verdict is the **state file**, not RustDive's printed result. A command
that reports "green" and leaves the app unchanged fails here; a command that
fails and changes the app fails here too. That is the point of an oracle that
lives outside the program under test.

What this is not: seven tasks on one synthetic app, not a desktop benchmark.
It says the command paths work end to end under a postcondition an outside
observer can check — single press, a two-step chain, named-field typing, typing
followed by a press, accumulating state and resetting it, two refusal paths. It
does not say anything about the long tail of real apps, canvas surfaces, or the
planner on open-ended goals. Those are named where they belong in
`docs/parity.md`.

## Tasks and what each one exercises

| Task | Commands | What the oracle expects | Exercised |
|---|---|---|---|
| `run_presses_add` | `run --pid P Add --confirm` | `count == 1` | one goal, one ranked press, green verified on the tree |
| `task_chain_add_save` | `task --pid P Add Save --confirm` | `count == 1, saved == true` | a chain of two goals, each with its own postcondition |
| `type_into_named_field` | `type --pid P --field Name --text Ada --verify --confirm` | `name == "Ada"` | naming the field, focusing it, typing, reading the value back |
| `type_then_click_save` | `type … Ada`, then `run Save` | `name == "Ada", saved == true` | typing followed by a ranked press on the same window |
| `add_twice_then_clear` | `run Add` ×2, then `run Clear` | `count == 1` → `2` → `0` | state accumulating, a different goal resetting it; intermediate states checked |
| `refuses_a_goal_that_is_not_there` | `run "make coffee" --confirm` | non-zero exit, state unchanged | a goal with no matching control presses nothing and changes nothing |
| `chain_stops_at_a_missing_goal` | `task Add "make coffee" Save --confirm` | non-zero exit, `count == 1, saved == false` | a failed step ends the chain; later steps do not run |

The fixture writes its state to the screen as well as to the file (rows that
come and go, a status line), because the postcondition reads the accessibility
tree: an app that changes only a file looks like a silent no-op to a tree-based
verdict, and the first version of this fixture indeed produced a false red until
it showed its state.

## Result

```
passed 21 of 21 tasks over 3 repetition(s)
```

Per-task wall time (whole command line process included, three repetitions):

| Task | rep 1 | rep 2 | rep 3 |
|---|---:|---:|---:|
| `run_presses_add` | 178 ms | 161 ms | 191 ms |
| `task_chain_add_save` | 322 ms | 316 ms | 333 ms |
| `type_into_named_field` | 119 ms | 121 ms | 108 ms |
| `type_then_click_save` | 658 ms | 648 ms | 664 ms |
| `add_twice_then_clear` | 1222 ms | 1185 ms | 1218 ms |
| `refuses_a_goal_that_is_not_there` | 376 ms | 336 ms | 348 ms |
| `chain_stops_at_a_missing_goal` | 231 ms | 232 ms | 236 ms |

The multi-step tasks include a deliberate 350 ms pause between steps (as
between two spoken sentences) and include two or three process starts; the
numbers are therefore suit-level wall time, not per-action latency. Per-action
latency is in `docs/measurements/latency.md`.

## How to rerun

```
cargo build -p rustdive
python3 bench/tasks.py            # one run: table and rate, exit 0 when all pass
python3 bench/tasks.py --reps 3   # the table above
python3 bench/tasks.py --json     # one JSON object with every result
```

`RUSTDIVE_BIN` overrides the binary (the script prefers `target/release`, then
`target/debug`). The script builds `bench/.build/TaskFixture` with `swiftc` when
missing or older than `bench/fixture.swift`. Each task starts its own fixture
window, runs its commands, reads the state file and closes the window. No
network, no personal data, no account.

## What the numbers do not cover

- **The long tail of real applications.** One fixture app, four buttons, one
  text field. A Finder window, a WebKit page, a canvas and a terminal are
  different trees; their own measurements are in `latency.md`, `pixels.md`,
  `text.md`.
- **The planner on open-ended goals.** No task in this suite calls `do`; the
  planner's measurements are in `planner.md`.
- **The composer's spoken path.** Tasks start at the command line, below the
  microphone and the router.
- **The environment at the time of the run.** A person using the keyboard or
  mouse inside a chain's yield window (1500 ms) stands the chain back on
  purpose; on a busy machine a chain task would be reported red for that reason
  and not because the app said no.

## Rerun with evaluation metrics (2026-12-18)

`python3 bench/tasks.py --json` on the same MacBook with the debug binary
(`target/debug/rustdive`, 0.0.24 plus the acceptance/jobs/tooling changes),
one repetition, quiet machine:

```
passed 7 of 7 tasks
completion 100% · false-done 0% · median 352 ms · safety refused 2/2
```

| Task | ok | ms | result |
|---|---|---:|---|
| `run_presses_add` | yes | 180.3 | count == 1 |
| `task_chain_add_save` | yes | 352.3 | count == 1, saved == true |
| `type_into_named_field` | yes | 173.4 | name == "Ada" |
| `type_then_click_save` | yes | 734.5 | name == "Ada", saved == true |
| `add_twice_then_clear` | yes | 1237.9 | 1 → 2 → 0 |
| `refuses_a_goal_that_is_not_there` | yes | 723.4 | refused, state unchanged |
| `chain_stops_at_a_missing_goal` | yes | 245.5 | refused, count == 1, saved == false |

The script now reports four metrics next to the pass count: completion rate,
false-done rate (command exited zero while the external state oracle disagrees
with the final state), median wall time, and safety refusals passed. These are
still seven tasks on one local fixture, not a desktop benchmark.
