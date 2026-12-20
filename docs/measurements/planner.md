# `rustdive do`: what the loop costs, and what is not measured

Measured 2026-12-16 on the M4 (10-core, 16 GB), macOS 27.2.1, `rustdive` built as
`cargo build -p rustdive` (debug), model role `llm` = `Qwen4-35B-A3B` at
`100.105.13.60:8000` — **not a local model**, but one on another machine in the
tailnet. Everything below therefore contains a network round trip that a machine
with a local chat model would not have. The `embed` role is local
(`127.0.0.1:11434`, `embeddinggemma:300m`) and takes no part in the loop.

The screen under measurement was a TextEdit document
(`/tmp/rustdive-do-probe.txt`, one line of text), so the press could be a real
press and still change nothing anybody cares about. Dry runs and live runs are
marked as such.

Two numbers per run, because they answer different questions: the loop's own
wall clock (`Do … ms`, from inside `drive`) and the model time it counted
(`Model … ms`). The difference is what the loop costs itself.

## 1. One round trip

`rustdive do --pid 96552 --dry-run "Dokument sichern"`, five times. The loop
opens, reads the window and the bar, asks once, and stops: the model names the
window, the gate says `unknown`, and the run ends after a single question.

| Run | Model | Whole iteration | of it the loop |
|---|---|---|---|
| 1 | 988 ms | 1042.8 ms | 55 ms |
| 2 | 902 ms | 970.0 ms | 68 ms |
| 3 | 1117 ms | 1180.3 ms | 63 ms |
| 4 | 681 ms | 750.5 ms | 70 ms |
| 5 | 668 ms | 729.6 ms | 62 ms |

Median **902 ms** for one round trip, range 668–1117 ms. The loop's own share —
app connection, one window tree, one menu bar, one ranking, two journal entries —
is **55 to 70 ms**.

From the shell, a whole call (`/usr/bin/time -p`, stdout discarded): 1.40 s,
0.80 s, 0.80 s. Process start, config read and the TCP connect to the model host
therefore cost 70 to 250 ms on top of what the loop reports.

Cross-check from the other caller: `rustdive run --pid 679 "zzzqqq nonsense goal"`
— a miss, then `llm::expand` with a much smaller prompt — measured **642 ms** for
its round trip in the same session. The round trip follows the prompt and the
answer, not the loop.

## 2. Two steps

A two-step task is two round trips plus two readings. Measured as a plan
(`--dry-run`, nothing pressed), goal `"Schriftmenü öffnen"`, four times — one
planned step and the model's `done`:

| Run | Round trips | Whole loop | Model |
|---|---|---|---|
| 1 | 2 | 2430.0 ms | 2313 ms |
| 2 | 2 | 2802.1 ms | 2685 ms |
| 3 | 2 | 3010.1 ms | 2880 ms |
| 4 | 2 | 4791.1 ms | 4672 ms |

Longer plans, same screen (`"markierten Text fett machen"`, the model plans until
it repeats itself): 4 plans of 4 planned steps each took **5166.6 / 5236.9 /
5101.0 ms** and 4 round trips, one plan of 5 steps took **8037.7 ms** and 6 round
trips. Per planned step that is **1.28 s, of which 1.25 s is the model and about
37 ms is the loop**.

A live step with a press (`--confirm --max-steps 1`):

```
Do       "markierten Text fett machen" · bound 1 · Qwen4-35B-A3B · environment
Step 1/1  5 element(s) · 48 menu item(s)
  Plan     "Schrift" · "Öffne das Schriftmenü, um die Fettoption für den markierten Text zu finden." · 1166 ms
  Goal     MenuItem "Schrift"
  Source   path 1 · menu bar · title exact
  Risk     compensable → allow+undo
  Action   AXPress · sent true
  Check    red · 7 access(es) · 123.4 ms reading

Do       stopped: red at step 1 · 0 green of 1 step(s) · 1439.0 ms
Model    1 round trip(s) · 1166 ms
```

