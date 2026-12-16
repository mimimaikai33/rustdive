# A press: what it costs, how many fit in a minute, and what a command costs

Every number below was measured on this machine, with a debug build of this tree
(`cargo build -p rustdive`), through a service started from that binary on a private
socket (`TMPDIR`), so the service that was measured is the code in the tree and not
the installed one. Nothing was pressed through the installed bundle.

**Which build.** Two builds, and each section says which. Every number in §3, §4
and §5 came from a binary that announced **`rustdive 0.0.13`** — each service in
those runs printed it in `status`. The pre-click probe at the end of §6 is the one
part measured after the manifest moved, on a binary that announced **`rustdive
0.0.14`**. No number was carried from one build to the other: §3 to §5 stand as
measured on 0.0.13, the six probe runs and the refusal example stand as measured on
0.0.14.

**Which state.** Four changes landed one after another, and each section was measured
with the ones before it and without the ones after it. The two environment variables
are the evidence: with this tree a reader can switch the newer part off and re-run a
row.

| section | measured with | how to reproduce that state |
|---|---|---|
| §3, §4 — press, clicks per minute | snapshot cache + generation, postcondition probe, no ceiling, click on the rectangle `locate` fixed | `rate --cold` drops the generation |
| §5.1, §5.3 — end to end, the generation | the same, plus the client sending the generation | `RUSTDIVE_COLD=1` |
| §5.2 — end to end, the red path | plus the ceiling (700 ms), still clicking the rectangle `locate` fixed | `RUSTDIVE_CEILING=5000` switches the ceiling off |
| §6 — the revalidations | the located-rectangle click; the **pre-click** re-probe at the end of §6 came after every run in §3 to §5 | no control — it is always on, and `click_probe_ms` in the reply says what it cost (0.1 ms) |

The first half (§3 to §8) prices the press itself, one stage at a time. §5 then
prices the command a person actually runs, `rustdive run --pid P "GOAL" --confirm`,
end to end from process start to verdict. §5.4 is the answer to "is it fast now".

## 1. The question

Pressing is cheap. Reading is the whole cost. A goal run walks the tree two to
four times: once to resolve the goal, once inside `press`, and once or more in
the postcondition. Each walk of a real window costs 20 to 500 ms depending on the
app and the size of its tree.

So the question is not "how fast is a click" but "how many tree walks does one
press actually need". Three changes answer it:

1. a per-app snapshot with a generation number, so `press` can stand on the tree
   `resolve` just read instead of reading it again;
2. a revalidation of the one pressed element (six attributes, one round trip)
   immediately before the press, so a cached tree cannot cost correctness;
3. a probe in the postcondition (2 to 4 round trips) that replaces a walk between
   two verdicts, with a walk at the start and at the end of the budget;
4. a ceiling over the stages of one press, so a retry that cannot fit does not
   start a second long read — and the reply says which stage the ceiling cut.

## 2. The targets

Two, both on this machine, both with a target whose press I was willing to repeat.

| | Finder (`pid 679`) | WebKit (`pid 92459`) |
|---|---|---|
| window | a fixture folder, 50 files, list view, **633–639 nodes** | its own page window, **1355 nodes** |
| goal | `Änderungsdatum` (the sort column) | `Tabübersicht` (the view toggle) |
| gate | `compensable → allow+undo` | `compensable → allow+undo` |
| effect of a press | re-sorts the rows, ascending/descending | opens/closes the tab overview |
| tree read (measured) | **407 ms** (`dump`), 307–533 ms (`verify_read_ms` over the session) | **138–146 ms** (`dump`), 23–28 ms while the overview is open |
| press, warm | `act` **0.6 ms** | `act` **101 ms** |

Two observations that matter for every number below:

* **The same node count does not mean the same price.** Finder walks 639 nodes in
  407 ms, the WebKit window 1355 nodes in 146 ms. Finder costs about 0.64 ms per
  node, the WebKit window about 0.11 ms. It is the per-element round trips that
  cost, not the count.
* **The WebKit window only exists while it is active.** In the background the
  same app answered `AXWindows=0` and 34 nodes of chrome, in which the toolbar
  buttons (`Zurück`, `Weiter`, `Teilen`, `Seitenleiste einblenden`) all reported
  `enabled=false`, so the gate refuses every one of them. `AXEnhancedUserInterface`
  (the switch `rate --a11y` sets) was **refused** by that app —
  `enable_enhanced_ui` returned `false` — so the tree appears by activating the
  app, not by asking for it.

