# Barge-in: interrupting a step, and marking a place without acting

Two new things, one of them a brake and one of them not:

* `rustdive stop --once` ends the step in flight and the chain around it. It is a
  one-shot: whoever looks first uses it up, it leaves no brake behind, and it is
  dead after five seconds.
* `rustdive mark --pid P --label "…"` publishes a highlight for a person to look
  at. It presses nothing, passes no gate and writes no journal entry.

Base M4, macOS 27.2.1, debug build of this tree (`./target/debug/rustdive`, the
way the measurements below were taken). Nothing else running on the desktop
except Finder with one window open (639 nodes at the time of measurement).

## 1. The two brakes, side by side

| | latch (`stop`) | one-shot (`stop --once`) |
|---|---|---|
| Where it lives | `…/rustdive/stopped`, in the service and on disk | `…/rustdive/interrupt`, on disk only |
| Used up by | a human (`stop --clear`) | the first look that sees it (the file is removed) |
| Survives a restart | yes, by design | no: it is a timestamp with a five-second life |
| Reason tag | `escape-twice`, `human-input`, `explicit` | `barge-in` |
| Reported by the chain | `Stop::Rot`, reason from the service | `Stop::BargeIn`, `abort=barge-in` |

`barge-in` is deliberately **not** a `StopReason`. A stop reason can be handed to
`KillSwitch::stop` and is then a latch; a one-shot that can be passed there is one
typo away from a brake nobody knows how to release. `StopReason::from_tag`
refuses the tag, and a test keeps it that way.

## 2. Where the chain looks

The marker is read at four places, all of them cheap:

1. before every step,
2. at the start of the step, after which the tree is walked (a walk can take half
   a second on a large window),
3. immediately before the press,
4. after every piece of the postcondition wait — the wait is taken in pieces of
   40 ms instead of one budget of 180 ms, so an interrupt does not have to wait
   for the whole budget. The pieces add up to the same budget, and the numbers a
   person reads (`accesses`, `ms reading`) are summed, so the display still
   describes the whole wait.

The person's own input is read at the same four places, in one call to the system
and with no event tap: `CGEventSourceSecondsSinceLastEventType` with
`kCGEventSourceStateHIDSystemState` and `kCGAnyInputEventType`.

## 3. Measured: abort latency

The chain prints the age of the marker at the moment it noticed it, so no second
clock is involved. Ten runs, twelve dry steps against Finder (pid 679) each, the
marker written at a random phase between 0.6 s and 3.2 s after the chain started:

```
run 1  age_ms=495.9  steps_seen=7  marker=gone
run 2  age_ms=138.6  steps_seen=2  marker=gone
run 3  age_ms=220.9  steps_seen=2  marker=gone
run 4  age_ms=298.6  steps_seen=2  marker=gone
run 5  age_ms=283.1  steps_seen=6  marker=gone
run 6  age_ms=381.2  steps_seen=4  marker=gone
run 7  age_ms=94.6   steps_seen=3  marker=gone
run 8  age_ms=4.4    steps_seen=5  marker=gone
run 9  age_ms=457.9  steps_seen=2  marker=gone
run 10 age_ms=388.6  steps_seen=2  marker=gone
n=10  p50=290.850 ms  min=4.400  max=495.900
```

Read with the step cost of the same chain: twelve steps took 4,605 ms, so **one
step is about 388 ms** and the numbers above are the rest of the step in flight —
nothing else. The interrupt is noticed at the next look, and a look happens once
per step in a dry run. `marker=gone` in every run is the one-shot working: the
file is removed by the look that reports it.

Inside a postcondition wait the same number is bounded by the 40 ms piece, but
that was **not measured end to end**: it needs a chain of real presses on this
machine's Finder, and pressing twelve menu commands to measure a timeout would
change the desktop more than the measurement is worth. It is asserted by a test
instead (`the_postcondition_wait_is_looked_at_in_pieces`), which proves the wait
is taken in pieces no longer than `SETTLE_CHUNK_MS` and that an interrupt written
during the second piece ends the step there.

One observation from a first attempt at the measurement, kept because it is a
result and not an accident: two chains stopped with

```
  The person used the machine 537 ms ago — nothing further.
Chain   2 of 12 planned, nothing pressed · stopped at step 3 (human-input) · 620.9 ms
```

Nobody was typing. Something on the machine produced an input event during those
runs — which is exactly what the rule is for, and its cost: the chain stops when
the person does anything at all with the machine while it runs. The default
window is 1.5 s; `--yield-ms=…` and `RUSTDIVE_YIELD_MS` shorten or lengthen it.

## 4. Measured: the price of a look

20,000 iterations each, scratch harness linking `rustdive-mac` and
`rustdive-core` (same code, not a copy):

