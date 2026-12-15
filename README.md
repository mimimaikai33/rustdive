# RustDive

[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![macOS 13+](https://img.shields.io/badge/macOS-13%2B%20%C2%B7%20Apple%20Silicon-black.svg)](#install)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org)

**RustDive presses the button you name. Locally, in about a millisecond, with no
planner and no screen stream.**

It reads the accessibility tree that macOS already keeps, decides which element
you meant, acts with `AXPress` or keystrokes, and then checks whether the action
actually landed. It sends no screenshots anywhere and asks no service for
permission.

Computer-use, built the opposite way from the screen-streaming agents: not
"look at the pixels and click coordinates", but "read the tree the system
already has and press an element". A window is about 25 nodes and 3.9 ms; a
screen frame is about 1200 tokens and a video pipeline.

## Install

**A. One command, no dialog.** The script fetches, verifies, and installs. Three
lines, because reading comes before running:

```
curl -fsSLO https://github.com/mimimaikai33/rustdive/releases/latest/download/install.sh
less install.sh
sh install.sh
```

Why there is no Gatekeeper dialog on this path: macOS only checks files that
carry the quarantine attribute, and a browser sets that, not `curl`. The script
therefore verifies what can be verified — `sha256` against the `SHA256SUMS` from
the same release, `codesign --verify --deep --strict`, and the signing team. If
it finds a quarantine attribute on the downloaded zip, it stops and explains
rather than removing it.

Be clear about what each check buys: the checksum catches a broken transfer and
the wrong file, but it comes from the same host as the binary. Authenticity
rests on the signature alone.

**B. From source.** No Gatekeeper either, because a locally built program
carries no quarantine attribute. Needs Rust and the Xcode Command Line Tools.

```
git clone https://github.com/mimimaikai33/rustdive
cd rustdive
./scripts/package.sh
open -a ~/Applications/RustDive.app
```

`package.sh` builds and signs. With a Developer ID in your keychain it uses
that; without one it creates a local `rustdive-dev` certificate on the spot. It
never falls back to ad-hoc signing, because the ad-hoc `cdhash` changes on every
build and your permission grants would be gone each time.

**C. Browser download.** The path that corporate browsers, mail attachments and
forwarded links take anyway, so it belongs here rather than in a bug report.
Since macOS 15 there is no control-click → Open any more. The way is:

1. Double-click the app, dismiss the dialog.
2. **System Settings → Privacy & Security**, scroll down.
3. It says the app was blocked — **Open Anyway**, password, confirm.
4. Double-click again.

**What the signature is and is not.** Signed with `Developer ID Application`,
hardened runtime, with a secure timestamp when Apple's timestamp service
answered while building. Not notarized, because that needs a paid Apple
Developer membership. `spctl -a -vv` therefore says exactly this:

```
rejected
source=Unnotarized Developer ID
```

That is not a defect in the signature, it is the missing seal on it. The
signature carries something worth more: Accessibility and Screen Recording
permissions attach to it, so the grants survive updates. Nothing attaches to a
label.

**Check it yourself** — the commands anyone can rerun:

```
codesign --verify --deep --strict ~/Applications/RustDive.app
codesign -dvvv ~/Applications/RustDive.app | grep -E 'TeamIdentifier|Timestamp'
curl -fsSLO https://github.com/mimimaikai33/rustdive/releases/latest/download/SHA256SUMS
shasum -a 256 -c SHA256SUMS
```

**What happens on 1 February 2027.** The certificate expires that day. The
signature carries a timestamp and the permission rule macOS records for RustDive
contains no date, so grants should hold. That is reasoning, not measurement — it
can only be measured on the day. If you build after that, you sign with
`rustdive-dev`, which is a **different identity**: Accessibility and Screen
Recording have to be granted again once.

## First run

```
~/Applications/RustDive.app/Contents/MacOS/rustdive-cli doctor
```

The CLI inside the bundle is called `rustdive-cli`, not `rustdive`. It does not
have to go on your `PATH`, and the installer does not put it there on purpose: a
`rustdive-cli` started from a terminal inherits the terminal's grants, and the
grant belongs to the bundle. Start the app once, grant the two permissions, and
use the full path above. A symlink works, but it invites exactly that mistake.

Three permissions, each for its own reason, each granted once:

| Permission | What for | Without it |
|---|---|---|
| Accessibility | read the tree, press, type | nothing works |
| Screen Recording | **unused today** — `trust` only reports the status | no effect; needed only once a pixel path exists |
| Microphone and Speech Recognition | dictation | no voice input |

That second row is deliberate. RustDive reads no pixels, so it does not use the
permission. It is listed because you will see the prompt and deserve to know why
it is there.

`rustdive trust` tells you what is missing. `rustdive trust --ask` raises the
system dialogs. It reports Accessibility and Screen Recording; the microphone
and speech permissions are not in that answer yet, so grant them in System
Settings → Privacy & Security → Microphone and Speech Recognition, and check
them by running `rustdive listen`. The grants belong to the **bundle**, not to
your terminal: a `rustdive-cli` started from a shell inherits the shell's grants,
which is why typing and speech go through the service.

**What a first task looks like.** `P` is a process id — get it from `pgrep`:

```
pgrep -x Finder
~/Applications/RustDive.app/Contents/MacOS/rustdive-cli run --pid P "New Window"
```

Write the goal in the language the app itself speaks. The ranker searches the
labels the app shows, not a dictionary, so on a German system the line above is
`run --pid P "Neues Fenster"` — the same command for the same menu item.

Without `--confirm` nothing is pressed. That is intentional: a command that
clicks by accident is worse than one that asks too often.

## Commands

```
rustdive doctor [--fix]       environment, permissions, model, signature
rustdive trust [--ask]        what the service may do, and what is missing
rustdive dump [--pid P]       accessibility tree as JSONL
rustdive watch [--pid P]      continuous run over one connection, with percentiles
rustdive plan --pid P TARGET  rank candidates; --semantic uses path 2
rustdive ask --pid P TARGET   like plan, but through the service
rustdive press --pid P ID     preview an action; --confirm executes it
rustdive run --pid P TARGET   see, rank, check, act, verify
rustdive task --pid P T1 T2   several acts, each with its own postcondition
rustdive type --pid P --text TEXT   type, only into that app and only if it is in front
rustdive type --pid P --key NAME    one key: return, tab, escape, backspace, arrows
rustdive speech --file FILE   speech to text, locally, through the service
rustdive listen [--file F]    speech while it happens: partial results as they arrive,
                              the microphone without --file; with --pid P --confirm the
                              final transcript runs as a goal. Needs the service.
rustdive stop [--clear]       the brake: no keystroke and no press until you clear it,
                              and it survives a restart of the service
rustdive bench --pid P TARGET measure: stages, percentiles, control run with --no-act
rustdive latency --pid P ID   how late the system reports a change
rustdive models               which models are present, and how fast
rustdive ui                   the window: state, brake, models, journal
rustdive serve | status       the service
rustdive replay               verify the journal: chain, head, entries
```

Not built yet: a policy compiler, and the target highlight before a press.

## Use another model

Two roles, and they are not interchangeable. Both can point anywhere that speaks
plain HTTP — local, in the tailnet, or a machine on your desk.

| Role | What it does | Default |
|---|---|---|
| `embed` | ranks the tree for path 2 | local Ollama, `embeddinggemma:300m` |
| `llm` | names other phrasings when a goal matches nothing literally | none |

```
rustdive config                                        # what is set, and where it comes from
rustdive config set --role llm --url 100.64.0.2:8000 --model Qwen4-35B-A3B
rustdive config set --role embed --url 127.0.0.1:11434 --model embeddinggemma:300m
rustdive config set --role llm --key sk-…              # bearer token, file is 0600
rustdive config unset --role llm                       # back to the default
```

Order: environment (`RUSTDIVE_EMBED_URL`, `_MODEL`, `_KEY` and the same with
`LLM`), then `~/Library/Application Support/rustdive/config.json`, then the
local default. `rustdive models` prints the endpoint, which source won, and
whether the chat role answers.

Measured on a MacBook against a DGX Spark over a tailnet (Qwen4-35B-A3B on
llama.cpp): the goal "mach das fenster zu" matched nothing literally, and path 2
offered **the wrong node** ("Macintosh HD") with a margin of 0.011 — too close,
so it refused. With the chat role configured the same goal resolved to the menu
item **"Fenster schließen"** in 383 ms, and the gate still reported that the item
is disabled in that app.

What the model does not do: decide. It supplies words; the same ranking and the
same gate run over them. A goal that already matches literally costs no round
trip, and with no `llm` configured nothing is slower than before.

Limits: plain HTTP/1.1 only — no TLS, so a local or tailnet address (put a proxy
in front if you need HTTPS). The chat role needs two fields the server may
ignore: `chat_template_kwargs.enable_thinking=false` is sent, which took a 35B
answer from 5.2 s to 1.2 s where it is honoured.

## The menu bar and the HUD

```
rustdive bar
```

A status item, a popover and a floating panel that hangs over the active app
**without taking its focus** (`.nonactivatingPanel` — a HUD that took focus would
steal the focus the next keystroke is meant for). Two global hotkeys, registered
through Carbon so they need no Accessibility grant:

| Key | What it does |
|---|---|
| `⌥⌘D` | stops every keystroke and press, or releases the brake |
| `⌥⌘R` | shows and hides the HUD |

Measured: `⌥⌘D` → `{"stopped": 1, "ok": 1, "durable": 1}`, and the marker file is
on disk, so a restarted service stays stopped. The panel shows service state,
round trip, both permissions, both model roles and the brake as its one big
control.

Why Swift here and not a Rust UI framework: the interaction is three seconds long.
GPUI (Zed, Apache-2.0 since December 2026) and Floem (Lapce, MIT) are both open to
us, but either would bring a window system and a dependency tree into a bundle
that is 2 MB because it has no foreign crate. SwiftUI is already in this bundle
for the speech helper, and this app decides nothing about safety: it asks the
service over the same socket the CLI uses.

## The window

```
rustdive ui
```

A real window: status pills (service, round trip, accessibility, brake), the
ranking and chat models with the source they came from, and the journal as it is
written. It reads; it does not press. The goal input is disabled on purpose — a
button that clicks without showing the consequence is the wrong order.

It is also the only part of the bundle that takes a Dock slot, under the name
RustDive and with the app's own icon; the menu bar item stays an accessory. The
icon is drawn from `scripts/make-icon.swift` on every build — ten
representations, 16 to 1024 px — so it cannot drift from the design and no
graphics file in the repository has to be trusted.

How it is built, and why: the page is HTML/CSS/JS in a **WKWebView**, driven by a
second Rust program inside the bundle (`rustdive-ui`, under 1 MB). That is the
same engine Tauri uses on macOS — without Tauri's dependency tree, its CLI and
its Node tooling, because this project has no foreign crate at all. Everything
Tauri hands you (window, bridge, bundler) is here a few hundred lines of
`crates/rustdive-ui/src/objc.rs`, written against the Objective-C runtime the
same way the accessibility code already talks to AppKit.

Two facts the window made visible, and neither was in a document: the journal has
**no timestamp** (only `seq`, `kind`, `payload`, two hashes), so the list shows
sequence numbers instead of an invented time; and a WebKit framework that nothing
references is dropped by the linker, so `WKWebView` simply does not exist until
one symbol from it is read.

## Measured

Numbers from one MacBook, not from a brochure. Where a number is missing, it was
not measured.

| | |
|---|---|
| Heuristic router (path 1) | 17–73 µs |
| Embeddings (path 2), warm | 16–21 ms |
| Read a Finder window, 24 nodes, cold | 39.9 ms |
| Read a window, 25 nodes, warm | 3.9 ms |
| Action (`AXPress`) | 0.2 ms |
| Round trip over the socket | 3.7–7.9 ms |
| Type 14 characters | 33 ms |
| Speech, 4.05 s audio | 330 ms (12× realtime) |
| Service memory | 3.6 MB (`vmmap`, physical footprint) |
| `rustdive-app` | 723,904 bytes |
| `rustdive` | 972,672 bytes |

The 8.9 MB that `ps` reports as RSS is not the requirement: it includes shared
dyld and `__TEXT` pages that exist once physically. The honest number is the
footprint.

A generative model as router was measured and rejected: too slow for the gain.
The decision is heuristic, semantic only when in doubt — and when in doubt it
does not act.

## Where the "nothing leaves this machine" claim holds

Path 2 talks to an Embedding endpoint, which is local by default:
`127.0.0.1:11434`. There is one setting that changes that, and it exists so you
can point the path at your own machine across a tailnet:

```
RUSTDIVE_EMBED_URL=host:port
```

If you set it, element labels — the visible text of your windows — go to that
host. That is the only way out, it is opt-in, and `rustdive status` names the
endpoint once path 2 has loaded a model. Nothing else opens a connection: there
is no telemetry, no update check, and no account.

## Limits

- **No image path.** Where there is no tree — games, canvases, Electron surfaces
  without accessibility, remote desktops — RustDive sees nothing. It reads no
  pixels and cannot fall back to them.
- **No planner.** RustDive does not decompose a task. The steps come from you or
  from your caller.
- **One app per chain.** An app switch is a second invocation.
- **Status-bar item not shipped.** The crate exists with seven states; 0.0.3 does
  not ship it. Reading an app's menu bar — the thing the first example presses —
  has worked since 0.0.2.
- **No Linux, no Windows.** `rustdive-linux` is a scaffold that builds.
- **Not notarized.** See above.
- **No sandbox.** Not an omission: `AXUIElement*` and `CGEventPost` are not
  available inside App Sandbox. A program that drives the machine cannot be
  boxed in — it has to be signed and owned by the person using it.
- **No silent success.** When an action was not accepted, RustDive says so. A
  green result requires a defensible signal: a changed intent, a vanished target
  node, or a moved focus. A tree that merely moved is not enough — trees move
  when nothing happened.

## Related

OpenAI's Skydive is what prompted this. [Freefall](https://github.com/walidboulanouar/freefall)
is an open reimplementation with the same idea: stream the screen to a model and
click where it points. RustDive takes the other branch of that fork — it never
looks at a pixel. That is why the sentence above about nothing leaving the
machine is a property of the design rather than a setting.

## Development

```
bash scripts/check.sh
```

That runs `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`
and `cargo test --workspace` — the same three checks the GitHub workflow runs.
The workflow itself is currently disabled: this account does not receive
runners, and a red X on every commit would say the code is broken when it is
not. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0. The full text is in [LICENSE](LICENSE).

The source code is under that license. The Apple frameworks RustDive calls —
Speech, AVFoundation, ApplicationServices — are not. What that means for
redistribution is in [NOTICE](NOTICE).