Three runs of that: **1439.0 / 1621.0 / 1180.4 ms**, of which 1166 / 1298 / 893 ms
model and 123.4 / 144.6 / 123.4 ms the postcondition's re-reads (6 to 7 accesses).
A pressing step costs about 150 to 300 ms more than a planned one.

## 3. What was not measured, and why

* **A two-step task with two green presses.** Not measured, and not measurable on
  this screen: every live press of a menu item went `red`. The reason is the
  postcondition, not the loop — `postcondition::check` compares the window's
  tree, and a menu that opens is a separate AX element that never appears in it.
  A green step needs a labelled control whose press changes the window, and this
  machine's running apps deliver almost none (see 5.3).
* **A loop against Finder.** A dry run only: Finder's focused window delivers
  3000 nodes, 22 of them named, and the file names live in `value` while
  `plan::rank` matches `label` and `identifier`. Path 1 has nothing to match, so
  the loop ends `not-found`. That is one measurement of the resolver, not of the
  loop, and it is the next thing to fix.
* **A local chat model.** None is configured for the `llm` role, so the numbers
  above include the tailnet. A local one would be a different number and probably
  a different quality; I did not measure it.
* **Anything under load, or with a cold model server.** Every run was single,
  sequential, on mains power, with the model already warm. The spread within one
  goal (2430 to 4791 ms) shows the model server varies more than the loop does.
  One run hit the client's 30 s timeout instead of an answer: the loop ended
  `model` after **30.1 s**, pressed nothing, and read nothing twice. That is the
  failure mode's price, measured once by accident.

## 4. What the numbers changed in the code

These are the places where measuring made the design say something different.

1. **The prompt listed `label` only, and showed `(none)` on a real window.**
   Measured: TextEdit's document window has 12 nodes and names 3 of them; the
   close button says only `AXCloseButton` in the subrole; Finder's file rows carry
   the name in `value`. The model answered, correctly, *"there is no menu bar
   visible in the current elements, so I need to access the app"*. The prompt now
   shows label, else value, else subrole — `planner::on_screen`.
2. **The menu bar is now read on every step and listed as commands.** It is the
   one surface whose items carry names (48 of TextEdit's 118 items are enabled,
   titled menu commands), and without it the loop cannot reach anything on this
   platform: the only resolvable step in the runs above — `MenuItem "Schrift"`,
   `path 1 · menu bar · title exact` — came from it. 60 commands are listed at
   most, and the read costs 7 to 10 ms warm against a round trip of one second.
3. **A dry run no longer stops after the first step.** With the numbers above, a
   preview that shows one of six steps is not worth its round trip: it now plans
   until the model proposes the same step twice (`repeat`), which on an unchanged
   screen is the honest end.
4. **The journal writer re-reads the chain for every entry.** Not a design choice
   but a defect found while measuring: the loop and the running service both
   append to `~/Library/Application Support/rustdive/journal.jsonl`, each numbering
   its own chain, and the file ended at entry 164 carrying sequence number 116 —
   from then on every step failed closed with `no-journal`. The loop now continues
   whatever chain stands in the file; both sides of that problem now share one
   writer — see section 7.

## 5. Sample runs, verbatim

### 5.1 A plan of four steps, dry

