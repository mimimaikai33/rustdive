# Changelog

Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning follows [Semantic Versioning](https://semver.org/).

Before 1.0, every minor version may break things. What breaks is written down.

## [0.0.13] – 2026-12-15

A goal is named once, and the tree is read in the window the person is in.

### Changed

- **A goal no longer pays for the model twice.** A goal the tree cannot answer is
  expanded by the chat model, and that roundtrip measured 417–638 ms against a 35B
  model on a local server, while the ranking takes 350–700 µs and the tree read
  0–6 ms from the warm cache. The same goal was asked the same question on every
  attempt and got the same answer. The service keeps that answer, keyed by app and
  goal, and keeps only real answers: a failed call is a reason to ask again, not a
  result. Measured on a 989-node window: 485 ms cold, 11.6 ms on the repeat — with
  the report saying "remembered" instead of claiming a roundtrip that did not
  happen.

  The warm tree also stopped being dropped on every reuse. Only a menu lookup that
  grew the tree invalidates it; dropping it unconditionally made every second goal
  cold again (154 ms, 2 ms, 145 ms, 1 ms measured before the fix).

- **One round trip per node less.** `AXChildren` was fetched with its own call, so
  every element paid three Mach round trips to its app instead of two. It travels
  with the other ten attributes now: p50 107.8 ms → 75.7 ms on the same 989-node
  window, min 96.8 → 72.8.

  Measured on the way, and worth keeping: `kAXCopyMultipleAttributeOptionsIgnore
  Errors` is not the safe option. The same eleven attributes answered in full with
  option 0 and failed the whole call with -25205 under ignore-errors.

- **The walk reads the window that has the focus.** A person works in one window,
  and the tool read every window an app has: on a Finder with seven windows that
  was 3000 nodes — the cap — in 2981 ms, and an incomplete tree at the end of it
  anyway. The focused window of the same app is 188 nodes in 37.2 ms, and the goal
  that was asked for is found in it in 38.5 ms. `rustdive dump --all` keeps the
  whole-app view, and both `dump` and the `capture` operation now state "N of M
  windows" instead of M, because the count an app HAS says nothing about how many
  were read.

  The scope is decided in one place, because `resolve` names a node and `press`
  looks that node up again in a fresh walk: two scopes would mean an answer that
  cannot be found. `press`, `press_dry` and `element_for` read the same scope as
  `capture`, and a test pins the default so a later refactor cannot put the slow
  read back silently.

- **The menu bar starts the service it cannot work without.** At login the
  LaunchAgent started the bar and no service, so a person who logs in saw an icon
  reporting "no service" until they opened the app themselves. The bar now opens
  its own bundle and verifies that the socket answers, because a pid is not a
  service. `createsNewApplicationInstance` turned out to be required: without it
  LaunchServices handed back a pid and no process existed four seconds later.

- **`rustdive trust` reports the microphone and speech consent** as three states —
  granted, denied, not asked — and reports them before any early return. A report
  that stops at the two rights it needs was silent about the one a person is about
  to rely on when they speak.

### Added

- **An app icon, and a Dock tile for the window.** The icon is drawn from source
  on every build (`scripts/make-icon.swift`): a surface line and two chevrons
  descending below it, in a superellipse on the 824-of-1024 grid Big Sur uses.
  Ten representations, 16 to 1024 px. No graphics file, no font, no licence —
  and the same input produces the same `sha256`
  (`20a038b292610922…`, checked twice).

  The identity is now stated in one place: `CFBundleIconFile`/`CFBundleIconName`
  name the `.icns`, `CFBundleDisplayName` and `CFBundleName` say RustDive, and
  `LSApplicationCategoryType` files it under Productivity. The menu bar stays an
  accessory: `LSUIElement` is still set, and the window leaves that default
  behind at runtime (`setActivationPolicy:` with Regular), so the bundle has one
  icon and exactly one Dock slot.

  Measured, because "the Dock shows it" is otherwise belief: `NSWorkspace`
  resolves the built bundle to a 1024 px representation; the same bundle with
  the two icon keys removed resolves to the generic placeholder instead — the
  icon every RustDive build before this one showed. `plutil -lint` OK,
  `codesign --verify --deep --strict` OK, `iconutil -c iconset` unpacks all ten
  sizes back out.

- **`rustdive live --pid P [--seconds S] [--hz N]`** — the stream, not the step.
  One connection, the tree read continuously, one JSON line per *change* and
  nothing per unchanged frame; the statistics go to stderr so a pipe stays
  parseable. Measured on a 994-node WebKit window: 18 frames in 6.1 s, 3.0 Hz
  held, capture p50 107.1 ms / p90 112.9 ms, and it caught a tooltip appearing
  and disappearing (`added`/`removed` labels in the two change lines).

  Why this is the honest counterpart to a video stream: the reading is the
  bottleneck, not the acting. A press costs 0.1 ms, AX change notifications
  arrive late or not at all (p50 352 ms, 60 % without a report on this machine),
  so a stream that is paced by the tree read is the fastest true thing available.

## [0.0.12] – 2026-12-16

Speaking acts, and the tree is read as a stream.

### Changed

- **A sentence no longer waits for a click.** After the recognizer's final result
  the panel runs the goal itself, bound to the app that was in front when talking
  started. Nothing about safety moved: `run --confirm` still asks the gate, the
  brake still refuses everything, and an irreversible target is still refused. The
  click that disappeared was a click, not a check. Proven with a stub CLI: one
  ⌃⌥Space produced `listen --json`, then `run --pid <frontmost> "Open a new
  window" --confirm`, with the report in the panel — no interaction between.

## [0.0.11] – 2026-12-16

Talking to it, and a goal in the window.

### Added

- **Push to talk.** `⌃⌥Space` opens the microphone and the words appear while the
  recognizer produces them; `Run` sends them, bound to the app that was in front
  when talking started. ⌃Space was not used: it switches the input source, and a
  talk key that also changes the keyboard layout types the sentence into the
  wrong one. Measured with a stub and a real click: partials in the panel, final
  text, `run --pid <frontmost> <goal> --confirm` with the goal as one argument.
- **`rustdive listen --json`** prints one event per line, so a surface can draw
  what it hears instead of parsing prose. Together with `--pid` it is refused
  with 64: a stream that mixes events with a run report is a stream nobody can
  parse.
- **The window takes a goal.** Pick the app, type or speak, press Run. Same gate,
  same journal, same postcondition as the command line — the window makes no
  decision of its own. The `Run` button was a disabled placeholder before.
- **`{"op":"apps"}`** answers which apps have a real window, front to back.

### Fixed

- **The microphone has a deadline.** Measured before: a `⌃⌥Space` with nobody
  speaking left `rustdive-speech --stream` holding the microphone and the panel
  saying "Listening …" until the caller gave up — the helper only ends on silence
  after it heard something. The reader is a thread and the wait is a deadline
  now. Measured after: `listening` at 0.3 s, one error event at 3.0 s for
  `max_s: 3`, and the helper gone.
- **Stage Manager made every app look like the window manager.** Its "App Icon
  Window" (66×82) and "Gesture Blocking Overlay" (110×148) sit at layer 0, and
  the window list is sorted — so `frontmost_pid` answered `WindowManager` and the
  picker offered it as a target. The guard on `type` would have refused a
  correctly named app for the same reason. Windows below 200×150 points are no
  target now.
- **A goal on a web row could never be reached.** Three copies of one WebKit row
  in the semantic pool made the margin 0.002, and the gate refused an obvious
  goal; identical texts are one pool entry now. And `AXPress` on an `AXLink`
  reports success while nothing moves — the silent no-op the postcondition
  reports truthfully. A click at the element's centre is tried once, only while
  the target app is in front, and the same postcondition decides. Measured:
  `Neue Sitzung` in Vibe went red → "Intent changed · exact changed" in 455 ms.
- **`{"op":"apps"}` took the service down on its first call**: a borrowed bounds
  dictionary was wrapped in the owning `Cf` type and released, and bounds are
  doubles that were read as SInt32.

## [0.0.10] – 2026-12-15

Seeing where it will land, on every path that presses.

### Added

- **The ring marks the target before every press**, not only for a goal found by
  the ranker. `press <id>` and every step of a chain wrote no mark at all before,
  so the overlay stayed dark for exactly the commands a person types by hand. The
  overlay reads the file ten times a second now instead of three, because at
  0.3 s a fast action finished before its own ring appeared — measured: the mark
  is on screen 180 ms after the command, and the ring sits within 1.5 pt of the
  node's rectangle (1512×982 pt screen, factor 2).
- **A menu item is published with an empty rectangle, deliberately.** A menu
  command has no frame until its menu is open — found by measurement, not
  assumption. A ring drawn anywhere else would name the wrong thing, so the
  overlay stays dark and the label carries the intent.

### Fixed

- **A harmless button was rated irreversible** because of prose in its action
  list. `AXUIElementCopyActionNames` returns `NSMenuItem` descriptions for custom
  actions on Finder's "Tags hinzufügen" button, one reading "Aus Symbolleiste
  entfernen" — the word "entfernen" alone blocked a button that only opens a
  popover. Only names shaped like `AX…` count as actions now, at the boundary
  where they enter and again where the risk is decided. Measured: `irreversible →
  preview` became `compensable → allow+undo` on the same node.
- **The dump reads like a list of actions again**, without embedded newlines and
  `Target:0x0` fragments.

## [0.0.9] – 2026-12-15

What a script can tell apart, and what the journal now remembers.

### Added

- **Exit codes that mean something.** `75` when the brake is set (EX_TEMPFAIL —
  retrying later is the right answer), `69` when no service runs
  (EX_UNAVAILABLE), `64` when the call is wrong, `1` for tried and failed. A
  script that cannot tell them apart retries a stop and gives up on a crash.
- **`rustdive autostart [--off]`** — a LaunchAgent in `~/Library/LaunchAgents`,
  not a login item: a login item needs a bundle LaunchServices knows, and this
  bundle is signed but not notarized. The plist is a file the user can read,
  edit and delete.
- **The journal records what had no trace.** `type` and a single key write an
  `act` entry (`chars=`, `posted=` — never the text: a journal is a file on disk
  and passwords go through this path). The brake writes `decide brake=on
  reason=…` and `decide brake=off was=…`, so `rustdive replay` can show that a
  human stopped it, and when in the chain.

## [0.0.8] – 2026-12-15

The surface both competitors ship, and the key that stops it.

### Added

- **`rustdive bar`** — a status item, a popover, and a floating HUD over the
  active app. The HUD is a `.nonactivatingPanel`: it hangs above the app RustDive
  drives without taking the focus the next keystroke is meant for. It shows
  service state, round trip, both permissions, both model roles, and the brake as
  its one big control.
- **Two global hotkeys** through Carbon, so neither needs an Accessibility grant:
  `⌥⌘D` stops or releases, `⌥⌘R` shows the HUD. Measured: `⌥⌘D` answers
  `{"stopped": 1, "ok": 1, "durable": 1}` and leaves the marker on disk, so a
  restarted service stays stopped.
- The registration and the handler log their status to stderr. A hotkey that
  silently failed to register looks exactly like a hotkey nobody pressed.

### Note

- The app is Swift, and that is a decision: this interaction is three seconds
  long. GPUI (Zed, Apache-2.0 since December 2026) and Floem (Lapce, MIT) are open
  to us and stay open, but either brings a window system and a dependency tree
  into a bundle that is 2 MB because it has no foreign crate. SwiftUI is already
  here for the speech helper, and this program decides nothing about safety — it
  asks the service over the same socket the CLI uses.

## [0.0.7] – 2026-12-15

There is a window now.

### Added

- **`rustdive ui`** — a real window: service state, round trip, accessibility,
  brake, both model roles with the source they were resolved from, and the
  journal as it is written. It reads; it does not press. The goal field is
  disabled and says why.
- **`rustdive-ui`, a second program in the bundle** (under 1 MB): a WKWebView
  with a page from `Contents/Resources`, driven by Rust. The same engine Tauri
  uses on macOS, without Tauri's dependency tree, its CLI or its Node tooling —
  `crates/rustdive-ui/src/objc.rs` talks to AppKit and WebKit through the
  Objective-C runtime, as the accessibility code already does. Still no foreign
  crate.

### Fixed

- **Nothing referenced WebKit, so the linker dropped it.** `objc_getClass
  ("WKWebView")` returned null while every other check passed, and the window
  reported "AppKit or WebKit is not reachable". Reading one symbol from the
  framework is what keeps it in the binary.

### Note

- The journal carries no timestamp — `seq`, `kind`, `payload`, `prev`, `hash`.
  The window therefore shows sequence numbers, not times. Adding `at` to the
  journal is a change to the chain format and belongs in its own release.

## [0.0.6] – 2026-12-15

The ranking number carried the model's time.

### Fixed

- **`rank_us` in the service reply included the chat round trip.** `run` printed
  "ranking 374 ms" for a tree that takes under a millisecond to read, because the
  model call sat inside the measured section. The ranking is measured on its own
  now (`Resolution::expand_ms`), and the model keeps its own line.

## [0.0.5] – 2026-12-15

The model helped on one path only.

### Fixed

- **`run` skipped the model whenever the service was up.** The direct path
  resolved through `task::resolve_expanded`, the service's `resolve` op through
  `task::resolve` — so the same command behaved differently depending on whether
  RustDive.app happened to run. Both resolve through `task::resolve_deep` now.
- **The expansion was invisible on the service path.** The phrases were printed
  by the process that asked for them, and that was the service, whose output
  nobody reads. The reply carries `expanded` and `expand_label`, and the command
  prints them: `Expand 3 phrasing(s) from Qwen4-35B-A3B · 367 ms · …`.

## [0.0.4] – 2026-12-15

A model of your own, and a job for a big one.

### Added

- **`rustdive config`** — the model endpoints as a file instead of a shell
  variable: `config` shows what is set and where it comes from, `config set
  --role embed|llm --url HOST:PORT --model NAME [--key K]` writes it, `config
  unset --role` goes back to the default. The file is `0600` because it may hold
  a key, and a key is shown shortened, never printed.
- **A chat role with a job.** `llm` names other phrasings for a goal that matched
  nothing literally (`task::resolve_expanded`). The words go through the same
  ranking and the same gate — the model supplies labels, it does not decide.
  Measured against Qwen4-35B-A3B on a DGX Spark over a tailnet: "mach das fenster
  zu" found nothing and path 2 offered the wrong node at margin 0.011; with the
  chat role it resolved to the menu item "Fenster schließen" in **383 ms**.
- Bearer tokens (`--key`, `RUSTDIVE_LLM_KEY`, `RUSTDIVE_EMBED_KEY`), and
  `rustdive models` now prints the endpoint's source and asks the chat role one
  question: whether it answers at all.

### Fixed

- **Reasoning ate the answer.** With thinking on, a 35B model spent its token
  budget before the JSON array was closed — 5.2 s and an unusable reply. The
  request now asks for `enable_thinking=false` (honoured where the template knows
  it, ignored elsewhere) and allows 512 tokens: 1.2 s, closed array.
- **A correct answer in a different shape was rejected.** Models return
  `[{"de": "Schließen", "en": "Close"}]` as readily as `["Schließen"]`, and a
  truncated array as readily as a complete one. Both are read now; the ranking
  decides afterwards either way.

### Changed

- `embed` and `llm` resolve in one place (`config`): environment, then file, then
  the local default. `RUSTDIVE_EMBED_URL` keeps working; it is no longer the only
  way.

## [0.0.3] – 2026-12-15

Speech that arrives while the sentence is still being spoken, a brake that can
be reached, and a keystroke that needs a target.

### Added

- **`rustdive listen`** — partial results while the sentence is still being
  spoken, from a file (`--file`) or from the microphone (no `--file`), in the
  language `--locale` names and otherwise the system one. The service writes one
  JSON line per partial on the socket; the command prints them as they arrive.
  With `--pid P --confirm` the final transcript runs as a goal, so a spoken goal
  needs no second command. Needs the running service: it is the program with the
  microphone permission. The microphone mode ends 1.5 s after the last new
  partial, or after 120 s at the latest, and prints `Listening …` when it starts.
  Measured with Apple's on-device recognizer on a 2.9 s sentence: first partial
  "Öffne" after **1.06 s**, full sentence after 2.5 s, final immediately after
  the audio ends — the verb is available 1.4 s before the sentence is over,
  which is what "it acts while you talk" needs to be possible at all.
- **`rustdive stop [--clear]`** — the brake. `KillSwitch` was built and tested in
  `rustdive-core` and connected to nothing; it is connected now. It covers every
  path that can press or type: the `type` and `press` ops, the chain in `task`,
  and the direct paths of `press`, `run`, `bench` and `latency`. It latches, and
  it outlives a restart: the state is a marker file next to the journal
  (`~/Library/Application Support/rustdive/stopped`), so a service that died does
  not free the brake. `stop --clear` releases it, and works without a service.
- `type --pid P --text` and `type --pid P --key`: the target is required, and
  the service refuses unless that app is the one in front.

### Fixed

- **A keystroke without a target.** `type --text` wrote into whatever held the
  focus; on this machine that was a document the user had open. Nothing reached
  the disk, but it was the only place in the tool that changed foreign state
  without naming whose state it was.
- **A lost answer typed twice.** `type` fell back to its direct path whenever the
  service did not answer — and an unanswered request may already have typed, so
  the text went into a second, unknown window. A lost answer is now a refusal
  ("nothing typed twice"), and only a service that is not running is a fallback.
- **A failed action was invisible.** Finder answers `AXOpen` with `-25205` and
  opens the folder anyway (windows 0 to 1, measured). The report said "Nothing
  pressed" and the journal had no entry at all. An attempt that failed is now
  recorded as an attempt.
- **`bench` measured a different search** than the command it benchmarks
  ("no goal" 7 of 7 for a goal `run` executes), and `ask` saw no menu bar.
- **A release that says "released" while the file stays.** Clearing the brake
  ignored the result of removing the marker: a marker that could not be removed
  still reported "the next action may run". The file is authoritative now, and
  a failed removal is an error.
- **An old service typed where it wanted.** `PROTO` is 2: a service that predates
  the pid requirement ignores `--pid` and reports success. `stop` and `listen`
  now name that case instead of hanging or claiming a stop.

### Changed

- `run`, `ask` and `bench` resolve through **one** menu-bar reader
  (`task::candidates`). `plan` reads the bar itself by design, and the `press` op
  looks a node up by id.
- `listen` no longer holds the service lock while it streams: a recording used to
  block every other request, the brake included, for up to two minutes.
- 241 tests; `cargo fmt` and `cargo clippy -D warnings` clean.

### Breaking

- `type` without `--pid` is refused with exit 64. The old form typed into the
  frontmost window by design, and that is the defect this release removes.

## [0.0.2] – 2026-12-15

Menu commands work. That sounds like a feature and is a repair: on 0.0.1 no menu
item could be pressed at all, on any Mac.

### Fixed

- **The gate asked the wrong question.** It rated a node harmless only if *every*
  advertised action was harmless. macOS pads a menu item with `AXCancel` and
  `AXPick` — 175 of 177 items answer `["AXCancel", "AXPress", "AXPick"]` — so no
  menu item could ever pass, and all of them fell to `Unknown`. Since `--confirm`
  does not lift an `Ask`, "New Window" or "Save" was unreachable by
  construction. The rule now judges the action that will actually be performed.
- **`run` never read the menu bar.** `task` did, `run` did not, so the
  documented verb reported "Target not found" for an item standing in the menu.
  `run`, the service and `press` now read the bar after the tree has failed;
  `plan` shows the same candidate, and the ID it prints works in `press`.
- **`AXOpen` was rated but never performed.** Finder delivers every desktop
  entry as `AXImage` with `AXOpen`, so "open Screenshots" was called reversible
  and then pressed nothing. Gate and press path now share one ordered list
  (`TRIGGER_ACTIONS`), because two lists drift.
- **`AXMenuItem` left the navigation roles.** What a menu command does is
  defined by the app, not by the role; "Sichern" is not navigation.
- **A label without a letter is not a name.** `"⌘⌫"` is a shortcut, not an
  effect, and stays `Unknown`.
- **`doctor` printed `??`** for its warning state, which reads as "unknown", and
  warned below 15 GB free — a warn on a healthy machine. States are
  `ok`/`missing`/`warn`/`info` now, and the disk warning starts below 5 GB.
- **CI could never run.** The workflow asked for a macOS runner this account
  does not get: the job had an empty runner, zero steps and left every run
  parked in `queued`. The workflow now runs the checks that a Linux runner can
  run — formatting, the platform-free core, its tests, `--locked` — and the
  macOS checks stay `scripts/check.sh`.

### Added

- 230 tests (was 221): the padded action set, the danger word inside a menu
  title, the shortcut-only title, the menu item without any action.
- `actions/checkout@v7`, `permissions: contents: read`, `concurrency`, a job
  timeout.

### Changed

- Everything is English: bench scripts, measurement notes, the last German doc
  comments and identifiers. The danger-word lexicon and the Finder labels stay
  German on purpose — they are the needles that match a German interface.

## [0.0.1] – 2026-12-15

The first release that installs on a machine that is not the author's.

### Added

- **Acting without a screen stream.** RustDive reads the accessibility tree,
  picks the target by heuristic or embedding, and acts with `AXPress` or
  keystrokes. A window is about 25 nodes and 3.9 ms warm; a screen frame would
  be about 1200 tokens and a video pipeline.
- **Postconditions as a predicate.** After every act it looks again: was the
  intent met, did the target node vanish, did focus move? A hash comparison
  alone does not count — it reported green on noise.
- **A gate with four decisions.** `Allow`, `AllowWithUndo`, `Ask`, `Preview`.
  A danger word beats every other rule; when in doubt it asks, not acts.
- **Chains of up to twelve steps**, with a hard stop at the first failure.
- **Typing and speech through the service.** Neither works from a shell: TCC
  asks the terminal, and Swift terminates the process without a dialog.
- **Process identity for held handles.** An app handle is pinned to a pid *and*
  the process start time, because macOS reuses numbers. Stale handles are
  dropped, and the map is capped at 16.
- **A handshake (`hello`)** carrying the protocol revision and the op list, so
  a stale service reports itself instead of looking like a typo.
- **`scripts/install.sh`** — verifies checksum, signature and signing team
  before installing. No `sudo`, no `xattr -d`, and it stops when it finds a
  quarantine attribute rather than removing it.
- 221 tests; `cargo fmt` and `cargo clippy -D warnings` clean.

### In the library, not yet wired into the CLI

Two pieces were built against what comparable projects do, and they are tested
but not connected to a command yet. They are listed separately on purpose: a
changelog that claims them as features would be the same mistake as claiming a
menu bar that does not ship.

- **Kill switch and input arbitration** (`rustdive_core::kill`): two Escapes
  within one second stop everything; synthetic events carry a tag so human input
  can be told apart from agent input.
- **Six clocks** (`rustdive_core::clocks`): observation, transport, inference,
  dispatch, app response and feedback per action, in microseconds, with a budget
  per phase.

### Known limits

- **Not notarized.** There is no active Apple Developer membership. This
  affects exactly one moment: the first launch after a browser download. Anyone
  installing through `install.sh` does not hit it.
- **No image path.** Where there is no tree — games, canvases, remote desktops —
  RustDive can do nothing.
- **No planner.** The steps come from the caller.
- **One app per chain.** An app switch is a second invocation.
- **Menu bar not shipped.** The crate exists with seven states; 0.0.1 does not
  install it.
- **Linux is a scaffold.** `rustdive-linux` builds and is tested, but has no
  backend.

[0.0.1]: https://github.com/mimimaikai33/rustdive/releases/tag/v0.0.1
