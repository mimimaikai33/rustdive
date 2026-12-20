# Local planner A/B: qwen3.5:4b vs ahmadwaqar/holo-3.1:4b-q4 on TaskFixture

The earlier runs below are historical: at that binary, an unset vision variable
meant thin-tree `auto`. The current default is text-first for ordinary control
goals; explicit `auto` retains the old behavior. The latest small-sample
comparison and the no-secondary fallback fix are recorded at the end.

Measured on 2026-12-19 on the local M4 MacBook (16 GB), macOS 27.2.1, with
`rustdive 0.0.24` (`target/release/rustdive`, built at HEAD `57bbab3`) and the
AppKit fixture `bench/.build/TaskFixture` from `bench/fixture.swift`.

The harness is `bench/planner_ab.py`. It runs the real `rustdive do` loop, one
fresh fixture window and one fresh state file per run, and judges success only
by the external state file. RustDive's own exit code and stop reason are
recorded but are not the oracle.

## Models

Both are local Ollama models on `127.0.0.1:11434`, confirmed with
`curl http://127.0.0.1:11434/api/tags`:

- `qwen3.5:4b` — safetensors/MLX `nvfp4`, capabilities `completion, vision,
  thinking, tools`
- `ahmadwaqar/holo-3.1:4b-q4` — GGUF `Q4_K_M`, family `qwen35`, capabilities
  `tools, thinking, completion, vision`

The user's active config was read only (`planner` is `qwen3.5:4b`); it was not
edited. Each run used an isolated temporary HOME and TMPDIR with no config file.

## Exact command and environment

Fixture goal: `Add, then Save`. External oracle:
`{"count": 1, "saved": true}` (full state also recorded).

Harness invocations:

```
python3 bench/planner_ab.py --reps 1          # smoke run: one run per model
python3 bench/planner_ab.py --reps 2 --json   # formal run: two runs per model
```

Per-run child command (timeout 120 s, bounded to 4 steps):

```
target/release/rustdive do --pid <fixture-pid> "Add, then Save" \
  --confirm --json --max-steps 4
```