The WebKit press is dominated by the app, not by the tree: its `AXPress` blocks
for **101 ms** while the view animates, against 0.6 ms in Finder. A tree walk is
146 ms there, so the action is the larger half of a press in that app.

The WebKit window did not stay what it was: the tab in front showed a 1352-node
page at the start of the session and a 187-node start page by the time the
end-to-end numbers of §5 were taken. §3 and §4 are the 1352-node state, §5.3 is the
187-node state, and each says which. The Finder window stayed at 633 to 640 nodes
throughout.

## 3. Per stage, before and after

`rustdive rate --pid P GOAL --runs 4 --confirm` measures the same step four
times through the service and prints the stages. `--cold` is the control: it
sends the same press **without** the tree generation, so the service walks the
tree again inside `press` — exactly what it did before the snapshot cache. Both
runs are the same binary, the same minute, the same window.

### Finder, 639-node window, 4 runs each, 4 of 4 green

| stage (ms) | before (`--cold`) p50 | p95 | max | after p50 | p95 | max |
|---|---|---|---|---|---|---|
| resolve | 0.6 | 0.8 | 0.8 | 1.2 | 266.7 | 266.7 |
| **press** | **598.4** | 626.3 | 626.3 | **322.8** | 338.0 | 338.0 |
| of it `act` | 0.5 | 0.6 | 0.6 | 0.6 | 0.7 | 0.7 |
| of it `verify` | 307.5 | 341.2 | 341.2 | 307.3 | 308.0 | 308.0 |
| **cycle** (resolve + press) | **599.0** | 627.0 | 627.0 | **339.2** | 587.5 | 587.5 |

The difference between 598.4 and 322.8 ms is 275.6 ms — one tree walk that no
longer happens. What remains is one walk: the postcondition has to read the tree
to say whether anything moved, and there is no way around that one.

The `resolve` p95 of 266.7 ms in the "after" column is the same walk seen from
the other side: each press ends with a tree read, and that read is what the next
`resolve` reuses — for up to 500 ms. A cycle that takes longer than that pays for
its own walk in the resolve.

### WebKit, 1355-node window, 4 runs each, 4 of 4 green

| stage (ms) | before (`--cold`) p50 | p95 | after p50 | p95 |
|---|---|---|---|---|
| resolve | 1.1 | 1.4 | 1.3 | 1.8 |
| **press** | **157.3** | 244.7 | **147.6** | 248.4 |
| of it `act` | 100.9 | 101.2 | 101.1 | 101.4 |
| of it `verify` | 26.3 | 28.2 | 24.0 | 25.7 |
| **cycle** | **157.8** | 245.8 | **148.8** | 250.2 |

Here the walk that the generation saves is small, because this target *changes the
size of the tree*: after the first press the window shows the tab overview, and
that tree is 62 nodes (13–33 ms) instead of 1355. The clean pair is therefore
measured on the big state only, with the mode restored to the page before each
press:

| one press, 1377-node tree at press time | measured |
|---|---|
| press with the generation (`"reused": true`, `gen_age_ms` 1.8) | **144.7 ms** |
| press without it (`"reused": false`, walks inside `press`) | **255.6 ms** |
| the walk it skipped | **124.8 ms** |

## 4. Clicks per minute

`rate` prints three rates, and they answer three different questions. "Press only"
is the action itself — the ceiling. "Press + verified" is what a caller waits for
one press, because nothing is done until the verdict is in. "Goal → verified" is
the full step from a sentence.

| | Finder before | Finder after | WebKit before | WebKit after |
|---|---|---|---|---|
| press only | 114 440 / min | 103 874 / min | 594.7 / min | 593.5 / min |
| **press + verified** | **100.3 / min** | **185.9 / min** | **381.4 / min** | **406.6 / min** |
| goal → verified | 100.2 / min | 176.9 / min | 380.3 / min | 403.1 / min |

A press on the Finder window takes 323 ms of which 0.6 ms is the press: 186
verified clicks per minute is the ceiling there, and it is set by one tree read.
On the WebKit window the ceiling is 407 per minute and half of it is the app's own
101 ms per `AXPress`.

