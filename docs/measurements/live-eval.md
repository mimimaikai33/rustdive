# 12. Live local-planner eval across fixture goals (2026-12-19)

Measured on the M4 MacBook (macOS 27.2.1), release binary from the working
tree, local Ollama only (`http://127.0.0.1:11434`, model `qwen3.5:4b`). Only
`qwen3.5:4b` ran; `ahmadwaqar/holo-3.1:4b-q4` was present on the endpoint but
not run (live-loop budget). The harness is `bench/live_eval.py`.

## Setup

* Binary: `/Users/sanji/Documents/fastdive/target/release/rustdive`
  * mtime `2026-12-19T11:21:43Z` (1797679303, local 12:21:43), sha256
    `dac203cad1516dd482f481530b0e017055dae4bf7c2539816306745a73c33012`
  * unchanged before and after every pass (`binary_unchanged_during_run: true`).
  * Note: `planner.rs`, `skills.rs`, `task.rs`, `workflows.rs` in the working
    tree carry uncommitted edits from concurrent work; the binary was built
    before those edits and is what was tested here.
* Fixture: `bench/.build/TaskFixture` (built from `bench/fixture.swift`; binary
  mtime 12:07:54 local, newer than the source at 12:07:50).
* Ollama model: `qwen3.5:4b`, digest
  `7f3251fa6878a78a606bcb3c074283306e5ad2ea411a7774a9dd98a4bc7f2d13`.
* Per run: fresh `TaskFixture` process, fresh temp state file seeded by the
  fixture itself (`{"count":0,"name":"","saved":false}`), fresh isolated
  HOME and TMPDIR under a per-run temp dir (deleted afterwards), 0.9 s settle
  after the state file appears.
* Child environment: every inherited `RUSTDIVE_*` variable removed, then
  `RUSTDIVE_PLANNER_URL=http://127.0.0.1:11434`,
  `RUSTDIVE_PLANNER_MODEL=qwen3.5:4b`, `RUSTDIVE_PLANNER_FALLBACK=off`;
  `RUSTDIVE_PLANNER_SHOT` unset.
* Command per run:
  `<binary> do --pid <fixture-pid> <goal> --confirm --json --max-steps 6`
  with a 120 s timeout.
* Exact harness invocations:
  * smoke: `python3 bench/live_eval.py --goals add_save --goal-delay 0`
  * pass A: `python3 bench/live_eval.py --json --goal-delay 1 > /tmp/live_eval_qwen.json`
    (2026-12-19T12:25:41Z–12:28:06Z)
  * pass B: `python3 bench/live_eval.py --json --goal-delay 2 > /tmp/live_eval_qwen2.json`
    (2026-12-19T12:28:17Z–12:30:28Z)
* Success is judged only from the fixture's state file. An oracle passes when
  every key it lists equals the final state value; omitted keys are
  unconstrained and reported. Exit code and RustDive's stop reason are recorded
  but never used as the success criterion.

## Goals and oracles

| Id | Goal (verbatim) | Oracle (state-file subset) |
|---|---|---|
| `add_save` | `Add, then Save` | `{"count": 1, "saved": true}` |
| `add_twice_save` | `Add, then Add, then Save` | `{"count": 2, "saved": true}` |
| `name_save` | `Set the name to Ada, then Save` | `{"name": "Ada", "saved": true}` |
| `german_add_save` | `Hinzufügen, dann Speichern` | `{"count": 1, "saved": true}` |
| `reset_save` | `Add, then Save, then Delete all, then Save` | `{"count": 0, "saved": true}` |

`reset_save` ends at a state unreachable from the initial state (`saved:true`
with `count:0`), so it cannot pass by doing nothing. `name_save` deliberately
allows an extra `count` (only `name` and `saved` are checked).

`bench/live_eval.py` records per step: `step`, `goal`, `result`, `note`,
`target`, `why` and an `action` field read from the step JSON if present. This
binary's step object (`planner.rs::step_json`) has no separate `action` key, so
`action` is `null` in all runs; the model's proposed action is in `goal`
(e.g. `'Add'`, `'Save'`).

## Results

### Smoke (one loop, `add_save`, 2026-12-19T12:24:50Z)