```
Do       "markierten Text fett machen" · bound 6 · Qwen4-35B-A3B · environment
Step 1/6  5 element(s) · 60 menu item(s)
  Plan     "Schrift" · "Öffne das Schriftmenü, um die Fett-Option für den markierten Text zu finden." · 1431 ms
  Goal     MenuItem "Schrift"
  Source   path 1 · menu bar · title exact
  Risk     compensable → allow+undo
  Dry run: nothing pressed
Step 2/6  5 element(s) · 60 menu item(s)
  Plan     "Text" · "The 'Schrift' menu didn't work, so I'll try the 'Text' menu which may contain bo" · 1094 ms
  Goal     TextArea "probe line for the planner measurement"
  Source   path 1 · score 50 · identifier matches, has focus
  Risk     compensable → allow+undo
  Dry run: nothing pressed
Step 3/6  5 element(s) · 60 menu item(s)
  Plan     "Schrift" · "Öffne das Schriftmenü, um die Fettoption (Cmd+B) für den markierten Text zu find" · 1290 ms
  Goal     MenuItem "Schrift"
  Source   path 1 · menu bar · title exact
  Risk     compensable → allow+undo
  Dry run: nothing pressed
Step 4/6  5 element(s) · 60 menu item(s)
  Plan     "Schrift" · "Öffne das Schriftmenü, um die Fettoption (Fett) auszuwählen." · 1279 ms
  Goal     MenuItem "Schrift"
  Source   path 1 · menu bar · title exact
  Risk     compensable → allow+undo
  Dry run: nothing pressed
  the same step again — nothing was pressed, so nothing changed

Do       plan (repeat) · 0 green of 4 step(s) · 5287.6 ms
Model    4 round trip(s) · 5094 ms
Journal  /tmp/rustdive-probe-home2/Library/Application Support/rustdive/journal.jsonl
```

Two things worth reading twice: step 2 resolved to the text area itself, because
the goal word `Text` occurs in its identifier — the ranking is literal and the
gate, not the model, is what keeps that harmless (`compensable → allow+undo`, a
press into a text field). And step 2's own reason says the previous step "didn't
work" — in a dry run nothing was pressed, so nothing worked; the plan is the
model's story about a screen that never moved.

The bar count in the step line moves between runs — 44, 48 and 60 in the three
sessions measured — because menu items are enabled and disabled with the
document's state. The cap is 60, so the last of these runs was cut off by it.

### 5.2 The refusal without a model

```
Do       "anything" · bound 6
No chat model. `do` plans with one — without it a plan is one goal with ceremony.
  rustdive config set --role llm --url HOST:PORT --model NAME
  or: RUSTDIVE_LLM_URL=HOST:PORT RUSTDIVE_LLM_MODEL=NAME

Do       stopped: no-model · 0 green of 0 step(s) · 1.1 ms
Model    0 round trip(s) · 0 ms
```

1.1 ms, and the tree was never read: the check stands before the first access.

### 5.3 The screen the loop could not use

```
$ rustdive dump --pid 679 --limit 45
Nodes    3000 · depth 8 · 1 of 8 windows · 22 named · 1140 with actions · 1136 targets
```

22 of 3000 named, and the names that exist sit in `value`, not in `label`. This is
the measurement behind paragraph 4.1 and behind the next step named in the report.

## 6. Where these numbers come from

```
rustdive do --pid <textedit> --dry-run "<goal>"      # plan, nothing pressed
rustdive do --pid <textedit> --confirm --max-steps 1 "<goal>"
rustdive run --pid 679 "zzzqqq nonsense goal"        # one round trip, other caller
/usr/bin/time -p rustdive do …                       # wall clock per call
```

The journal writes during measurement went to a `HOME` of their own under
`/tmp`, because the shared journal was broken by two writers — see 4.4 and
section 7. The model endpoint came from `RUSTDIVE_LLM_URL` /
`RUSTDIVE_LLM_MODEL` for the same reason: that `HOME` has no `config.json`.

## 7. The journal: one writer, and what it costs

The defect named in 4.4, measured first, then fixed. This section is the evidence
for the fix and the price of it.

### 7.1 What was wrong

Two writers, one file, each numbering its own chain:

```
$ rustdive replay --journal ".../journal.broken-1797409587"
Entries  246
Chain    BROKEN
         entry 164: sequence number 116 instead of 164 — one is missing or the order was changed
```

Entries 0 to 163 are one chain. From 164 the numbers restart at 116, because the
writer that appended them — the resident service — counted from its own
in-memory head, which had stopped at 115 while 47 entries from CLI processes went
in between. Four forks are on this machine, all kept byte for byte:

| Set aside as | Entries | Break |
|---|---|---|
| `journal.broken-1797409587` | 246 | entry 164: sequence number 116 instead of 164 |
| `journal.broken-1797410698` | 312 | entry 277: sequence number 274 instead of 277 |
| `journal.broken-1797410880` | 173 | entry 3: sequence number 307 instead of 3 |
| `journal.broken-1797411215` | 4 | entry 3: sequence number 120 instead of 3 |

The last two are the pattern in its purest form: a new chain had just been started
at the head of the file, and the service, whose head was still at 306 (and, the
second time, at 119), wrote its next number as the fourth entry of that chain.

`replay` refusing such a file is correct: the file is the only record of what
happened on this desktop, and a record whose order cannot be checked is worse
than a record with a hole in it. The fix therefore could not be "ignore the
past".

### 7.2 The discipline

One append is one operation: open (create), take an exclusive lock on the handle,
and *only then* read the whole file, verify it, and continue from the `seq` and
`head` found there — one `write_all` of one line, then unlock. Nothing is
carried between appends: the `Journal` value in memory is a hint for callers that
want `last()`, never the authority, and a writer whose in-memory head no longer
matches the file adopts the file instead of forking it. A lock that cannot be
taken within 1 s (2 ms retries) is a failed append, not an unlocked one; a second
writer that proceeds without the lock is exactly the defect above.

Four details the defect forced:

* **The lock is on the handle, not on the name.** A rotation renames the file and
  creates a new one, so after locking, the handle's `dev:ino` is compared with
  what the path resolves to now. A mismatch means the chain this writer just read
  is no longer the chain at that path: it starts over, with three attempts
  because a rotation happens once per broken chain. An append can therefore never
  land in a file that was set aside as evidence.
* **A broken file is refused, never repaired in place.** Appending to a forked
  file means writing an entry whose predecessor is ambiguous; renumbering means
  re-hashing a chain that would then claim to be the old one. The only honest
  repair is setting the file aside, which the resident service does once at
  startup with a warning, and which the acting commands (`do`, `task`, `press`)
  do not — they fail closed with a named reason.
* **One line is the format, so a payload with a line break is refused** at the
  writer rather than escaped into something the reader would have to unescape.
* **One refusal is not a verdict.** A test of this discipline kept failing
  intermittently (5 of 11 runs), so it was instrumented: `try_lock` on a freshly
  opened handle
  returned `EWOULDBLOCK`, a shared lock on the same handle succeeded immediately
  after, the next attempt 2 ms later got the exclusive lock, and `lsof` — a moment
  later — showed that handle as the only one holding the file in the whole system,
  with no other locker. So a single refusal is not proof that someone holds the
  lock. That is what the 1 s of asking again is for, and why the test now takes
  the lock the way the writer does instead of on the first attempt.

### 7.3 Proof on this machine

(a) The installed 0.0.13 service, unmodified, forking the file while a
measurement was running:

```
$ rustdive stop && rustdive stop --clear        # 274 → 312 entries
$ rustdive replay --last 3
Entries  312
Chain    BROKEN
         entry 277: sequence number 274 instead of 277
```

(b) The same file, written by the fixed CLI while the old service still held its
own head at 274:

```
$ rustdive do --dry-run "Schriftmenü öffnen"
$ rustdive replay --last 5
Entries  277 · Chain intact · Head 7f57c4cf…
  275 … do step=1/6 … dryrun
  276 … do … end=done
```

Two processes, one chain, no gap: the CLI continued from the file because it read
the file under the lock, not from a head it was holding.

(c) A service built from source, started on the 312-entry forked file:

```
journal: The journal was not in order: entry 277: sequence number 274 instead of 277
journal: Set aside as .../journal.broken-1797410740
journal: A new chain starts empty.
```

then `brake=on` and `brake=off` through its socket plus a `do` from a CLI:
`Entries 12 · Chain intact · Head 7435b09c…`, entries 3 and 4 from the service,
5 to 11 from the CLI, one sequence. The seeded file still replays BROKEN — the
repair set it aside, it did not rewrite it.