What the two targets say together: the press is not the cost, the tree read is,
and the read is not a function of node count. Whoever wants more presses per
minute has to make the read cheaper or read less often — nothing about the click
itself is worth optimizing.

## 5. End to end: from command start to verdict

The press stopped being the interesting number. A person types `rustdive run --pid P
"GOAL" --confirm` and waits for the verdict, so what counts is the whole process:
spawn, connect, resolve, press, verdict, exit. It was taken from outside the tool
with `time.monotonic()` around the child process, so none of the tool's own numbers
is inside it.

Before and after are the same binary, one environment variable apart:
`RUSTDIVE_COLD=1` drops the generation the resolve just handed out, which is
exactly what the client sent before this round. Unset, the press quotes it back and
the service stands on the resolve's tree.

Each group first proved its precondition: the goal resolves through path 1 with one
walk, checked with `plan` in a directory without a service so the daemon's cache
was not pre-warmed by the check itself. A run that did not press at all — an app
switch that took the window's tree away — was re-activated and retried, never
counted. Load during the runs: 2.6 to 3.7 on 10 cores. Debug build.

### 5.1 Finder, a goal whose press is green

`Symboldarstellung` and `Listendarstellung` alternate the fixture window of §2
(633 nodes in list view) between the list and the icon view. Two presses on each
leg, in each mode, four runs per mode — both legs green, both legs firing the click
fallback discussed below.

| leg | mode | end to end (ms) | resolve round trip | press round trip | of it `act` | of it `verify` read |
|---|---|---|---|---|---|---|
| list → icon | after | 504.8 · 644.9 | 328.9 · 334.4 | 161 · 169 | 107.7 · 108.2 | 33.2 · 43.1 |
| list → icon | before | 794.9 · 859.6 | 316.9 · 347.7 | 472 · 506 | 106.9 · 107.4 | 40.1 · 46.3 |
| icon → list | after | 511.4 · 547.0 | 37.0 · 45.8 | 459 · 503 | 104.7 · 105.1 | 337.8 · 371.1 |
| icon → list | before | 516.5 · 528.8 | 42.4 · 45.4 | 467 · 477 | 104.7 · 105.1 | 312.8 · 324.9 |

p50 over the four runs: **after 529.2 ms** (a second pass of four: 483.3), **before
661.9 ms** (a second pass: 660.0). The generation is worth 130 to 180 ms of the
command, and only on the leg where the list is on screen: there the press's own
walk is a 633-node read of about 310 ms, while on the icon leg the same walk is a
small tree and hides in the noise.

A third pass was taken later for the ceiling, with the generation on in both
columns and only the ceiling switched: **500.8 ms** with the ceiling off, **518.9 ms**
with it at 700 ms, four runs each, **8 of 8 green and no cut**. That day the app
moved on `AXPress` alone — `retry` was 0.0 in all eight, no click was posted — which
is why the pass says nothing about the fallback and everything about the ceiling:
where a press works by itself, the ceiling never gets a say.

### 5.2 Finder, a goal whose press is red: two verdicts became one

`Änderungsdatum`, the sort column of the same 633/634-node window. `AXPress` on it
reports success and re-sorts the rows, but the meaning set the verdict compares does
not change, so the verdict is red, the service clicks the element's centre, and a
second verdict judges the click. Last round that cost two full reads in one press —
881.2 ms of press round trip around an `act` of 0.6 — and 1263.7 ms end to end.

Two changes are measured here.

**The retry stands on the tree the first verdict read.** `check_probed_after`
returns the verdict together with the tree it last read, and the fallback hands that
tree in as its baseline, so nothing is re-read to establish one — and the click is
judged against the state the press left, not against the state before it. A click
that merely repeats an effect the press already had can no longer look green on a
tree it never moved. `a_second_check_stands_on_the_first_checks_last_tree` proves
the price: two actions, two reads, no baseline walk.

**The ceiling bounds the press, not the parts.** 700 ms over `act` + the verdict +
the click + the verdict that would judge the click (`PRESS_CEILING_MS`). It can
only cut the fallback, never the verdict — a verdict that does not come from a tree
is a guess — and it can only stop a read from *starting*, because a read is one
blocking accessibility walk. The estimate it reasons with is the cheapest read this
request has already paid on this window, not the largest: a tree can shrink under
the press (the tab overview, the icon view), and the largest would cut a fallback
that would have cost 40 ms. `RUSTDIVE_CEILING` overrides the value; a ceiling high
enough to always fit reproduces the old, unbounded retry with the same binary, and
that is the "before" column below.