| Call | build | p50 | p99 | max |
|---|---|---|---|---|
| `seconds_since_last_human_input()` | release | 0.08 µs | 0.12 µs | 12.08 µs |
| `seconds_since_last_human_input()` | debug | 0.12 µs | 0.17 µs | 0.46 µs |
| the same loop without the call (the timer's floor) | release | 0.04 µs | 0.04 µs | 0.12 µs |
| `CGEventSourceSecondsSinceLastEventType` alone, in C | `-O2` | 0.042 µs | 0.083 µs | 14.29 µs |
| `take_barge_in_at` (read + unlink) | release | 32.6 µs | 56.3 µs | 1,395.6 µs |
| `barge_in_pending_at` (no marker there) | release | 0.88 µs | 1.42 µs | 4.33 µs |

So a look with nothing pending costs about **1 µs**, and the human-input reading
is not even a microsecond over the cost of reading a clock. The 32.6 µs only
appears in the look that actually consumes an interrupt — once per run.

The reading was checked to be alive while being measured: two readings 200 ms
apart differ by that much (`Some(119.22738125)` then `Some(119.430458416)`), and
the sum of 20,000 readings was kept, so the call was not hoisted out of the loop
by the optimiser.

## 5. Why the human-input rule is one-sided

Measured with a C probe on this machine, because the answer decides the design.
A reading taken immediately after our *own* posted event still counted from the
previous event, and the timer only jumped later, to a value that was *younger*
than the time since our post:

```
  0.000  start                    1.8068
  0.539  posted our own event
  0.594  reading                  2.3849   (since our post: 0.073)
  0.649  reading                  2.4399   (0.128)
  0.704  reading                  2.4949   (0.183)
  0.755  reading                  0.5461   (0.234)   <- the timer jumps
```

A second probe showed the same with 80 s of idle before it: `80.2717` right after
our post, `0.5767` three tenths of a second later.

Hence `InputArbiter::human_age`: an event **younger** than our own last post can
only be somebody else's, and everything else counts as ours — including our own
event that the system has not recorded yet, and an event older than our post that
was already seen at the look before the press. The other direction would make the
chain see a human in every press it makes itself, which would make the rule
useless. What it costs is a human event that lands within 50 ms (`ECHO_WINDOW`) of
one of our own posts.

The events of *another process* of ours are not covered: the service's click
fallback posts real events, and a chain in a different process cannot know they
were ours. That error goes in the safe direction — the chain stops early — and it
is named here rather than papered over.

### The rule, end to end

A helper that posts one HID event (the pointer at its own position, tagged with
`EVENT_TAG`, from a process of its own) was fired 1.2 s into a twelve-step chain:

```
$ ( sleep 1.2; /tmp/bargein/post ) &
$ ./target/debug/rustdive task --pid 679 "Neues Fenster" ×12
  The person used the machine 619 ms ago — nothing further.
Chain   6 of 12 planned, nothing pressed · stopped at step 7 (human-input) · 1799.9 ms
```

The same event, the same chain, with `--yield-ms=1`:

```
Chain   12 of 12 planned, nothing pressed · 3057.0 ms
```

So the window is what decides, and the journal carries `abort=human-input
ago=619ms`. A keystroke by a person was not part of the test — the event was
posted, not typed — but it took the same route through the HID event state, and
the two runs in section 3 that stopped on their own went down the same path.

## 6. Measured: the overlay compiles

Built the way `scripts/package.sh` builds it (a scratch path instead of the
bundle, and the bundle itself was not touched):

```
$ swiftc -O -parse-as-library -o /tmp/bargein/rustdive-bar packaging/menubar/RustDiveBar.swift
$ echo $?
0
$ ls -l /tmp/bargein/rustdive-bar
-rwxr-xr-x@ 1 sanji  wheel  327728 Dec 16 09:18 /tmp/bargein/rustdive-bar
```

No warnings. What it *draws* was not looked at: running the bar registers three
global hotkeys and starts or attaches the service, and that belongs to whoever
packages the bundle.

The file it reads grew two fields and lost none:

```json
{"at":1797409229.959565,"h":32.0,"hold":2.5,"kind":"mark","label":"look here","role":"","w":187.0,"x":306.0,"y":214.0}
```

That is `rustdive mark --pid 679 --label "look here" --seconds 2.5` with `HOME`
pointed at a scratch directory, verbatim. An overlay from before `kind` and
`hold` reads `x`, `y`, `w`, `h`, `label` and `at` and draws a ring in the right
rectangle — the wrong style for a mark, the right place. `kind=mark` draws a soft
filled highlight in system yellow with the label under it and fades it out over
0.6 s after `hold`.

## 7. What a person has to press

| To | Type | Or |
|---|---|---|
| end the step in flight, keep going afterwards | `rustdive stop --once` | say anything into `rustdive listen --follow --interrupt` |
| stop everything until released | `rustdive stop` | `⌥⌘D`, then the panel |
| release everything | `rustdive stop --clear` | `⌥⌘D` again |
| highlight a place without touching it | `rustdive mark --pid P --label "…" --seconds 3` | — |

`rustdive listen --follow --interrupt` prints, with `--json`, one line per
utterance that says both what was heard and what it did:

```json
{"did":"stop --once","error":null,"event":"interrupt","ms":1646.4,"ok":true,"segment":1,"text":"Stop everything now"}
```

and without `--json` the transcript followed by
`  Interrupt: the step in flight ends at its next look — no brake was set`. The
stream stays open: a second "stop" lands as well. Without `--interrupt` the same
command prints `final` events as before and writes nothing.

## 8. Not measured, and why

* **Abort latency inside a postcondition wait.** Needs a chain of real presses;
  see section 3. Asserted by a test, not measured.
* **What the overlay draws.** The bar was compiled, not run (section 6). No
  screenshot, so no claim about how the highlight looks.
* **A real person's keystroke being caught, end to end.** The rule was exercised
  with a posted event from a separate process (section 5), and section 3 shows it
  catching events nobody declared — but a keystroke *typed by a person* during a
  known chain was not staged, so the typing path itself is covered by the unit
  tests and the shared HID reading, not by a measurement.
* **The chain's step cost on a small window.** The 388 ms per step above is this
  machine's Finder with a 639-node window and a 143-item menu bar. On a small
  window a step is a few milliseconds, and then the same measurement would be
  bounded by that instead; that was not measured.