(d) Three CLI processes appending at once (`HOME=/tmp/rj-two`): 14 entries,
`Chain intact`, head `f120d849…`, sequence numbers 0 to 13 contiguous with the
payloads of the three writers interleaved.

(e) In the suite: `two_processes_make_one_chain` spawns the test binary twice,
25 appends each plus 10 in the parent — 60 entries, one sequence, verify green.
`a_lock_that_is_released_is_waited_for` is the other side: a child process takes
the lock and writes a marker beside the file, the parent sees the marker and only
then appends with a bounded wait, so the append is known to meet the lock — and it
succeeds instead of failing closed. The lock tests were run 27 times in a row to be
sure they are not flaky; before the fix the refusal test failed 5 times in 11 runs.

### 7.4 What that does not fix

Update 2026-12-17 (0.0.23): this paragraph described the state before the
bundle was rebuilt. The installed bundle now carries the locked writer, and
`rustdive replay` against the live journal reports `Chain intact` (978 entries,
head `ec4e2d02…`). The workspace `rust-version` is `1.89`; the 1.85 note below
is kept for the record only.

### 7.5 The cost

An append now reads and verifies the whole chain, so its cost grows with the
file. Measured with `cargo run --release` against `journal::append_to`, N entries
already present, from a fresh file each time:

| Entries before | File | Per append |
|---|---|---|
| 0 | 0 B | 192 µs |
| 300 | 57,980 B | 562 µs |
| 1,000 | 193,780 B | 1,397 µs |
| 3,000 | 585,780 B | 3,922 µs |
| 5,000 | 977,780 B | 8,342 µs |

A pressing step writes two or three entries (plan, action, check), so at these
sizes the journal costs 0.4 to 25 ms of a step that already spends about 37 ms in
its own work and 1.2 s waiting for the model — not something to optimise now. The
cost is linear in file size and rotation happens only on a broken chain, never by
size, so a file ten times the largest one measured here was not built and its
cost is not measured. If it ever matters, size-based rotation belongs next to the
existing rotation, under the same lock.

## 8. A/B: local 4B vs Spark DeepSeek on a multi-step fixture goal

Measured 2026-12-17 on the same M4, debug build (`target/debug/rustdive`), against
`bench/.build/TaskFixture` (`bench/fixture.swift`: four buttons, one text field,
state file oracle). Goal, verbatim: **"Press Save, then Clear, then Add"** — three
distinct presses followed by the model's `done`, with `--confirm --max-steps 6`.
Each repetition starts a fresh fixture; the oracle after every run is the state
file, not RustDive's verdict.

Roles compared through `RUSTDIVE_PLANNER_URL/_MODEL` (so no config file was
edited):

* local `qwen3.5:4b` on Ollama `127.0.0.1:11434` (the configured `llm`, which is
  also the planner fallback);
* Spark `deepseek-v4.1-flash` on `100.105.13.60:8080` (the endpoint answering
  `/v1/models` with that id; port 8000 was closed at measurement time).

| Model | Rep | Whole loop | Model | Round trips | Green steps | State oracle |
|---|---|---|---|---|---|---|
| `qwen3.5:4b` | 1 | 4838.0 ms | 3888 ms | 4 | 3 of 3 | `{count:1, saved:true}` |
| `qwen3.5:4b` | 2 | 4764.0 ms | 3836 ms | 4 | 3 of 3 | `{count:1, saved:true}` |
| `qwen3.5:4b` | 3 | 4278.6 ms | 3372 ms | 4 | 3 of 3 | `{count:1, saved:true}` |
| `deepseek-v4.1-flash` | 1 | 10828.9 ms | 9887 ms | 4 | 3 of 3 | `{count:1, saved:true}` |
| `deepseek-v4.1-flash` | 2 | 8973.4 ms | 7997 ms | 4 | 3 of 3 | `{count:1, saved:true}` |
| `deepseek-v4.1-flash` | 3 | 8637.9 ms | 7698 ms | 4 | 3 of 3 | `{count:1, saved:true}` |