| Goal | Oracle ok | Exit | Stop | Steps | RT | Wall ms | Model ms | State |
|---|---|---|---|---|---|---|---|---|
| `add_save` | yes | 0 | done | 3 | 4 | 37072 | 35573 | `{count:1, name:"Test Task", saved:true}` |

Steps: 1 `sent` `'Test Task'`; 2 `green` Add; 3 `green` Save.

### Pass A (2026-12-19T12:25:41Z–12:28:06Z)

| Goal | Oracle ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state |
|---|---|---|---|---|---|---|---|---|
| `add_save` | no | 1 | tree | 2 | 2 | 19860.4 | 9762.6 | `{count:1, name:"Test Task", saved:false}` |
| `add_twice_save` | no | 1 | tree | 3 | 3 | 39448.3 | 26482.5 | `{count:1, name:"Test Task", saved:false}` |
| `name_save` | yes | 0 | done | 2 | 3 | 21630.3 | 20569.0 | `{count:0, name:"Ada", saved:true}` |
| `german_add_save` | no | 0 | repeat | 4 | 4 | 22006.3 | 21045.4 | `{count:1, name:"Test Task", saved:false}` |
| `reset_save` | no | 0 | done | 4 | 5 | 32455.1 | 30916.3 | `{count:0, name:"", saved:false}` |

Step detail (pass A):

