![RustDive — local computer use for macOS](docs/assets/readme-banner.png)

Local computer use for macOS, written in Rust. RustDive reads the accessibility tree the system already keeps, finds the control your goal names, acts on it, and checks that the action landed — no account, no key, and no network unless you point a model role at another host on purpose.

```bash
curl -fsSLO https://github.com/mimimaikai33/rustdive/releases/latest/download/install.sh
less install.sh && sh install.sh
```

Requires macOS 13+ and the Accessibility permission. Screen Recording and Microphone/Speech Recognition are optional and only needed for the pixel, stream and voice paths.

## Why

Perception is the cost; doing is nearly free. A 989-element window reads in ~76 ms and a press lands in under a millisecond. When the tree cannot help — a canvas, a game, a web view without accessibility — `--pixels` reads the window with system OCR and, if configured, a grounding model. Actions stay bounded and fail closed: the model proposes, the gate decides, and nothing is pressed without `--confirm`.

## Quick start

```bash
~/Applications/RustDive.app/Contents/MacOS/rustdive-cli doctor
~/Applications/RustDive.app/Contents/MacOS/rustdive-cli trust --ask
~/Applications/RustDive.app/Contents/MacOS/rustdive-cli run --pid "$(pgrep -x Notes)" "New Note"
```

Opening `RustDive.app` starts the background service, the menu bar item and the floating composer. `run` previews without `--confirm`. The planner route is `do --pid P "goal" --confirm` (add `--budget-s N` for a wall-clock limit); `rustdive ui` opens the workspace; `rustdive bar` runs the menu bar and HUD. `⌥⌘D` stops everything, `⌥⌘R` shows or hides the composer, and `⌃Space` toggles it too (change with `config set --hotkey`, or use `--hotkey-hold on` for hold-to-talk). `rustdive mail list|read|draft|send` uses Mail.app's scripting interface. The planner reads logged-in Safari tabs through native Accessibility and acts with real mouse/keyboard input; Safari JavaScript from Apple Events is neither required nor used.

Build from source:

```bash
git clone https://github.com/mimimaikai33/rustdive
cd rustdive
./scripts/package.sh
open -a ~/Applications/RustDive.app
```

`package.sh` signs with a Developer ID certificate when present, otherwise a local `rustdive-dev` certificate. Releases are signed but not notarized, so a browser download needs **System Settings → Privacy & Security → Open Anyway** once.

## Models (optional)

Six roles, each pointed at any plain HTTP/1.1 endpoint (local, tailnet, or another machine):

| Role | Purpose |
|---|---|
| `embed` | ranks UI candidates |
| `llm` | wording, answers, one-word checks, drafts |
| `planner` | plans `do` steps one at a time (falls back to `llm`) |
| `decider` | intent and output-safety checks (falls back to `llm`) |
| `vision` | optional grounding/vision fallback for pixels |
| `caption` | optional one-line scene descriptions for `stream` |

```bash
rustdive config set --role llm --url 127.0.0.1:11434 --model <model>
rustdive config set --role planner --url HOST:PORT --model <model>
rustdive config show
```

Nothing is configured by default and nothing leaves the machine. The accessibility path works with no chat model; macOS 26+ can use the system on-device model. Whatever you point at another host is what leaves — the role table above is the whole list. Environment overrides (`RUSTDIVE_<ROLE>_URL/_MODEL/_KEY`) win over `~/Library/Application Support/rustdive/config.json`; `rustdive config` shows what is active.

## Voice and composer

<p align="center"><img src="docs/assets/orb.gif" width="300" alt="RustDive composer orb listening"></p>

`rustdive hud` listens through on-device speech recognition in German and English, executes fast commands while you are still speaking, and plans multi-step goals with the same gate, brake and journal as the CLI. It stays silent by default; enable speech with `config set --speak asked|always`. Close the orb or press `⌥⌘D` to stop. Typing, focus return and all routing rules are documented in the manual.

## Privacy and safety

- **Local by default.** No telemetry, no update check, no account.
- **Model roles are the only doors.** Each role lists exactly what would leave if you configure a remote endpoint.
- **Fail closed.** Every press goes through a policy gate and a brake; irreversible targets need explicit confirmation; untrusted screen and page text is fenced as data.
- **Tainted context asks a person.** Text flagged as instruction-like in a page, file, mail or command output taints the run: the next effectful step needs explicit approval, not just `--confirm`. Sending mail always asks.
- **Verified done.** A goal ends `done` only when its acceptance criteria check out; unconfirmed effects stay `unverified`.
- **Durable jobs and traces.** Plans checkpoint to disk, resume by `--resume` or `--job`, and every action is journaled (`rustdive replay`).

## Limitations

- macOS 13+ on Apple silicon/Intel. `rustdive-linux` and `rustdive-windows` are scaffolds only.
- Not notarized (no paid Developer ID), not sandboxed.
- Pixels need a window; textless icons need a grounding model, and clicks without an observable change are reported as unverified.
- The task suite covers a local fixture, not a multi-app desktop benchmark.

## Documentation

- [Manual](docs/manual.md) — every command, routing phrase, setting and measurement
- [Measurements](docs/measurements/) — raw runs and fixtures
- [CHANGELOG](CHANGELOG.md) · [SECURITY](SECURITY.md) · [CONTRIBUTING](CONTRIBUTING.md)

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