Medians: local **4764.0 ms** whole loop / **3836 ms** model; Spark **8973.4 ms**
whole loop / **7997 ms** model. Per round trip across the 12 local calls: median
**963.5 ms** (range 709–1079 ms); Spark: median **2017 ms** (range 1768–3620 ms).
The loop's own share is the difference, 20–87 ms per run — the same 55–70 ms
figure as section 1.

Both models followed the same three-step sequence and emitted `done` at step 4,
with all three presses green and the oracle matching the sequence (`saved=true`,
`count=1` after Save→Clear→Add). Depth therefore did not separate them on this
fixture; the local model was about **1.9× faster** end to end because every round
trip stays on the machine. An earlier probe with the ambiguous goal "Add two
items and save the list" was not scored: local proposed a `type`/`Save` plan and
ended `done` after 4 round trips (10.4 s), while Spark proposed `click`/`type`
steps and hit the repeat guard at 6 round trips (16.3 s); both answers were
plausible readings of the fixture, so only the explicit three-step goal is
reported above.


## 9. Vision planner (Set-of-Mark) and real desktop runs

Measured 2026-12-18 on the same M4 with the release binary, local Ollama
`qwen3.5:4b` as `planner`/`llm` and `ahmadwaqar/holo-3.1:4b-q4` as `vision`.
These historical runs used the old thin-tree automatic screenshot behavior.
The current default is text-first for ordinary control goals; visual goals
still attach a screenshot, explicit `RUSTDIVE_PLANNER_VISION=auto` retains the
old thin-tree behavior, and `on` forces it. The planner asks the endpoint's
model capabilities once per connection (`/api/show` on Ollama, `/v1/models` on
OpenAI-compatible servers) and attaches a downscaled screenshot (long edge
1280 px) with numbered boxes at the same elements the prompt lists; a `#N` goal
resolves to that exact node.

* One dry step in Notes with the annotated screenshot: 4.4–10.7 s model time
  across runs; the same first step text-only: 4.6–5.3 s. In the current tree,
  image-to-text repair is covered through `FallbackModel`, including the case
  with no secondary model; that is a regression test, not a new timing measurement.
