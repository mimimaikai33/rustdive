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
| Continuous perception | video stream, 30 fps | the tree as a stream, **2.5–11.4 Hz** held, one JSON line per change and nothing per unchanged frame; the pixel stream reads the front window, or the **whole main display** with `stream --desktop` (OCR + 16×16 grid, pure visual changes included, **3.9 Hz** whole-desktop measured); on a visual-only change a single keyframe is handed to the configured `caption` role (one in flight, at most one per 8 s, no per-run cap, on its own thread, emitted as a `scene` line) so a canvas/game change gets a sentence instead of only "changed pixels"; `caption` is off by default and separate from grounding; frames themselves stay local unless a role is set | `crates/rustdive-cli/src/live.rs`, `stream.rs`, `pixels.md` §8 |
| Planner | chains autonomously across apps | `rustdive do`: one step at a time from the local chat model, ranked and gated like any other goal, **6 steps default, 12 hard cap**; `launch` and `switch_app` steps let a chain cross apps; a spoken command is the decision for its target (no allow question, the risk stays journaled); every refusal a named end; a chain a person interrupts resumes with "weiter"/"continue" (`do --done STEP` keeps the steps that already landed as history and continues the counter) | `docs/measurements/planner.md`, `planner.rs`, `intent.rs` |
| Cost of one plan step | not public | **55–70 ms** of own work per step; the model round trip dominates at **902 ms** median to a 35B on a DGX Spark over a tailnet. With a model on the same machine it drops to that machine's decode speed (local `qwen3.5:4b` on the MacBook: **0.74–1.28 s** per planned step, 0.14–0.20 s per classification; a separate `planner` role can point at a stronger endpoint and falls back to `llm`). A/B on a three-step fixture goal: local 4B **4764 ms** median, Spark `deepseek-v4.1-flash` **8973 ms**, both 3 of 3 green | `planner.md` §8 |
| Several windows | one target per app or a window picker | "wechsle zum Fenster X"/"switch to the window X" raises that window of the app in front (`AXRaise`), refused when zero or more than one title matches, and confirmed as the focused window before the next step presses; chains like "wechsle zum Fenster Notizen und drück cmd+s" run both steps; a title tie refuses rather than guessing, and tabs or spaces inside one window are not covered (known limit); the tree scope of ordinary steps stays the focused window (a deliberate cost choice) | `crates/rustdive-mac/src/ax.rs` (`match_window_title`, `raise_window`), `intent.rs` |
| Continuous audio, barge-in | streaming audio, interruptible | `listen --follow` keeps one stream open across sentences; `--interrupt` ends the step in flight with a sentence; `stop --once` does it without a phase-locked latch; a new spoken sentence during work steers the run; talking over an enabled voice stops it at once. Abort measured at **p50 291 ms, max 496 ms**. The orb is a mute toggle (click while listening stops the recognizer and shows "Muted", click again opens it); closing the composer stops the listener, and the service ends the speech helper **and its per-language recognizer children** (own process group, group SIGTERM/SIGKILL) within ~100 ms of the socket closing, so the microphone is released | `docs/measurements/barge-in.md`, `serve.rs` |
| Bilingual speech | one language per turn | German and English are recognised in separate lanes by the same microphone; a command in either language routes without switching the input source; natural DE/EN imperatives (typo- and mishearing-tolerant) reach the planner | `crates/rustdive-speaking`, `intent.rs` |
| The human wins | interruption gesture | any keystroke or mouse movement within **1500 ms** stands the chain back; the probe costs **0.08 µs**; the latch is `⌥⌘D` and survives a restart; **Esc twice within 0.6 s** stops everything through a listen-only tap; the work card is click-through; the microphone stays open while work runs; an interrupted plan is kept and resumes on "weiter"/"continue" or by itself when the person pauses | `barge-in.md`, `hotkeys.rs`, `hud.rs` |
| Pixel path | everything is pixels | `see` and `run --pixels`: system OCR first (**55–101 ms per megapixel**, no model, exact rectangles), the vision role only for what has no text (caption/embed) or for a goal OCR names but no line matches (`ground`, the default kind: one box, 0.74–0.76 s warm); captioning is opt-in and never the default; pixel clicks are tried before an AX action when the tree has no candidate; a CAPTCHA goal tolerates mishearings and prefers the checkbox sentence. Measured on a textless canvas: **1483 ms** end to end, 3 of 3 oracle hits, verdict `unverified` (no text to compare); same on a window exposing no AX elements (**1500 ms**, 3 of 3) | `docs/measurements/pixels.md` §8, `run.rs` |
| Proving a pixel click | not applicable | a second OCR pass on the **same window** — a green may not come from another window's words, and the tree may not decide it. Green only if a line appeared or left, otherwise *unverified*. A whole-window second look costs **~180–312 ms**, plus **0.32 ms** to prove the app is in front and the window is the same one | `pixels.md` §6 |
| Text-heavy work | read, target by name, verify | `rustdive text` (**156 ms** for a 721-item page), `type --field NAME --verify` (name the field, focus it, type **0.8–1.5 ms**, read the value back) | `docs/measurements/text.md` |
| Naming an element | model decides | arithmetic over label, value, identifier and subrole: Finder **5 → 608** nameable elements, Safari 269 → 399. A tie refuses instead of guessing. An unclassified full sentence gets one local-model question (instruction / question / plain talk) — the model supplies words, never a node or a risk | `text.md`, `intent.rs`, `llm.rs` |
| Task suite | OSWorld-style benchmark | `bench/tasks.py` drives the real `run`/`task`/`type` commands against a local AppKit fixture (`bench/fixture.swift`, four buttons, one text field) and judges by the fixture's state file, not by RustDive's verdict; **21 of 21** tasks green over 3 repetitions (7 tasks: single press, two-step chain, named-field typing, typing + press, accumulate + reset, a missing goal left the app unchanged, a failed step stopped the chain) | `docs/measurements/tasks.md` |
| Annotations | draws on the screen | `rustdive mark --goal NAME [--shape rect\|circle\|arrow\|line] [--color blue\|#rrggbb]` and spoken "zeig mir wo …"/"umkreise …"/"show me where …" (optionally with "mit Pfeil"/"mit Linie"/"in blau"; "umkreise" defaults to a circle) highlight an element without pressing it; the overlay polls `target.json` at 10 Hz and draws the blue ring around the next press and a filled, labelled mark that holds and fades over 0.6 s. Card colours change by voice ("Hintergrund blau") | `serve.rs`, `crates/rustdive-menubar/src/overlay.rs`, README |
| Safety | real-time probes, auto-pause | four risk classes table plus a compiled **policy file** (`allow`/`ask`/`deny`) that can only tighten the gate and refuse outright on every path; a spoken or typed confirmed command is the person's decision for unknown/irreversible controls (the risk stays in the journal), without `--confirm` every command only previews; a shared best score that refuses instead of picking, a latch that outranks every message, a one-shot interrupt, a journal chain that `replay` verifies, and a session token on every request (**1.7–3.4 ns** per compare). Screen text is fenced as untrusted data and instruction-like text flagged; output is checked before it is shown (secret shapes redacted, risky words verified by a one-word local-model verdict) | `crates/rustdive-core/src/gate.rs`, `policy.rs`, `kill.rs`, `journal.rs`, `crates/rustdive-cli/src/safety.rs` |
| What is on screen | live video | the pixel change stream in the workspace (OCR + grid + optional `scene` rows), the target ring, the mark, the journal as it is written, in the window and the HUD; the whole desktop is readable with `stream --desktop` and as question context, and the composer adds up to three recent `scene` sentences (90 s window) fenced with OCR text | README, `pixels.md` §8 |
| Model-agnostic | cloud only | any endpoint that speaks plain HTTP: `embed`, `llm`, `vision` (ground default, embed or caption), `caption` (stream keyframes, off by default), env or config file, local by default; local `qwen3.5:4b`, `holo-3.1:4b` grounding, Apple's on-device `fm`; separate `planner` role for `do` | README |
| Spoken replies | not offered (silent text bubbles) | silent by default (`VoiceMode::Never`), opt-in `RUSTDIVE_SPEAK=asked\|always` with echo guard and barge-in; `rustdive say TEXT` speaks with the local natural voice (Kokoro/Supertonic, system fallback) and presses nothing | `crates/rustdive-cli/src/voice.rs`, `say.rs` |
| Voice from another device | account and cloud | `rustdive relay --bind ADDR:PORT --pid P`: `POST /goal` with the session token; the goal takes the same brake, gate and journal; 202 queues it | `crates/rustdive-cli/src/relay.rs` |
| On-device model | cloud only | a question with no chat role configured goes to Apple's on-device model (`/usr/bin/fm`, macOS 26+); 1.6 s end to end on the test M4; it also answers label expansion when no chat role is set | `crates/rustdive-cli/src/llm.rs` |
| Mailbox on screen | edits mail in its app | "prüfe meine E-Mails"/"check my mail" reads the visible mailbox and recommends which message to answer first and what to reply; "antworte auf die erste E-Mail" drafts the reply on the local model and puts it on the clipboard (a plain-text clipboard is saved and restored after the send; a clipboard with image/file data is left untouched and the draft is typed instead); "sende die Antwort"/"send the reply" puts that own draft into a focused reply field (AX-checked, never another clipboard's text) and presses Send through the ranked gate; "antworte … und sende sie ab" runs draft, paste, send as one chain; the Send risk is journaled. Also `rustdive mail list|read|draft|send` uses Mail.app's scripting interface (Apple Events via `osascript`, argv-passed text) and the planner exposes `mail_list`, `mail_read`, `mail_draft`, `mail_send`. Known limit: no attachments, no multi-message thread; one draft and send at a time; sending always asks | `intent.rs`, `llm.rs`, `mail.rs`, README |
| Settings | custom instructions, mouse speed, model speed, keep-focus, reset memory | `config.json` `instructions` (standing custom instructions appended to answer/plan/draft/triage prompts), `pace` (cursor/click/key speed), `mode` (model wait and step budget), `speak`, `proactive`, `keep_focus` (`auto`: return the keyboard to the composer after a typed turn while you stay in the app it acted on; `always`: return it after any finished turn; `never`: leave it where the work ended), `hotkey` (global activation shortcut, default `ctrl+space`, canonicalised `ctrl/opt/shift/cmd+key`); CLI `config set --instructions\|--pace\|--mode\|--speak\|--proactive\|--keep-focus\|--hotkey`; the menu bar registers the configured shortcut at start; the workspace Settings view edits the same preferences (a `setting` command through the same validation); card colours by voice persist (`hud_bg`/`hud_fg`); "vergiss alles"/"reset memory" clears session context; the workspace Settings card has a Reset memory button (writes a one-shot marker the composer consumes) | `config.rs`, `intent.rs`, `hud.rs`, `crates/rustdive-ui`, README |
| MacBook without a server | cloud account required | nothing needs a server: tree + local `embeddinggemma`; Apple's model answers and expands wording; a 4.0 GB local chat model (`qwen3.5:4b`) fills `llm` and optionally `caption`; `holo-3.1:4b` fills `vision` in `ground` mode; all on `127.0.0.1:11434` | README, `llm.rs` |
| Windows / Linux | Windows announced "soon" | **not implemented.** `rustdive-linux` compiles and returns `Unsupported`. macOS 13+ only | `crates/rustdive-linux` |
| Not notarized | not applicable | a Developer ID signature without the notarisation seal, documented with the exact `spctl` output | README |

## The two advantages that are not speed

**Retention.** There is no account and no server, so nothing can be retained
anywhere but here. What exists is one file:
`~/Library/Application Support/rustdive/journal.jsonl` — sequence number, kind,
payload, two hashes per entry, append-only, one writer at a time under a lock,
costing **192 µs** per append into an empty file and **8.3 ms** at 5000 entries.
It is not a log to be rotated away; it is the proof of what happened on this
desktop, and `rustdive replay` checks the chain. A file whose chain has forked is
refused, and the service sets it aside as evidence instead of rewriting it.

**Cost and availability.** No subscription, no quota, no key, no weekly limit.
The program is free, the models are yours, and the loop keeps working when the
network does not: `cargo` once, then nothing but the local socket. The one
setting that sends anything anywhere is a model role pointed at another host on
purpose, and `rustdive status` names the endpoint once it is used. The composer
also works in regions the paid product did not open at launch.

## Where the live-video shape is still ahead

- **Video understanding.** The reference streams live video of the desktop to a
  frontier model, so the model sees motion while actions run. RustDive reads the
  tree as a change stream and the screen as OCR + a 16×16 luminance grid on
  demand; no model watches video frames. A canvas animation or a game is noticed
  as changed pixels, not understood.
- **Frontier-model task intelligence.** A local 1.7b planner plus an arithmetic
  ranker is far more brittle on open-ended, multi-app goals than a large cloud
  model; the 1:1 depth comes from the router, the planner prompt, the ranker and
  the gate, not from model size.
- **Windows.** The reference says Windows is coming; this tool is macOS only.
- **Notarisation.** The reference ships through the App Store; this one carries a
  Developer ID signature without the notarisation seal (a paid membership).

## What this tool does not do, stated plainly

- **No video understanding.** A screen recording is not watched. A pixel press is
  a still image, read for words; the stream is OCR text plus a coarse luminance
  grid.
- **No model in the safety decision.** The ranker is arithmetic and the gate is a
  table (plus a compiled policy file). A model may supply words or a one-word
  safety verdict; it never decides that something is safe.
- **No Windows or Linux backend**, beyond a scaffold that compiles.
- **No notarisation**, so the first launch is a dialog and a trip to Settings.
- **No mail attachments or threads.** Mail.app scripting covers one message
  at a time (`rustdive mail list|read|draft|send`, Apple Events via
  `osascript`); the screen path reads what is on screen and drafts on the
  clipboard. On a Mac with no mail account configured the end-to-end mail task
  runs in webmail, and sending is always a gated action.
- **No numbers for**: a game or canvas press end to end, a press on an app with no
  accessibility tree at all, and the whole-desktop stream's own throughput. Each
  measurement document ends with the same list for its own area, and none of these
  is rounded into a claim.
- **No general benchmark score.** The task suite is seven deterministic tasks on
  one local fixture with an external state-file oracle; it proves the command
  paths end to end, not broad app coverage, and it is not comparable to a
  multi-app desktop benchmark.
