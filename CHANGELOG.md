# Changelog

Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning follows [Semantic Versioning](https://semver.org/).

Before 1.0, every minor version may break things. What breaks is written down.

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