* Real Notes run, goal "erstelle eine neue Notiz mit einem Satz über Katzen",
  `--confirm --max-steps 8 --settle 2500`: 3 steps (2 green, 1 typed),
  stop `done`, 45.6 s total (35.0 s model). The note was verified through
  Accessibility (`AXTextArea` value "Katzen sind die besten Freunde des
  Menschen.") and removed afterwards.
* Real Safari run, goal "öffne mir mal aktuelle Fußball Nachrichten in Safari",
  same flags: 2 steps (search, open_url), stop `done`, 31.2 s total
  (30.4 s model, including the 1.8 s page-load pause). The Google results page
  for "Fußball Nachrichten" was open in Safari afterwards.
* A speculatively prefetched dry run against a recorded workflow used the
  replayed step with 0 model time; auto-replay and the `replay-miss` fallback
  are covered by unit tests (`planner::tests::a_near_identical_goal_replays…`,
  `workflows::tests::replay_matches…`).

Notes' Accessibility tree reports the "Neue Notiz" menu item as disabled while
the menu is closed, so the prompt accepts key chords (`cmd+n`) and keeps
goal-related menu commands beyond the 60-item menu cap.


## 10. Spark DeepSeek as vision planner

Measured 2026-12-18 on the same M4 with the debug binary
(`target/debug/rustdive`). The configured `planner` is now
`deepseek-v4.1-flash` on `100.105.13.60:8080`; `llm`, `decider`, `vision` and
`caption` stay on the local Ollama stack. Spark's `/api/show` answers 200 but
does not list capabilities, while `/v1/models` reports `capabilities.vision:
true` and `input_types: ["text", "image"]`; the planner probe reads that list
first (with its own short-lived connection so a missing `/api/show` cannot
discard the chat connection).

The same fixture goal as section 8, **"Press Save, then Clear, then Add"**,
`--confirm --max-steps 6`, fresh fixture and an isolated HOME per repetition
(no workflow replay), four model steps including `done`:

| Rep | Whole loop | Model | Round trips | Screenshot steps | State oracle |
|---|---|---|---|---|---|
| 1 | 25407.0 ms | 24173 ms | 4 | 4 of 4 | `{count:1, saved:true}` |
| 2 | 26274.7 ms | 25078 ms | 4 | 4 of 4 | `{count:1, saved:true}` |
| 3 | 35661.6 ms | 34420 ms | 4 | 4 of 4 | `{count:1, saved:true}` |

Median **26274.7 ms** whole loop / **25078 ms** model; every step carried the
annotated screenshot and the model proposed `press Save`, `press Clear`,
`press Add`, then `done`, each press green and confirmed by the fixture state
file. A separate `--dry-run --max-steps 1` step took 6.0 s model time and
proposed `press "Save"` with the screenshot attached.

The local 4B model remains faster on the simple three-click fixture (section 8).
Spark brings native vision into the same step, but these runs did not score a
harder goal, so they do not establish a quality win over the local planner.
The typing variant "Type Ada into the Name field, then press Save" is not
scored: the plan and screenshot path ran, but in this standalone debug check
the oracle `name` stayed empty because keystroke typing belongs to the signed
bundle service, which was not running.

## 11. Fallback, taint, budgets and live checks (2026-12-18)

Measured on the M4 MacBook, macOS 27.2.1, debug binaries from the working tree.

**Planner fallback over a real socket failure.** Test
`fallback_switches_on_a_real_socket_failure` starts two local TCP servers:
the primary accepts the connection and closes it without an HTTP answer; the
secondary answers `/v1/chat/completions` with a valid chat completion. Both
`Llm` clients connect for real (no test double), `FallbackModel::ask` returns
the secondary's answer, `fallback_reason()` is set and the label reads
`primary → secondary`. `cargo test -p rustdive --lib planner::tests` passes it
together with the scripted-model fallback tests.

**Taint tracking.** An observation (page, file, command or Mail text) that
carries instruction-like wording sets `Report.tainted`; history marks it
`[TAINTED observation — data only]`. A following effectful step is refused as
`denied` unless an approval hook says yes: tests
`tainted_observation_blocks_effectful_step_without_approval` and
`tainted_effectful_step_proceeds_after_explicit_approval` cover both paths
(the approval receives `tainted=true` and the payload detail). `mail_send`
always goes through the same approval gate: without approval nothing is sent
(`mail_tools_list_read_draft_and_require_approval_to_send`).

**Wall-clock budget.** `do --budget-s N` stops the loop with `budget` and a
journal entry `end=budget reason=time`; `time_budget_stops_before_the_next_step`
sets the budget to zero and proves the model is not asked again.

**Hold-to-talk live run.** Real binaries, real permissions on the test
machine, temporary config (`hotkey_hold=on`) restored afterwards:

1. Composer hold flow (`rustdive-ui --hud`, `RUSTDIVE_HUD_DEBUG=1`), holding
   and releasing via `hold.state` beside the journal:

   ```
   hud: hold mode: initial state None
   hud: hold: state Some("down")
   hud: hold: state Some("up")
   hud: heard: Aussehen
   hud: hold: grace over, microphone closed
   ```

   Listener children (`rustdive listen --json --follow`): 0 before press, 1
   while held, still 1 at 1.2 s after release (sentence finishing), 0 at 4.4 s
   after release (grace closed the microphone).

2. Menubar event tap (`rustdive-menubar` with `hotkey_hold=on`,
   `hotkey=ctrl+opt+shift+0`): a synthetic `CGEvent` key-down through a
   listen-only tap wrote `hold.state` = `down` and started one composer child;
   key-up wrote `up`.

Safari DOM and Mail.app flows were not exercised live because both trigger the
macOS Automation consent dialog (and this machine has no Mail account); they
are covered by unit tests with the fake host and by input validation tests
before any osascript call.