* `add_save`: step 1 `sent` `'Test Task'` (why: "Enter the required text into
  the Name field as the first step of the goal."); step 2 `green` Add; stderr
  tail `Action failed: target app is not frontmost — nothing clicked`; stop
  `tree`, exit 1.
* `add_twice_save`: step 1 `sent` `'Test Task'`; step 2 `green` Add; step 3
  `repeat` Add (note: "the same step again — not clicked twice — try a
  different element or way"); stderr tail `Action failed: target app is not
  frontmost — nothing clicked`; stop `tree`, exit 1.
* `name_save`: step 1 `sent` `'Ada'`; step 2 `green` Save; stop done.
* `german_add_save`: step 1 `sent` `'Test Task'`; step 2 `green`
  `Hinzufügen`; steps 3–4 `repeat` `Hinzufügen`; stop `repeat`.
* `reset_save`: step 1 `green` Add; step 2 `sent` `'Test Task'`; step 3
  `green` Save; step 4 `green` Delete all; stop `done` (no trailing Save
  proposed; `saved` reset to false by Delete all).

### Pass B (2026-12-19T12:28:17Z–12:30:28Z)

| Goal | Oracle ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state |
|---|---|---|---|---|---|---|---|---|
| `add_save` | yes | 0 | done | 3 | 4 | 26482.9 | 25190.1 | `{count:1, name:"Test Task", saved:true}` |
| `add_twice_save` | no | 0 | repeat | 4 | 4 | 27742.7 | 26635.9 | `{count:1, name:"test task", saved:false}` |
| `name_save` | no | 1 | human-input | 0 | 1 | 7303.8 | 7130.4 | `{count:0, name:"", saved:false}` |
| `german_add_save` | no | 0 | repeat | 4 | 4 | 24069.2 | 22849.5 | `{count:1, name:"Test Task", saved:false}` |
| `reset_save` | no | 0 | done | 4 | 5 | 29151.6 | 27499.4 | `{count:0, name:"", saved:false}` |

Step detail (pass B):

* `add_save`: step 1 `sent` `'Test Task'`; step 2 `green` Add; step 3 `green`
  Save; stop done.
* `add_twice_save`: step 1 `sent` `'test task'`; step 2 `green` Add; steps 3–4
  `repeat` Add; stop `repeat`.
* `name_save`: no step completed; one unparsed stderr-style line on stdout
  `"  The person used the machine 564 ms ago — nothing further."`; stop
  `human-input`, exit 1.
* `german_add_save`: step 1 `sent` `'Test Task'`; step 2 `green`
  `Hinzufügen`; steps 3–4 `repeat` `Hinzufügen`; stop `repeat`.
* `reset_save`: step 1 `green` Add; step 2 `sent` `'test item'`; step 3
  `green` Save; step 4 `green` Delete all; stop `done` (no trailing Save).

### Summary (two full passes per goal, `qwen3.5:4b`)

| Goal | Oracle successes | Median wall ms | Median model ms | Stops (A, B) |
|---|---|---|---|---|
| `add_save` | 1/2 (plus the smoke run: 2/3 across all invocations) | 23171.7 | 17476.3 | tree, done |
| `add_twice_save` | 0/2 | 33595.5 | 26559.2 | tree, repeat |
| `name_save` | 1/2 | 14467.0 | 13849.7 | done, human-input |
| `german_add_save` | 0/2 | 23037.8 | 21947.4 | repeat, repeat |
| `reset_save` | 0/2 | 30803.3 | 29207.9 | done, done |
| **All full passes** | **2/10** | — | — | — |

## Observations

* **Unrequested typing into `Name`.** In 8 of the 10 full-pass runs the model's
  first or second step typed an invented value (`Test Task`, `test task`,
  `test item`) into the `Name` field although the goal never mentioned it. The
  oracle ignores `name` for the add/save goals, but this is a real model
  behaviour worth noting (it also means every add/save run had an extra
  `sent` step and an extra model round trip).
* **Repeat guard blocks the second Add.** For `add_twice_save` and
  `german_add_save` the model did press Add / `Hinzufügen` once (`green`) and
  then proposed the same press again; RustDive's repeat guard refused it
  ("the same step again — not clicked twice — try a different element or way")
  and the loop stopped with `repeat`. The 4B model did not express two
  distinct Add clicks. `german_add_save` failed the same way despite the German
  goal resolving to the German-labelled button.
* **Missing trailing Save / early `done`.** For `reset_save` both passes pressed
  Add, typed into Name, pressed Save, pressed Delete all, and then stopped
  `done` without the final Save the goal asked for; the state file had
  `saved:false`, so the oracle failed even though the stop reason said `done`.
* **`name_save`.** Pass A followed the goal exactly (`sent 'Ada'`, `green`
  Save, `done`, oracle `{name:"Ada", saved:true}`). Pass B was stopped by the
  human-input guard after the first model round trip because the machine was
  in concurrent use by another worker ("The person used the machine 564 ms
  ago — nothing further."), so it is an environment interference, not a model
  failure.
* **`tree` / frontmost failure.** In pass A, `add_save` and `add_twice_save`
  ended with stderr `Action failed: target app is not frontmost — nothing
  clicked` and stop `tree` (exit 1) after the fixture window lost frontmost
  status (likely concurrent machine use). The identical smoke and pass-B
  `add_save` runs completed normally (`done`, 3 steps).
* **Timing.** Per-run wall time ranged 7.3–39.4 s; the model's own time was
  7.1–30.9 s across 1–5 full-pass round trips (roughly 5–9 s per round trip,
  including steps that attach the annotated screenshot; the smoke run was
  35.6 s over 4 round trips). The loop's own share stayed between about 1 and
  13 s per run (includes the tree/screenshot work and settle).
* **Real journal untouched.** `/Users/sanji/Library/Application Support/rustdive/journal.jsonl`
  mtime stayed 1797678416.6818914 (12:06:56 local) before and after every
  pass (`journal_mtime_unchanged: true`). No `TaskFixture` process and no
  `rustdive-live-eval-*` temp directory remained after the runs.

## Caveats

* Small n: one model (`qwen3.5:4b`), 1–2 reps per goal, one fixture window;
  no other model ran, so this is not a comparison and not a statistically
  significant benchmark.
* The machine was shared with concurrent work during pass A/B (one
  `human-input` stop, one focus-related `tree` failure), which contaminates
  the numbers; a quiet-machine rerun against the pending rebuilt binary is
  needed for a clean datapoint.
* The fixture is a tiny AppKit window; prompt/model compatibility with its
  labels matters more than any vendor score.
* The binary tested (`dac203ca…`) predates the concurrent uncommitted
  `planner.rs`/`skills.rs`/`task.rs`/`workflows.rs` edits; a rerun is
  expected once the next binary is built. The harness is ready:
  `python3 bench/live_eval.py --models qwen3.5:4b,ahmadwaqar/holo-3.1:4b-q4 --reps 1 --json`.

## Rerun on rebuilt binary (HEAD 6f38f71)

Clean rerun on 2026-12-19 after the working-tree changes landed and
`target/release/rustdive` was rebuilt; the machine was quiet. Earlier sections
above are unchanged.

* Binary: `/Users/sanji/Documents/fastdive/target/release/rustdive`, mtime
  `2026-12-19T12:31:39Z` (local 13:31:39), sha256
  `4915cfd0d13478f35b37a96ce99948e799f0c11445d45e15ffb7e560a8311d7e`,
  unchanged across both passes.
* Fixture and environment identical to the earlier passes (fresh TaskFixture,
  fresh state file, isolated HOME/TMPDIR, `RUSTDIVE_PLANNER_FALLBACK=off`,
  `RUSTDIVE_PLANNER_SHOT` unset, `--confirm --json --max-steps 6`, 120 s
  timeout, oracle = state-file subset only).
* Commands:
  * `python3 bench/live_eval.py --models qwen3.5:4b --reps 1 --json > /tmp/live_eval_rerun_qwen.json`
    (2026-12-19T12:33:40Z–12:36:04Z)
  * `python3 bench/live_eval.py --models ahmadwaqar/holo-3.1:4b-q4 --reps 1 --json > /tmp/live_eval_rerun_holo.json`
    (2026-12-19T12:36:07Z–12:40:21Z)
* Live loops: 5 + 5 = 10.

### `qwen3.5:4b`

| Goal | Oracle ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state |
|---|---|---|---|---|---|---|---|---|
| `add_save` | yes | 0 | done | 3 | 4 | 30870.3 | 29132.5 | `{count:1, name:"Test Task", saved:true}` |
| `add_twice_save` | no | 0 | repeat | 5 | 4 | 27251.6 | 21215.2 | `{count:1, name:"test task", saved:false}` |
| `name_save` | yes | 0 | done | 2 | 3 | 18246.0 | 17179.4 | `{count:0, name:"Ada", saved:true}` |
| `german_add_save` | no | 0 | repeat | 4 | 4 | 22970.4 | 21965.0 | `{count:1, name:"Test Task", saved:false}` |
| `reset_save` | no | 0 | repeat | 6 | 6 | 33676.0 | 32007.0 | `{count:0, name:"Test Task 2", saved:false}` |

2/5 oracle successes. Steps:

* `add_save`: `sent 'Test Task'`; `green` Add; `green` Save; `done`.
* `add_twice_save`: `sent 'test task'`; one `unparsed` step (note "answer was
  not one JSON step — answer one JSON object", stderr "the answer names no
  goal and does not say done"); `green` Add; `repeat` Add ×2.
* `name_save`: `sent 'Ada'`; `green` Save; `done`.
* `german_add_save`: `sent 'Test Task'`; `green` `Hinzufügen`; `repeat`
  `Hinzufügen` ×2.
* `reset_save`: `green` Add; `sent 'Test Task'`; `green` Save; `green`
  Delete all; `sent 'Test Task 2'`; `repeat` Save (the final Save was refused
  as a repeat of the earlier Save, so `saved` stayed false).

### `ahmadwaqar/holo-3.1:4b-q4`

| Goal | Oracle ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state |
|---|---|---|---|---|---|---|---|---|
| `add_save` | yes | 1 | tree | 3 | 3 | 44144.4 | 35747.2 | `{count:1, name:"", saved:true}` |
| `add_twice_save` | no | 0 | repeat | 5 | 5 | 55547.7 | 53770.2 | `{count:1, name:"Ada", saved:false}` |
| `name_save` | yes | 0 | repeat | 5 | 5 | 45231.3 | 43481.7 | `{count:0, name:"Ada", saved:true}` |
| `german_add_save` | yes | 0 | repeat | 4 | 4 | 38846.3 | 37505.5 | `{count:1, name:"", saved:true}` |
| `reset_save` | no | 0 | repeat | 6 | 6 | 59173.3 | 57060.5 | `{count:0, name:"", saved:false}` |

3/5 oracle successes (oracle from the state file only; exit code and stop
reason are not the criterion). Steps:

* `add_save`: `red` Name (note "step ended red — try a different element or
  way"); `green` Add; `green` Save; state already `{count:1, saved:true}`;
  stderr "Postcondition not measurable: ... TaskFixture returns no tree;
  AXWindows=1", stop `tree`, exit 1.
* `add_twice_save`: `red` Name; `sent 'Ada'`; `green` Add; `repeat` Add ×2.
* `name_save`: `red` Name; `sent 'Ada'`; `green` Save; `repeat` `Save button`
  ×2 after the oracle state was already met (`{name:"Ada", saved:true}`).
* `german_add_save`: `green` `Hinzufügen`; `green` `Speichern`; `repeat`
  `Speichern` ×2; oracle already met.
* `reset_save`: `green` Add; `red` Save; `green` `Speichern`; `green`
  Delete all; `repeat` `Speichern`; `repeat` Delete all; final state
  `{count:0, saved:false}` (Delete all undid `saved`).

### Summary (rerun, 1 rep per goal/model)

| Goal | `qwen3.5:4b` ok / wall / model ms | `holo-3.1:4b-q4` ok / wall / model ms |
|---|---|---|
| `add_save` | yes · 30870.3 · 29132.5 | yes · 44144.4 · 35747.2 |
| `add_twice_save` | no · 27251.6 · 21215.2 | no · 55547.7 · 53770.2 |
| `name_save` | yes · 18246.0 · 17179.4 | yes · 45231.3 · 43481.7 |
| `german_add_save` | no · 22970.4 · 21965.0 | yes · 38846.3 · 37505.5 |
| `reset_save` | no · 33676.0 · 32007.0 | no · 59173.3 · 57060.5 |

Totals: `qwen3.5:4b` 2/5, `holo-3.1:4b-q4` 3/5. No `human-input` or
not-frontmost stops occurred in this quiet rerun; the `qwen3.5:4b` pass had no
environment interference. Residual quirks in the rerun: `holo` sometimes
pressed `Name` (`red`), then typed the value anyway, and both models triggered
the repeat guard by proposing the same press again after the goal state was
already reached (so the oracle passed while the stop was `repeat`); `holo`'s
`add_save` oracle passed but the postcondition read failed (`tree`, exit 1);
`qwen3.5:4b` still types invented text into `Name` unrequested, and
`reset_save` failed for both models. Real journal mtime unchanged
(1797678416.6818914); no fixture processes or temp dirs left. Caveats as
above: small n (1 rep per goal/model, one fixture), not a statistically
significant benchmark.

## Second rerun on rebuilt binary (bab9ec3, 2 reps)

Clean 2-rep attempt on 2026-12-19 against the binary rebuilt after HEAD
`bab9ec3`; earlier sections are unchanged. The machine was reported quiet and
Safari closed, but the run recorded repeated HID/focus interruptions
(`human-input` stops and not-frontmost `tree` failures), and the working tree
carried concurrent edits by another worker (`planner.rs`,
`browser-bench.md`), so the machine was not actually free of input/focus
activity during the run.

* Binary: `/Users/sanji/Documents/fastdive/target/release/rustdive`, mtime
  `2026-12-19T12:53:40Z`, sha256
  `5b58b2872407abfca900e49e067e6f452bef138122b6e519ed1c38d48823e967`,
  unchanged across the run (`binary_unchanged_during_run: true`).
* Fixture and environment identical to earlier passes; `--reps 2`; 20 live
  loops (5 goals × 2 models × 2 reps).
* Command:
  `python3 bench/live_eval.py --models qwen3.5:4b,ahmadwaqar/holo-3.1:4b-q4 --reps 2 --json > /tmp/live_eval_rerun_bab9ec3.json`
  (2026-12-19T13:05:38Z–13:16:37Z).
* Success is the state-file oracle only; exit code and stop are not the
  criterion.

### Per-run results

#### `qwen3.5:4b`

| Goal | Rep | Ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state |
|---|---|---|---|---|---|---|---|---|---|
| `add_save` | 1 | yes | 0 | done | 3 | 4 | 24380.8 | 23041.4 | `{count:1, name:"New Task", saved:true}` |
| `add_save` | 2 | yes | 0 | done | 3 | 4 | 25602.2 | 24278.8 | `{count:1, name:"Test Task", saved:true}` |
| `add_twice_save` | 1 | no | 1 | budget | 6 | 6 | 52212.6 | 50274.4 | `{count:3, name:"Test Task", saved:true}` |
| `add_twice_save` | 2 | yes | 1 | unverified | 6 | 6 | 30714.5 | 28870.9 | `{count:2, name:"Test Task", saved:true}` |
| `name_save` | 1 | no | 1 | human-input | 1 | 2 | 22055.9 | 21478.6 | `{count:0, name:"Ada", saved:false}` |
| `name_save` | 2 | no | 1 | tree | 1 | 1 | 5682.9 | 5346.4 | `{count:0, name:"", saved:false}` |
| `german_add_save` | 1 | no | 1 | human-input | 0 | 1 | 10335.2 | 9737.1 | `{count:0, name:"", saved:false}` |
| `german_add_save` | 2 | no | 1 | tree | 0 | 0 | 6140.2 | 0.0 | `{count:0, name:"", saved:false}` |
| `reset_save` | 1 | no | 1 | tree | 1 | 1 | 11973.0 | 11618.0 | `{count:0, name:"", saved:false}` |
| `reset_save` | 2 | no | 1 | budget | 6 | 6 | 61350.8 | 59118.4 | `{count:0, name:"", saved:false}` |

Steps / observations:

* `add_save` r1/r2: `sent 'New Task'` / `sent 'Test Task'`, `green` Add,
  `green` Save, `done`. Both still type an invented name into `Name` before
  clicking.
* `add_twice_save` r1: `sent 'Test Task'`, Add green, Save green, then done
  was refused (`unverified`, note "done claimed, but the goal asks for Add 2
  times and only 1 is confirmed — try a different element or way"); the model
  then pressed `Hinzufügen` green and Add green (count reached 3) and stopped
  `budget` at step 6.
* `add_twice_save` r2: `sent 'Test Task'`, Add green, Save green, done refused
  (same `unverified` note); `Hinzufügen` green (state now `{count:2,
  saved:true}`) and a second done was still refused as `unverified` ("only 1
  is confirmed") — the German-labelled press was not counted toward the
  English "Add 2 times" requirement — stop `unverified`, exit 1 even though
  the state-file oracle passed.
* `name_save` r1: `sent 'Ada'` then stop `human-input` ("The person used the
  machine 1030 ms ago — nothing further."). r2: step 1 `tree`, "target app is
  not frontmost — nothing typed".
* `german_add_save` r1/r2: 0 steps, `human-input` (540 ms) and not-frontmost
  `tree` ("nothing clicked").
* `reset_save` r1: step 1 `tree`, "target app is not frontmost — nothing
  typed". r2: `sent 'Test Task'`, Add green, Save green, Delete all green,
  then done refused (`unverified`: acceptance text "Count: 0 · Saved: yes" is
  not visible), `sent 'Test Task 2'`, stop `budget` at step 6; `saved` stayed
  false.

Median summary (`qwen3.5:4b`, 2 runs per goal, interrupted runs included):
`add_save` 2/2 ok, 24991.5 / 23660.1 ms, stops done/done; `add_twice_save`
1/2, 41463.6 / 39572.7 ms, budget/unverified; `name_save` 0/2,
13869.4 / 13412.5 ms, human-input/tree; `german_add_save` 0/2,
8237.7 / 4868.6 ms, human-input/tree; `reset_save` 0/2, 36661.9 / 35368.2 ms,
tree/budget. Total **3/10** oracle successes.

#### `ahmadwaqar/holo-3.1:4b-q4`

| Goal | Rep | Ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state |
|---|---|---|---|---|---|---|---|---|---|
| `add_save` | 1 | yes | 0 | done | 4 | 5 | 48631.6 | 47213.1 | `{count:1, name:"Ada", saved:true}` |
| `add_save` | 2 | yes | 0 | repeat | 5 | 5 | 48502.5 | 46821.6 | `{count:1, name:"", saved:true}` |
| `add_twice_save` | 1 | no | 1 | human-input | 0 | 1 | 19819.6 | 19490.2 | `{count:0, name:"", saved:false}` |
| `add_twice_save` | 2 | no | 1 | tree | 0 | 0 | 8513.0 | 0.0 | `{count:0, name:"", saved:false}` |
| `name_save` | 1 | yes | 1 | human-input | 3 | 4 | 45648.9 | 44459.0 | `{count:0, name:"Ada", saved:true}` |
| `name_save` | 2 | no | – | timeout | 0 | – | 120014.0 | – | `{count:0, name:"", saved:false}` |
| `german_add_save` | 1 | no | 1 | human-input | 0 | 1 | 11102.2 | 10701.8 | `{count:0, name:"", saved:false}` |
| `german_add_save` | 2 | no | 1 | tree | 0 | 0 | 12720.6 | 0.0 | `{count:0, name:"", saved:false}` |
| `reset_save` | 1 | yes | 1 | tree | 4 | 4 | 39054.8 | 30541.4 | `{count:0, name:"", saved:true}` |
| `reset_save` | 2 | no | 1 | human-input | 0 | 1 | 10362.7 | 10048.8 | `{count:0, name:"", saved:false}` |

Steps / observations:

* `add_save` r1: Add green, Save green, Save `repeat` (the goal-aware repeat
  guard let the loop continue), `sent 'Ada'`; `done`; oracle yes. `add_save`
  r2: Add green, Save green, Save `repeat`, Name `red`, Save `repeat`; stop
  `repeat`; oracle yes (`{count:1, saved:true}`). The repeat-guard fix let
  holo finish both add+save runs, but it still wandered after `saved` was set.
* `add_twice_save` r1/r2 and `german_add_save` r1/r2: 0 steps, interrupted by
  `human-input` ("306 ms ago") and not-frontmost `tree`.
* `name_save` r1: `sent 'Ada'`, Save green, Save `repeat`, then `human-input`
  stop — oracle still met (`{name:"Ada", saved:true}`). r2: no output before
  the 120 s timeout (0 steps, exit None); the model did not answer in time.
* `reset_save` r1: Add green, Save green, Delete all green, `Speichern` green
  → state `{count:0, saved:true}` (oracle yes), then not-frontmost `tree`,
  exit 1. r2: `human-input` at 0 steps.

Median summary (`holo-3.1:4b-q4`, 2 runs per goal, interrupted runs included):
`add_save` 2/2 ok, 48567.1 / 47017.3 ms, done/repeat; `add_twice_save` 0/2,
14166.3 / 9745.1 ms, human-input/tree; `name_save` 1/2, 82831.4 / 44459.0 ms,
human-input/timeout; `german_add_save` 0/2, 11911.4 / 5350.9 ms,
human-input/tree; `reset_save` 1/2, 24708.8 / 20295.1 ms, tree/human-input.
Total **4/10** oracle successes.

### Summary (bab9ec3, 2 reps)

| Goal | `qwen3.5:4b` ok/2 · median wall/model ms · stops | `holo-3.1:4b-q4` ok/2 · median wall/model ms · stops |
|---|---|---|
| `add_save` | 2/2 · 24991.5/23660.1 · done, done | 2/2 · 48567.1/47017.3 · done, repeat |
| `add_twice_save` | 1/2 · 41463.6/39572.7 · budget, unverified | 0/2 · 14166.3/9745.1 · human-input, tree |
| `name_save` | 0/2 · 13869.4/13412.5 · human-input, tree | 1/2 · 82831.4/44459.0 · human-input, timeout |
| `german_add_save` | 0/2 · 8237.7/4868.6 · human-input, tree | 0/2 · 11911.4/5350.9 · human-input, tree |
| `reset_save` | 0/2 · 36661.9/35368.2 · tree, budget | 1/2 · 24708.8/20295.1 · tree, human-input |
| **Total** | **3/10** | **4/10** |

Runs without an interruption stop (`human-input`, not-frontmost `tree`,
`timeout`): `qwen3.5:4b` 3/5 (`add_save` 2/2, `add_twice_save` 1/2,
`reset_save` r2 no); `holo-3.1:4b-q4` 2/2 (`add_save` both; its other runs
were interrupted, except `reset_save` r1 which met the oracle before a
not-frontmost `tree` stop).

### Observations

* **Repeat/done fixes in action.** The goal-aware repeat guard let `holo`
  press Save and continue to `done` on `add_save` (2/2, previously 1/1 with
  the repeat stopping it). On `add_twice_save`, `qwen`'s early `done` after
  one Add was refused (`unverified`: "asks for Add 2 times and only 1 is
  confirmed") and the model went back and pressed again; in rep 2 the state
  file ended at `{count:2, saved:true}` (oracle yes) but the final done was
  still refused as `unverified` because the second press was the German
  `Hinzufügen` button, which the repeat/confirmation count did not credit as
  an `Add`. `reset_save` done was refused because "Count: 0 · Saved: yes" was
  not yet visible; the model then typed again instead of proposing Save and
  ran out of steps (`budget`).
* **Invented typing into `Name` persists.** `qwen3.5:4b` typed an invented
  value into `Name` at the start of every add/reset run that got a step in
  (`add_save` r1/r2, `add_twice_save` r1/r2, `reset_save` r1/r2: "New Task",
  "Test Task", "Test Task 2") and typed the requested "Ada" in `name_save`
  r1; `holo` only typed when its plan included a name ("Ada" in `add_save`
  r1 and `name_save` r1).
* **Interruptions dominated this run.** 13 of 20 runs were affected by
  external interference: 6 `human-input` stops, 6 not-frontmost `tree`
  failures, 1 120 s timeout (`holo` `name_save` r2). Two of the interrupted
  runs (`holo` `name_save` r1, `holo` `reset_save` r1) still met the oracle
  before the stop. Wall/model medians above therefore mix interrupted runs
  with completed ones and are not a latency comparison.

### Caveats

* Small n: 2 reps per goal/model, one fixture, shared machine with concurrent
  worker activity during the run; not a statistically significant benchmark.
* The oracle is the fixture state file only; exit codes and stops are recorded
  as-is (including the `unverified` stop on an oracle-passing run).
* Real journal mtime unchanged
  (`/Users/sanji/Library/Application Support/rustdive/journal.jsonl`,
  1797678416.6818914); no `TaskFixture` process or temp dir left; binary sha256
  unchanged before and after.

## Quiet final measurement on `a820c97` (2 reps)

Binary `/Users/sanji/Documents/fastdive/target/release/rustdive`, sha256
`a799fadd8bec0a70ab5ee7899137f7493b21224be65216d4eb345be01a690c9e` (unchanged
during the run), HEAD `a820c97`. Command, run without parallel work:

`python3 bench/live_eval.py --models qwen3.5:4b --reps 2 --max-steps 6 --timeout 120 --goal-delay 1.5 --json > /tmp/live_eval_final_a820c97.json`

Window 2026-12-19T13:28:09Z–13:32:24Z, local Ollama `qwen3.5:4b`, 10 live
loops; real journal mtime unchanged (`journal_mtime_unchanged: true`).

| Goal | Reps ok | Stops | Median wall ms | Final state |
|---|---|---|---|---|
| `add_save` | 2/2 | done, done | 21004.0 | `{count:1, saved:true}` (plus invented `name:"Test Task"`) |
| `add_twice_save` | 2/2 | done, repeat | 28021.0 | `{count:2, saved:true}` both |
| `name_save` | 2/2 | done, done | 13179.8 | `{name:"Ada", saved:true}` both |
| `german_add_save` | 1/2 | done, repeat | 22833.8 | rep 1 `{count:1, saved:true}`; rep 2 ended `repeat` at `{count:0, saved:false}` |
| `reset_save` | 2/2 | budget, budget | 29505.0 | `{count:0, saved:true}` both (oracle met; model then ran out of steps after an extra step) |

**9/10 oracle successes**, including the two targeted goals `add_twice_save`
2/2 and `reset_save` 2/2. `add_save`/`name_save` continue to show invented
typing into `Name` ("Test Task", "test task") even though the oracle subset
does not constrain `name`; the deterministic invented-typing guard is in the
follow-up commit and is covered by unit tests there. Caveats: small n (2
reps, one model, one fixture), no baseline significance claim; wall medians
include repeated/`budget` steps.
