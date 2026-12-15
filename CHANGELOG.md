# Changelog

Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning follows [Semantic Versioning](https://semver.org/).

Before 1.0, every minor version may break things. What breaks is written down.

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