The same command, measured twice within one session, interleaved run by run, with
the 0.8 s gap a person has between two commands so that the resolve walks in both
columns:

| window | read cost during the runs | before (ceiling off) | after (700 ms) | cut | what the ceiling removed |
|---|---|---|---|---|---|
| 633 nodes, quiet machine | ~200 ms | 530.4 | **519.4** | 0 / 6 | nothing — two cheap reads still fit |
| 633 nodes, loaded machine | 730–880 ms | 2372.7 | **1536.2** | 5 / 6 | one full tree read, 836 ms |

The stages of the loaded pair, which is where they separate:

| stage (ms, p50) | before | after |
|---|---|---|
| resolve round trip | 667.7 | 764.8 |
| `act` | 0.6 | 0.7 |
| verdict (first) | 778.9 | 726.1 |
| click | 32.8 | — (cut) |
| verdict (retry) | 784.2 | — (cut) |
| **spent** (`act` + verdicts + click) | **1641.9** | **726.8** |
| press round trip | 1654.0 | 736.9 |
| **end to end** | **2372.7** | **1536.2** |

What the reply says when the ceiling cuts, from a run at a read cost of 471 ms
(verbatim, `run --pid 679 "Änderungsdatum" --confirm`):

```
  Stages act 0.5 · verdict 477.1 · click 0.0 · retry 0.0 · spent 477.6 of 700 ms
  Ceiling the click fallback needs about one more tree read of 471 ms and only 222 ms of the 700 ms are left
Result red — unproven: the retry was cut by the ceiling, so the click was never tried. (487.1 ms press · 924.4 ms resolve to verdict)
```

The line has no `probe` field because the pre-click re-probe of §6 came after
these runs — it would sit between `verdict` and `click`, and it costs 0.1 ms.

`cut` and `cut_reason` are in the reply beside `verdict_ms`, `click_ms`,
`retry_verdict_ms`, `spent_ms` and `ceiling_ms`, and "red" is no longer one thing: a
red that an app produced after both attempts stays "silent no-op", and a red whose
retry never ran reads "unproven". The second is not a failure, it is an absence of
proof — and on this fixture that is now the common case, because the sort press is
red on `AXPress` and the click that follows it does not move the meaning set either.

That is the price of the ceiling, and it is on purpose: in the loaded before column
2 of 6 presses went green only after the click, and in the bounded column 5 of 6
were cut, so a press that a click could have won can come back as "unproven"
instead of green. The reply says which it was; nothing silently claims a no-op it
never proved. On the green fixture of 5.1 no press was cut in 8 of 8, because the
cheapest read of those requests was the small tree the press was leaving.

**Does it fit 800 ms?** It depends on one number, and that number is measured:
at 200 ms per read the red command is 519.4 ms and holds; at 471 ms per read it is
924.4 ms and does not, because the resolve's walk alone is 471 ms and one verdict
read is another. The boundary lies between those two read costs and I did not
measure where. The honest target is **one tree read per command**: a red command now
pays two walks (resolve + verdict), and the second of them is the verdict's, which
cannot go. The one that could go is the resolve's — the verdict's tree is a plain
capture and is not filed as a snapshot, so the next command cannot start from the
tree its predecessor ended on. Filing it, with a window that spans the gap between
two commands, is what "one walk per command" would take; it is not in this change.

**The direct path is still faster here** (919.1 ms in the previous measurement, one
verdict and never a click twice), and for the same reason: one read instead of two.
The service path is the fast one exactly when the fallback is what makes a press
work.