Child environment (all inherited `RUSTDIVE_*` variables removed, including
`RUSTDIVE_PLANNER_SHOT`; `HOME` and `TMPDIR` point at the run's temp dir):

```
RUSTDIVE_PLANNER_URL=http://127.0.0.1:11434
RUSTDIVE_PLANNER_MODEL=<model>
RUSTDIVE_PLANNER_FALLBACK=off
```

No remote endpoint was configured or used; `RUSTDIVE_PLANNER_SHOT` was unset;
At that binary `RUSTDIVE_PLANNER_VISION` was unset, which then meant `auto`, so
the thin fixture tree could attach the local Set-of-Mark screenshot path. The real journal mtime was
verified unchanged; temporary dirs were removed and fixtures terminated.

## Per-run results

Runs 1–3 per model are all identical harness settings: run 1 is the smoke
invocation, runs 2–3 are the two formal invocations. Model times are the
planner-reported model round-trip totals.

| Model | Run | Oracle ok | Exit | Stop | Steps | Model round trips | Wall ms | Model ms | Final state | Step results / reason |
|---|---|---:|---:|---|---:|---:|---:|---:|---|---|
| `qwen3.5:4b` | 1 | yes | 1 | `budget` | 4 | 4 | 37123.3 | 35694.0 | `count=1, name="Test Task", saved=true` | type-like `"Test Task"` (`sent`), Add green, Add repeat, Save green |
| `qwen3.5:4b` | 2 | yes | 1 | `budget` | 4 | 4 | 37151.6 | 35384.9 | `count=1, name="Test Task", saved=true` | same: `"Test Task"` sent, Add green, Add repeat, Save green |
| `qwen3.5:4b` | 3 | yes | 1 | `budget` | 4 | 4 | 38218.1 | 36608.9 | `count=1, name="Test Task", saved=true` | same: `"Test Task"` sent, Add green, Add repeat, Save green |
| `ahmadwaqar/holo-3.1:4b-q4` | 1 | no | 1 | `model` | 3 | 3 | 58887.4 | 37445.6 | `count=2, name="", saved=false` | Add green, Add repeat, `Hinzufügen` green; then model/vision timeout, stderr `Chat model: timeout while reading (vision: ...; no fallback model)` |
| `ahmadwaqar/holo-3.1:4b-q4` | 2 | no | 1 | `red` | 2 | 2 | 20400.4 | 18979.6 | `count=0, name="", saved=false` | `Name` red, `Name` red (no state change) |
| `ahmadwaqar/holo-3.1:4b-q4` | 3 | yes | 1 | `budget` | 4 | 4 | 39191.6 | 37786.0 | `count=1, name="Ada", saved=true` | Add green, `"Ada"` sent, Save green, `CloseButton` green |

No output parse errors were recorded (`unparsed_lines` empty); all runs
reported the requested model with `fallback: null`.

## Human summary (3 runs per model)

```
qwen3.5:4b: 3/3 oracle success · median wall 37151.6 ms · median model 35694.0 ms
            · stops ['budget', 'budget', 'budget']
ahmadwaqar/holo-3.1:4b-q4: 1/3 oracle success · median wall 39191.6 ms ·
            median model 37445.6 ms · stops ['model', 'red', 'budget']
```

Formal 2-rep JSON invocation summary (the `--json` summary object):

```json
{
  "qwen3.5:4b": {
    "runs": 2,
    "successes": 2,
    "median_wall_ms": 37684.8,
    "median_model_ms": 35996.9,
    "stops": ["budget", "budget"]
  },
  "ahmadwaqar/holo-3.1:4b-q4": {
    "runs": 2,
    "successes": 1,
    "median_wall_ms": 29796.0,
    "median_model_ms": 28382.8,
    "stops": ["red", "budget"]
  }
}
```

Small actual JSON record excerpt (formal run 1; fields such as
`step_results` and `stderr_tail` omitted for brevity):

```json
{
  "started_utc": "2026-12-19T11:17:46+00:00",
  "goal": "Add, then Save",
  "oracle": {"count": 1, "saved": true},
  "planner_fallback": "off",
  "planner_shot_env": null,
  "reps": 2,
  "timeout_s": 120.0,
  "runs": [
    {
      "model": "qwen3.5:4b",
      "rep": 1,
      "success": true,
      "exit_code": 1,
      "stop": "budget",
      "steps": 4,
      "wall_ms": 37151.6,
      "model_ms": 35384.9,
      "model_round_trips": 4,
      "model_reported": "qwen3.5:4b",
      "fallback": null,
      "state": {"count": 1, "name": "Test Task", "saved": true}
    }
  ]
}
```

## Observations and caveats

- **The oracle says both models can reach `count=1, saved=true`; neither run
  was a clean, claimed completion.** Every run exited 1 and no run had stop
  `done`: qwen ended `budget` after 4 steps with the right count/saved state,
  holo reached the same state once out of three (`budget`) after also closing
  the window and typing `Ada`.
- **Both models performed unrequested typing into the focused `Name` field**
  (qwen `"Test Task"`, holo `"Ada"`), which is why the full state in some runs
  has a non-empty `name`. The minimal oracle from the brief
  (`count == 1, saved == true`) still passes; exact-state cleanliness would
  not. This is planner-prompt/model compatibility evidence, not a vendor
  benchmark score.
- **Duplicate-language fixture controls affect holo.** The fixture exposes
  both `Add` and `Hinzufügen` with the same action; holo run 1 clicked `Add`,
  repeated it, then clicked `Hinzufügen`, reaching `count=2`. qwen repeated
  `Add` but the repeat guard refused the second click and it proceeded to
  `Save`.
- **A model/vision timeout is a real result here**, not a harness crash:
  holo run 1 hit `stop=model` with stderr `Chat model: timeout while reading
  (vision: primary planner failed: timeout while reading; no fallback model)`.
  No fallback was allowed by `RUSTDIVE_PLANNER_FALLBACK=off`.
- **Small sample (3 runs per model).** The numbers are directional evidence on
  one fixture and one prompt, not statistically significant latency or quality
  rankings. Cold model loading is included in the first run of each model.
  Actual planner prompt/model compatibility matters more than vendor benchmark
  scores.
- `RUSTDIVE_PLANNER_SHOT` was unset and the harness strips all inherited
  `RUSTDIVE_*` variables; all model traffic went to local
  `http://127.0.0.1:11434`.

## Post-prompt-diet rerun (rebuilt binary)

On 2026-12-19T11:22:48+00:00 `python3 bench/planner_ab.py --reps 1 --json` was
rerun against the rebuilt `target/release/rustdive` (`0.0.24`, binary timestamp
12:21 local, current tree with planner top-32 candidate selection and compact
TaskState prompt changes). Goal, oracle, isolation, env overrides, timeout and
`--max-steps 4` were unchanged; local Ollama only; one run per model.

| Model | Oracle ok | Exit | Stop | Steps | Model round trips | Wall ms | Model ms | Final state | Step results |
|---|---:|---:|---|---:|---:|---:|---:|---|---|
| `qwen3.5:4b` | yes | 0 | `done` | 3 | 4 | 36034.1 | 34153.7 | `count=1, name="New Task", saved=true` | `"New Task"` sent, Add green, Save green |
| `ahmadwaqar/holo-3.1:4b-q4` | yes | 1 | `budget` | 4 | 4 | 38440.1 | 36650.8 | `count=1, name="", saved=true` | Name red, Add green, Save green, CloseButton green |

Both models reached the external oracle (`count=1, saved=true`) on this one
run; qwen reported `done` with exit 0 for the first time, while holo still
exited 1 after hitting the 4-step budget following a `CloseButton` click (its
oracle state was already satisfied at step 3). Caveats: this is n=1 per model
and not comparable statistically to the earlier 3-run table; qwen again typed
unrequested text into the focused `Name` field (`"New Task"`), so exact-state
cleanliness still fails even though the minimal oracle passes; holo no longer
timed out here but still began with a red `Name` click. Prompt/model
compatibility remains the decisive factor.

## Current working-tree check (2026-12-19)

The current debug binary was measured through the same isolated
`bench/planner_ab.py` run function, with a fresh fixture and state file per run,
`RUSTDIVE_PLANNER_FALLBACK=off`, local `127.0.0.1:11434` only, and the external
oracle `count == 1 && saved == true`. These are small, sequential samples on one
fixture; model warmth and endpoint load varied, so they are not a statistically
valid speed or quality ranking.

| Binary / vision mode | qwen3.5:4b | ahmadwaqar/holo-3.1:4b-q4 |
|---|---|---|
| Before the latest fixes, explicit `auto` | 0/3 oracle successes; invented type refusals | 0/1; no-secondary image-fallback error |
| Before the latest fixes, explicit `off` | 3/3 successes, `done` | 1/1 success, `done` |
| Fallback fix plus the later-reverted repair-prompt experiment, explicit `auto` | 0/2 successes; invented type refusals | 0/1; red steps, but no fallback crash |
| New unset, text-first default | 2/2 successes, `done`; wall 20724.0 / 4935.3 ms | 0/1; local text request timed out after 20370.1 ms with fallback disabled |

The no-secondary image failure was fixed in `FallbackModel`: it no longer
latches the primary off when no secondary exists, so the planner's text repair
can ask the primary. The full-loop regression is
`image_failure_without_a_secondary_still_repairs_with_primary_text`. The default
change is deliberately narrow: unset vision attaches screenshots for explicit
visual goals, explicit `auto` retains thin-tree screenshots, `on` forces them,
and `off` disables them. The holo timeout is retained as a negative result, not
hidden by a success claim.

A 256-vs-512 output-token A/B was **not** run: `llm.rs` hardcodes 512 for text,
image and `/completion`, with no planner-scoped control. Changing those lines
would alter every model role, so no token-limit or speedup claim is made. Real
Safari/Mail Automation consent flows and a 30-minute daily-use soak were not run.
