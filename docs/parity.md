# What a computer-use product has to do, and where this one stands

A list of the capabilities that set the bar for this class of tool, one line each,
with what RustDive does, what it costs, and where the number came from. Written
after a measurement round, so a claim without a number is either a link to a
measurement document or marked as not measured.

The bar is a product that streams video, acts when a model decides, and runs in
someone else's account. This tool is the opposite bet: read the tree the operating
system already keeps, decide with arithmetic, act in a millisecond, prove the
action landed, and keep every bit of it on the machine. Where the other shape is
genuinely better, this file says so.

## The axes

| Axis | The bar | RustDive | Evidence |
|---|---|---|---|
| One action, end to end | 176 ms average announced, 272 ms default | WebKit window **135–154 ms** p50; Finder **483–529 ms** on a green fixture. Targets were <200 ms WebKit, <800 ms Finder; both hold on those paths, the Finder *fallback* path (a press the app swallows) is measured and named in the latency doc | `docs/measurements/latency.md` |
| The action itself | not separated from the thinking | **0.4–0.6 ms** (`AXPress`, or a posted click). Perception is the whole cost, doing is nearly free | `latency.md` §2 |
| Clicks per minute | up to 324/min | **185.9/min** measured on a 639-node Finder window, **406.6/min** on a 1377-node WebKit window, each click followed by a verdict. `rustdive rate` reprints it on demand, `--cold` is the control | `latency.md` |
| Tree reuse | n/a (pixels every frame) | one generation per read, reused by the press that follows; a press that reuses it skips its own walk (**472–506 → 161–169 ms** press round trip) | `latency.md` |
| Continuous perception | video stream, 30 fps | the tree as a stream, **2.5–11.4 Hz** held, one JSON line per change and nothing per unchanged frame; a pixel path that reads the screen on demand | `crates/rustdive-cli/src/live.rs`, README |
| Planner | chains autonomously | `rustdive do`: one step at a time from the local chat model, ranked and gated like any other goal, 6 steps default, 12 hard cap, every refusal a named end | `docs/measurements/planner.md` |
| Cost of one plan step | not public | **55–70 ms** of own work per step; the model round trip dominates at **902 ms** median to a 35B on a DGX Spark over a tailnet. With a model on the same machine it drops to that machine's decode speed | `planner.md` |
| Continuous audio, barge-in | streaming audio, interruptible | `listen --follow` keeps one stream open across sentences; `--interrupt` ends the step in flight with a sentence; `stop --once` does it without a phase-locked latch. Abort measured at **p50 291 ms, max 496 ms** | `docs/measurements/barge-in.md` |
| The human wins | interruption gesture | any keystroke or mouse movement within **1500 ms** stands the chain back; the probe costs **0.08 µs**; the latch is `⌥⌘D` and survives a restart | `barge-in.md` |
| Pixel path | everything is pixels | `see` and `run --pixels`: system OCR first (**55–101 ms per megapixel**, no model, exact rectangles), the vision role only for what has no text | `docs/measurements/pixels.md` |
| Proving a pixel click | not applicable | a second OCR pass on the **same window** — a green may not come from another window's words, and the tree may not decide it. Green only if a line appeared or left, otherwise *unverified*. A whole-window second look costs **~180–312 ms**, plus **0.32 ms** to prove the app is in front and the window is the same one | `pixels.md` §6 |
| Text-heavy work | read, target by name, verify | `rustdive text` (**156 ms** for a 721-item page), `type --field NAME --verify` (name the field, focus it, type **0.8–1.5 ms**, read the value back) | `docs/measurements/text.md` |
| Naming an element | model decides | arithmetic over label, value, identifier and subrole: Finder **5 → 608** nameable elements, Safari 269 → 399. A tie refuses instead of guessing | `text.md` |
| Annotations | draws on the screen | `rustdive mark`: a highlighted rectangle with its label, held for a few seconds, fading. It points, it does not press. Drawing itself is not attempted | `barge-in.md`, `packaging/menubar` |
| Safety | real-time probes, auto-pause | four risk classes, fail-closed on unknown on every path including `press --confirm`, a shared best score that refuses instead of picking, a latch that outranks every message, a one-shot interrupt, a journal chain that `replay` verifies, and a session token on every request (**1.7–3.4 ns** per compare) | `crates/rustdive-core/src/gate.rs`, `kill.rs`, `journal.rs` |
| What is on screen | live video | the change stream, the target ring, the mark, the journal as it is written, in the window and the HUD | README |
| Model-agnostic | cloud only | any endpoint that speaks plain HTTP: `embed`, `llm`, `vision` (caption or embed), env or config file, local by default | README |
| Spoken replies | not offered (silent text bubbles) | `rustdive say TEXT` — the system voice, no model and no network; presses nothing | `crates/rustdive-cli/src/say.rs` |
| Voice from another device | account and cloud | `rustdive relay --bind ADDR:PORT --pid P`: `POST /goal` with the session token; the goal takes the same brake, gate and journal; 202 queues it | `crates/rustdive-cli/src/relay.rs` |
| On-device model | cloud only | a question with no chat role configured goes to Apple's on-device model (`/usr/bin/fm`, macOS 26+); 1.6 s end to end on the test M4; it also answers label expansion when no chat role is set | `crates/rustdive-cli/src/llm.rs` |
| MacBook without a server | cloud account required | nothing needs a server: tree + local `embeddinggemma`; Apple's model answers and expands wording; a 1.4 GB local chat model (`qwen3:1.7b`) and a local vision model (`qwen3-vl:2b-instruct`) plug into the `llm` and `vision` roles on `127.0.0.1:11434` | README, `llm.rs` |
| Windows / Linux | neither | **not implemented.** `rustdive-linux` compiles and returns `Unsupported`. macOS 13+ only | `crates/rustdive-linux` |
| Unnotarized | not applicable | a Developer ID signature without the notarisation seal, documented with the exact `spctl` output | README |

## The two advantages that are not speed

**Retention.** There is no account and no server, so nothing can be retained
anywhere but here. What exists is one file:
`~/Library/Application Support/rustdive/journal.jsonl` — sequence number, kind,
payload, two hashes per entry, append-only, one writer at a time under a lock,
costing **192 µs** per append into an empty file and **8.3 ms** at 5000 entries.
It is not a log to be rotated away; it is the proof of what happened on this
desktop, and `rustdive replay` checks the chain. A file whose chain has forked is
refused, and the service sets it aside as evidence instead of rewriting it.

**Cost and availability.** No subscription, no quota, no key, no weekly limit. The
program is free, the models are yours, and the loop keeps working when the network
does not: `cargo` once, then nothing but the local socket. The one setting that
sends anything anywhere is a model role pointed at another host on purpose, and
`rustdive status` names the endpoint once it is used.

## What this tool does not do, stated plainly

- **No video understanding.** A screen recording is not watched. A pixel press is
  a still image, read for words.
- **No model in the decision.** The ranker is arithmetic and the gate is a table.
  A model may supply words; it never decides that something is safe.
- **No cross-app chain.** An app switch is a second invocation.
- **No Linux or Windows backend**, beyond a scaffold that compiles.
- **No notarisation**, so the first launch is a dialog and a trip to Settings.
- **No numbers for**: a game or canvas press end to end, a press on an app with no
  accessibility tree at all, the caption mode with a model actually installed, and
  anything on the DGX Spark other than the one 35B chat model. Each measurement
  document ends with the same list for its own area, and none of these is rounded
  into a claim.