Round 1 (§3) measured this same goal 4 of 4 green through `rate`; here it is 1 of 6.
The press request is the same one in both commands, one field apart (`run` passes a
settle budget, `rate` leaves the service's default), so something about the state
the window was sorted in decides it, not the path. Which state that is, I did not
measure: the fixture window kept losing the focus to other Finder windows on this
machine, and `rate` could no longer find the goal when I tried.

### 5.3 WebKit: `Tabübersicht`

The window in §2 changed during this session: the tab in front now shows the start
page, **187 nodes**, not the 1352-node page §3 and §4 were measured on. A press
toggles that window into the tab overview (43 nodes) and back. Six presses each
mode, every one green:

| | after | before (`RUSTDIVE_COLD`) | direct, no service |
|---|---|---|---|
| end to end p50 | 154.4 | 151.6 | 203.5 |
| max | 354.7 | 182.7 | 233.2 |
| resolve round trip p50 | 0.6 | 0.5 | — |
| press round trip p50 | 135.3 | 145.0 | — |
| of it `act` p50 | 100.9 | 100.7 | 101.0 |
| of it `verify` read p50 | 22.3 | 19.3 | 19.3 |

The generation buys 10 ms and no more, because a 187-node walk is a 20 to 60 ms
read. What dominates here is the app: `AXPress` on that button costs **100.9 ms** of
a 154.4 ms command, so the tool is a rounding error next to the thing it drives. A
second pass of six measured 135.5 ms p50.

### 5.4 The targets, end to end

| target | fixture | p50 | max | met? |
|---|---|---|---|---|
| WebKit under 200 ms | 187 nodes, view toggle | **154.4** | 354.7 | **yes** at p50 — one run of six at 354.7 (a two-read verdict) |
| Finder under 800 ms, green path | 633 nodes, view toggle | **483.3 / 529.2**, and 518.9 with the ceiling on | 644.9 | **yes**, and no cut in 8 of 8 |
| Finder under 800 ms, red path, cheap reads | 633 nodes, sort column, ~200 ms per read | **519.4** | — | **yes** |
| Finder under 800 ms, red path, expensive reads | 633 nodes, sort column, 471 ms per read | **924.4** | — | **no** |

The green path is untouched by the ceiling and holds. The red path holds exactly
while a tree read on that window is cheap enough for two walks to fit: at 200 ms per
read it is 519.4 ms, at 471 ms per read it is 924.4 ms. The ceiling did its part —
it removed the third walk (2372.7 → 1536.2 at 730–880 ms per read) — and the walk
that is left over the target is the resolve's, not the press's.

**What dominates now** is the tree read: in the verdict always, in the resolve
whenever the last read is older than the service's 500 ms limit. The press is 0.4 to
0.6 ms, the generation has taken its walk away, and the ceiling has taken the second
verdict's walk away where it could not fit. What remains between a red command and
800 ms is one walk per command, and that walk is the resolve's: the verdict's read
is a plain capture, not a filed snapshot, so a command cannot start from the tree
its predecessor ended on. The WebKit window is the exception to the rule — there the
app's own `AXPress` is two thirds of the command.

## 6. The single-node revalidation

Before a press, the service reads back six attributes of the one element it is
about to press (`AXRole`, `AXTitle`, `AXDescription`, `AXEnabled`, `AXPosition`,
`AXSize`) in one `AXUIElementCopyMultipleAttributeValues` call, and compares them
with the node from the cached tree:

* same role, label and frame → the cached tree stands, the press goes ahead;
* same role and label, different frame → the same element moved; the press uses
  the live frame (the ring and the click fallback need it);
* another role or label, or no answer at all → the cache is wrong: one fresh
  walk, the same proof against it, and if it still disagrees, nothing is pressed.

This probe is not reported separately in the reply, but its cost is inside the
press round trip and is visible in the arithmetic above: press-after minus
(`verify` + `act`) is 15 ms in the Finder runs (322.8 − 307.3 − 0.6), and that
includes the revalidation, the gate, the socket and the journal writes. It never
fired as "different" in any measured run, and it is what makes the cache safe.

### The same probe again, immediately before a click

`locate` fixes the frame when the tree is read, and the click fallback goes out
**after a verdict has run** — 340 to 470 ms on the 634-node window, from §5.2. In
that time a list can scroll and a page can re-flow, and a click aimed at the old
rectangle lands on whatever moved into that place. So the fallback re-probes the
element one round trip before it clicks — `revalidate` and `drift_from`, the same
call `locate` uses — and aims by its answer:

* `Same` → the rectangle the tree knew; the click goes out;
* `Moved` → the rectangle the element reports *now*, never the aged one;
* `Changed`, no answer, no frame, or an empty rectangle → **no click**, with the
  reason in the reply (`no_click`) and the verdict reported as *unproven* rather
  than as a no-op.

The app-in-front check comes before the probe, because a click lands wherever the
coordinates are and a covered window would receive it.

**What it costs**, measured on the 634-node Finder window, six presses of the sort
column (each red on `AXPress`, each falling back to the click), debug build,
`rustdive 0.0.14`:

| stage (ms) | run 1 | run 2 | run 3 | run 4 | run 5 | run 6 |
|---|---|---|---|---|---|---|
| `act` | 0.6 | 0.5 | 0.6 | 0.6 | 0.6 | 0.6 |
| verdict | 332.7 | 326.2 | 341.5 | 332.1 | 341.3 | 404.9 |
| **`click_probe_ms`** | **0.1** | **0.1** | **0.1** | **0.1** | **0.1** | **0.1** |
| click | 35.3 | 35.2 | 34.9 | 33.0 | 35.2 | 35.1 |
| retry verdict | 327.2 | 420.3 | 339.9 | 343.4 | 316.8 | 332.8 |

One round trip, **0.1 ms**, against a verdict of 330 to 405 ms: three tenths of a
percent of the time the frame had been left to age, and it sat under the click it
protects. It reported `Same` in all six, so no click moved — the safe branch, not a
proven one. The refusal was exercised on a live app instead: with another app in
front, the same press printed

```
  Stages act 0.6 · verdict 315.0 · probe 0.0 · click 0.0 · retry 0.0 · spent 315.6 of 5000 ms
  No click  the target app is not in front — a click would land on whatever is
Result red — unproven: the click was never tried, so nothing here proves the app refused.
```

and no click went out. The `Changed` and no-answer branches are proven with a stub
(`the_click_aims_at_the_rectangle_the_probe_reported`), because making a real
element change identity between a verdict and a click is not something I can
arrange on this desktop on purpose; the `Moved` path is proven the same way and was
not seen live either.

## 7. The postcondition probe: measured, and it did not earn anything here

The verdict loop now probes (the target's own state, `AXFocusedUIElement`, the pid
in front: 2 to 4 round trips) instead of walking, and walks only when the probe
suggests movement, on the first attempt, when an expectation has to be judged, and
once at the end of the budget.

What the runs show: **every verdict in this document was green on its first tree
read** — `verify_walks` 1.0, `verify_probes` 0.0, on both targets. The probe never
had a walk to replace, because with a settle budget of 180 ms and tree reads of
24 to 460 ms there is no room for a second walk in the first place. The old loop
would have read the same one tree.

The one place a probe fired was a WebKit share button that ends red on `AXPress`
and only goes green after the click fallback: two checks, three tree reads and
**one probe of 8.4 ms** between them. That is the price, not a saving.

So the honest summary for this machine: the probe costs 8.4 ms when it fires and
0 ms when the first walk already decides, and it saves walks only where the budget
is much larger than the tree read — a long `--settle`, a small tree, or an app
that reacts slowly. That case is not in this table. What prevents it from being a
guess is tested instead of measured: with a stub sensor, a quiet target costs
exactly two tree reads (baseline and last word) while the old loop read one per
attempt, and a probe that keeps hinting reads one per attempt.

## 8. The menu bar

A menu press pays for reading the bar when the pressed id is not in the window
tree. Measured on Finder's bar: **28.5 ms** for 144 items, against a whole menu
press of about 330 ms. The service therefore keeps the bar for two seconds; a
press that finds it pays nothing. The stale bar cannot press anything wrong: the
element is revalidated like any other.

## 9. What was not measured, and why

* **A release build.** All numbers come from the debug build, which is what
  `cargo build -p rustdive` produces. How much a release build changes I did not
  measure.
* **A WebKit page content press.** The only WebKit press I could repeat safely is
  a toolbar toggle. Pressing a link or a page button in somebody's browser
  session is not a measurement I am willing to take. The page's tree is measured
  (1355 nodes, 138–146 ms); a press inside it is not.
* **The WebKit window with a large tree *and* a fast action.** Both conditions at
  once did not occur: at 1355 nodes the view toggle costs 101 ms of app time; in
  the small state the action is fast but the tree is 43 to 62 nodes.
* **A long settle budget.** `rate` presses with the service's default of 180 ms.
  The probe's saving would show at `--settle 1000` and above on a tree of 20 to
  50 ms; that is derived from the measured walk and the 8 ms pause, not measured.
* **Other apps.** These two are what this machine had with a target that can be
  pressed repeatedly without changing anything that matters.
* **A menu item pressed from a cached tree.** A menu item stands in no window, so
  it is never in the cached tree: that press walks the window tree as before and
  then reads the bar. The generation cannot help there, and none of the numbers
  above is a menu press.
* **The click fallback on a target I had not measured it on.** It ran on every
  press of §5 (4 of 4 and 6 of 6), but it was not re-measured on the WebKit share
  button of the earlier probe (`act` 270 ms, three tree reads, green only after the
  click) because that target opens a popover.
* **Where a read cost turns the red path over 800 ms.** Measured on two sides of it:
  519.4 ms at about 200 ms per read, 924.4 ms at 471 ms per read. Between the two I
  did not measure, and the number moves with the load of the machine, not with the
  code.
* **A Finder goal whose `AXPress` alone is green.** Both Finder fixtures fire the
  click fallback on every press, so no Finder end-to-end number here is act plus
  *one* verdict; the fastest pass of four (483.3 ms p50) still ran two.
* **The very first walk of a session.** Each group was preceded by a `plan` that
  resolved the goal, which builds the app connection and the element caches — the
  same warm-up `rate` does. What the first command after `rustdive serve` pays for
  that was not measured here, and round one measured it at about 700 ms.
* **A daemon number through the installed bundle.** `/Users/sanji/Applications/RustDive.app`
  is still 0.0.13 and was not rebuilt, so every service number above comes from a
  service started from this tree's debug binary on a private socket
  (`TMPDIR=/tmp/rustdive-measure`). The daemon path was exercised; the *installed*
  daemon path was not.
* **The generation under a cold resolve.** Every `resolve` in these tables either
  reused a tree (1–2 ms) or walked. What a *freshly walked* tree is worth to the
  press that follows is visible in the Finder pair (275.6 ms) and in the WebKit
  pair (110.9 ms); a run in which the resolve walks and the press reuses it was
  measured once at 450.1 ms press with `reused: true`, which is the same number as
  the warm table.

## 10. How to reproduce

```
cargo build -p rustdive
mkdir -p /tmp/rustdive-measure
TMPDIR=/tmp/rustdive-measure ./target/debug/rustdive serve &

# Finder: a window on a folder of 50 files, in list view
TMPDIR=/tmp/rustdive-measure ./target/debug/rustdive rate --pid 679 "Änderungsdatum" \
    --runs 4 --confirm
TMPDIR=/tmp/rustdive-measure ./target/debug/rustdive rate --pid 679 "Änderungsdatum" \
    --runs 4 --confirm --cold
TMPDIR=/tmp/rustdive-measure ./target/debug/rustdive rate --pid 679 "Änderungsdatum" \
    --runs 4 --no-act

# WebKit: the app has to be active for its window to exist at all
TMPDIR=/tmp/rustdive-measure ./target/debug/rustdive rate --pid 92459 "Tabübersicht" \
    --runs 4 --confirm

# The end-to-end number of §5: the whole command, timed from outside, run twice —
# once with the generation, once as the old client sent it.
CP='import subprocess,sys,time; t=time.monotonic(); subprocess.run(sys.argv[1:]); print(round((time.monotonic()-t)*1000,1), "ms")'
TMPDIR=/tmp/rustdive-measure python3 -c "$CP" ./target/debug/rustdive run --pid 679 "Symboldarstellung" --confirm
RUSTDIVE_COLD=1 TMPDIR=/tmp/rustdive-measure python3 -c "$CP" ./target/debug/rustdive run --pid 679 "Symboldarstellung" --confirm
```

`RUSTDIVE_COLD=1` is the control for §5: the client sends the press without the
generation the resolve handed out, which is what it sent before this round.
`RUSTDIVE_CEILING=5000` is the control for the ceiling: the same binary with a bound
so high that the retry always fits, which is the retry as it was before there was
one. Every other number is unchanged by both.

`rate` refuses without `--confirm`, honours the brake before every press, asks the
gate before the first one, and prints `n`, p50, p95 and max per stage plus the
three rates. `--cold` is the control; `--no-act` is the second control and gives
the price of naming a target alone (0.4–0.5 ms, because the tree is already
there).
