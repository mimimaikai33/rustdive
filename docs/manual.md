# RustDive

Local computer use for macOS, written in Rust. RustDive reads the accessibility tree the operating system already keeps, chooses the element a goal names, acts with `AXPress` or an input event, and checks whether the action landed. It needs no account, key, or network unless a model role is pointed at another host on purpose.

The design follows from two measurements. Reading a window's tree — roles, labels, rectangles, available actions — takes tens of milliseconds and is exact; acting on an element takes half a millisecond. Perception is the cost, doing is nearly free. A 989-element window reads in 75.7 ms; the focused window with 188 elements reads in 37.2 ms. Where the tree cannot help — a canvas, a game, a remote desktop — `run --pixels` captures the window and reads its text with the system recogniser. A configured vision role grounds what OCR cannot name.

## Install

**A. One command.** The script fetches, verifies, and installs. Read it before running; it is three lines.

```
curl -fsSLO https://github.com/mimimaikai33/rustdive/releases/latest/download/install.sh
less install.sh
sh install.sh
```

macOS only applies the Gatekeeper quarantine check to files that carry the quarantine attribute. A browser sets that attribute; `curl` does not. The installer still verifies what it can: `sha256` against `SHA256SUMS` from the same release, `codesign --verify --deep --strict`, and the signing team. If the downloaded zip carries a quarantine attribute, it stops instead of removing it. The checksum catches a broken or wrong download, but it comes from the same host as the binary; authenticity rests on the signature.

**B. From source.** A locally built program carries no quarantine attribute. This needs Rust and a linker; the Command Line Tools provide a linker.

```
git clone https://github.com/mimimaikai33/rustdive
cd rustdive
./scripts/package.sh
open -a ~/Applications/RustDive.app
```

Opening `RustDive.app` starts the background service, the menu bar item and the floating composer/orb. The workspace dashboard is not forced in front: open it from **Open Dashboard** in the menu bar menu, or run the CLI route below.

`package.sh` builds and signs. With a Developer ID certificate in the keychain it uses that; without one it creates a local `rustdive-dev` certificate. It does not fall back to ad-hoc signing, because the ad-hoc `cdhash` changes on every build and the permission grants would be lost each time.

**C. Browser download.** The path browsers, mail attachments and forwarded links take:

1. Double-click the app and dismiss the dialog.
2. **System Settings → Privacy & Security**, scroll down.
3. It says the app was blocked — **Open Anyway**, password, confirm.
4. Double-click again.

**What the signature is and is not.** Signed with `Developer ID Application`, hardened runtime, with a secure timestamp when the timestamp service answered during the build. Not notarized, because that needs a paid developer membership. `spctl -a -vv` therefore reports:

```
rejected
source=Unnotarized Developer ID
```

The signature carries the Accessibility and Screen Recording grants, so they survive updates. **Check it yourself:**

```
codesign --verify --deep --strict ~/Applications/RustDive.app
codesign -dvvv ~/Applications/RustDive.app | grep -E 'TeamIdentifier|Timestamp'
curl -fsSLO https://github.com/mimimaikai33/rustdive/releases/latest/download/SHA256SUMS
shasum -a 256 -c SHA256SUMS
```

**Certificate expiry.** The certificate expires on 1 February 2027. The signature carries a timestamp and the permission rule recorded for RustDive contains no date, so grants are expected to hold; that is reasoning, not a measurement. A build after that date signs with `rustdive-dev`, a different identity, so Accessibility and Screen Recording have to be granted again once.

## First run

```
~/Applications/RustDive.app/Contents/MacOS/rustdive-cli doctor
```

The CLI inside the bundle is called `rustdive-cli`, not `rustdive`. It does not have to be on `PATH`, and the installer does not put it there on purpose: a `rustdive-cli` started from a terminal inherits the terminal's grants, and the grants belong to the bundle. Start the app once, grant the permissions, and use the full path above. A symlink works but invites the same mistake.

Three permissions, each granted once; `rustdive trust` reports their state:

| Permission | What for | Without it |
|---|---|---|
| Accessibility | read the tree, press, type | nothing works |
| Screen Recording | screen capture for `see`, `run --pixels`, `stream`; the tree needs no pixels | everything works except the pixel and stream paths |
| Microphone and Speech Recognition | voice input through `listen` and the composer | no voice input |

`rustdive trust --ask` raises the system dialogs; the microphone is asked for the first time you run `rustdive listen`. The grants belong to the **bundle**, not to your terminal: typing and speech go through the service for that reason.

**First task.** `P` is a process id:

```
pgrep -x <app>
~/Applications/RustDive.app/Contents/MacOS/rustdive-cli run --pid P "New Window"
```

Write the goal in the language the app speaks. The ranker searches the labels the app shows; on a German system the line above may be `run --pid P "Neues Fenster"`. Without `--confirm` nothing is pressed.

## Commands

```
rustdive doctor [--fix]       environment, permissions, model, signature
rustdive trust [--ask]        what the service may do, and what is missing
rustdive dump [--pid P]       accessibility tree as JSONL; --all reads every window
rustdive watch [--pid P]      continuous run over one connection, with percentiles
rustdive live --pid P         tree as a stream: one JSON line per change (--seconds, --hz)
rustdive stream [--pid P]     window or --desktop as a live pixel stream: OCR + 16×16
                              luminance grid, one JSON line per text or visual change
                              (--once, --seconds, --hz, --json); pixels stay local unless
                              a caption role answers scene keyframes
rustdive text [--pid P]       what the window says, one line per readable thing;
                              --focus names the element that takes the next keystroke
rustdive plan --pid P TARGET  rank candidates; --semantic uses path 2
rustdive ask --pid P TARGET   like plan, through the service
rustdive press --pid P ID     preview an action; --confirm executes it
rustdive run --pid P TARGET   see, rank, check, act, verify; --pixels falls back to
                              the screen when the tree has nothing
rustdive task --pid P T1 T2   several acts, each with its own postcondition
rustdive do --pid P TARGET    the planner chooses the steps; --confirm presses,
                              --dry-run plans only, --json one object per step,
                              --budget-s N bounds wall-clock time; steps may
                              search the web, open or read a URL, read the live
                              native Safari AX pages (read_page, page_click), use files,
                              allowlisted commands and Mail.app (mail_list,
                              mail_read, mail_draft, mail_send), use key chords
                              such as cmd+n, and fall back to OCR/grounding
                              when the tree has no match
rustdive workflows [list|forget GOAL|clear]   recorded goals and their steps
rustdive mail list [--limit N] [--json]       newest Mail.app inbox messages
rustdive mail read INDEX|TERM [--json]        one message by index or subject/sender term
rustdive mail draft --to ADDR --subject S --body TEXT   save a draft; never sends
rustdive mail send --to ADDR --subject S --body TEXT --confirm   send; without --confirm only a preview
rustdive type --pid P --confirm --text TEXT    type into that app only if it is in front
rustdive type --pid P --confirm --key NAME     one key: return, tab, escape, backspace, arrows
rustdive type --pid P --confirm --field NAME --text TEXT   focus a named field, type,
                              read the value back with --verify
rustdive see --pid P          what the pixels show: OCR first; vision only for what
                              has no text (--save FILE, --goal TEXT, --json)
rustdive scroll --pid P --confirm [--dy -5] [--at X,Y]   wheel event in that window
rustdive drag --pid P --confirm --from X,Y --to X,Y      drag for what has no node
rustdive speech --file FILE   speech to text, locally, through the service
rustdive say TEXT             speak with a local natural voice when installed, else
                              the system voice; presses nothing
rustdive relay --bind ADDR:PORT --pid P   a goal from another device: POST /goal with
                              Authorization: Bearer <session token>
rustdive listen [--file F]    speech while it happens: partial results, the microphone
                              without --file; with --pid P --confirm the final message
                              runs as a goal; --follow keeps one stream open across
                              sentences; --interrupt ends the step in flight instead
rustdive stop [--clear]       the brake: no keystroke or press until cleared; --once
                              ends the step in flight and nothing else
rustdive pending [--json]     open approval questions and their nonces
rustdive approve NONCE        answer one from a terminal: allow, --deny, --irreversible
rustdive mark --pid P         highlight without pressing: --label, --goal NAME,
                              --shape rect|circle|arrow|line, --color, --seconds
rustdive bench --pid P TARGET measure stages and percentiles; --no-act control
rustdive rate --pid P TARGET  clicks per minute with verdicts; --cold drops tree reuse
rustdive latency --pid P ID   how late the system reports a change
rustdive models               which model roles are set, and how fast
rustdive ui                   workspace window: chat, plan, approvals, history, settings
rustdive hud                  floating composer: listens first, answers or acts in front
rustdive bar                  menu bar and HUD; ⌥⌘D stops, ⌥⌘R shows it
rustdive autostart [--off]    start the menu bar at login, and the service with it
rustdive serve | status       the service
rustdive replay               verify the journal: chain, head, entries
```

`dump` and the window read the focused window; `dump --all` reads every window an app has, and both report "N of M windows".

A policy file (`policy.json` beside `config.json`, or `RUSTDIVE_POLICY`) is compiled into the gate: `allow`, `ask` and `deny` rules over role, label and value (`|` alternatives, `*` wildcard). It can only make the gate stricter, with one exception: an `allow` rule may lift a benign unknown control to reversible, never an irreversible danger word. An explicitly configured path (`RUSTDIVE_POLICY`) that is missing or unreadable, an existing policy file that cannot be read, and a policy that does not parse all fail closed: every action becomes a question.

## Models and configuration

Six roles, not interchangeable. Each can point at any plain HTTP/1.1 endpoint — local, on a tailnet, or on another machine.

| Role | What it does | Default |
|---|---|---|
| `embed` | ranks tree candidates for path 2 | local embedding endpoint at `127.0.0.1:11434` |
| `llm` | wording expansion, answers, one-word checks, drafts, triage | none |
| `planner` | plans the steps of `do` one at a time: tree and menu text, OCR text when the tree is thin, a Set-of-Mark screenshot for visual goals or an explicit vision policy when the model accepts images (capability read from `/v1/models`, or `/api/show` on Ollama), pixel grounding fallback, web search/open/read actions, auto-replay of near-identical recorded workflows; falls back to `llm` | none (same as `llm`) |
| `decider` | answers the one-word checks: intent classification and output safety | none (same as `llm`) |
| `vision` | grounds a named element to one point (`ground`, default), compares crops (`embed`), or names elements (`caption`) | none |
| `caption` | describes a visual-only keyframe for `stream`; separate from `vision` so captioning is opt-in and never replaces grounding | none |

The pixel path works without `vision`: `rustdive see` and `run --pixels` read text with the system recogniser first, on device, in about 100 ms per megapixel. A vision model is the second opinion, not the first. `vision` defaults to `kind=ground`; a captioning model is never the default role for pixel targets.

**Recommended roles on a 16 GB Apple-silicon Mac.** One local chat model serves `llm` and `planner` (for example `qwen3.5:4b`), and a computer-use grounding model serves `vision --kind ground` (for example Holo3.1-4B Q4). The planner loop stays one step per round trip; a 4B planner is the right size for one JSON step. A 9B-class Q4 model (roughly 5.5 GB) fits 16 GB only if nothing else large is loaded — test for swapping before switching. A 35B-A3B MoE model does not fit locally: run the agent on the Mac and point the `planner` role at a larger machine on the tailnet (for example a DGX Spark) instead; keep the `llm` and `decider` roles local for short answers, classification and fast checks. When the planner endpoint advertises image input, the default is text-first for ordinary control goals; a goal that explicitly asks to look at pixels still attaches the annotated screenshot. `RUSTDIVE_PLANNER_VISION=auto` opts into screenshots on thin trees, `on` forces them, and `off` keeps a run text-only.

```
rustdive config                                        # what is set, and from where
rustdive config set --role llm --url 127.0.0.1:11434 --model <model>
rustdive config set --role decider --url 127.0.0.1:11434 --model qwen3:1.7b
rustdive config set --role embed --url 127.0.0.1:11434 --model <model>
rustdive config set --role planner --url HOST:PORT --model <model>
rustdive config set --role vision --url 127.0.0.1:11434 --model <model> --kind ground
rustdive config set --role vision --url 127.0.0.1:11434 --model <model> --kind embed|caption
rustdive config set --role caption --url 127.0.0.1:11434 --model <model>  # stream scene sentences, off by default
rustdive config set --role llm --key <token>            # bearer token, file is 0600
rustdive config unset --role llm                        # back to the default

rustdive config set --instructions "Answer in German, keep it short"
rustdive config set --pace slow|normal|fast            # cursor, click and key speed
rustdive config set --mode fast|balanced|accurate      # model wait and step budget
rustdive config set --speak never|asked|always         # voice policy
rustdive config set --proactive off|card|voice         # suggestion after silence
rustdive config set --keep-focus auto|always|never     # where the keyboard returns after work
rustdive config set --hotkey ctrl+space                # activation shortcut (default)
rustdive config set --hotkey-hold on                   # hold the shortcut to talk
rustdive config unset --instructions                   # or --pace, --mode, …
```

The same preferences are editable in the `rustdive ui` window under **Settings**: standing instructions (max 600 characters, never mixed into untrusted screen text), selects for `pace`, `mode`, `speak`, `proactive` and `keep_focus`, an activation shortcut field, and a Reset memory button. Both paths write the same local `config.json` through the same validation. Card colours set by voice (`hud_bg`/`hud_fg`) persist there too.

Order: environment (`RUSTDIVE_EMBED_URL`, `_MODEL`, `_KEY` and the same with `LLM`, `PLANNER`, `VISION` and `CAPTION`), then `~/Library/Application Support/rustdive/config.json`, then the local default. `rustdive models` prints the endpoint, which source won, and whether the chat role answers.

Limits: plain HTTP/1.1 only — no TLS, so use a local or tailnet address, or put a TLS proxy in front. Chat requests send `chat_template_kwargs.enable_thinking=false` and `reasoning_effort=none`; on a 35B model the pair took an answer from 5.2 s to 1.2 s, and some reasoning models otherwise leave `content` empty and answer only into `reasoning`. The caption request sends the same pair.

### Runs without a server

Nothing needs a server. The default path — accessibility tree plus the local embedder — runs with no chat model at all. A MacBook can add the rest on `127.0.0.1:11434`, or not:

- **System on-device model (macOS 26+), zero setup.** With no `llm` configured, a question in the Chat view and a wording miss in `expand` go to the system on-device model through `/usr/bin/fm` — no endpoint, no key, no network. Measured on the test machine: 1.6 s for an answer, 1.5 s for three labels. It also accepts an image and returned a colour name for a red test image. It has no action or coordinate surface: it supplies words; the ranker and gate decide as always.
- **A small local chat model for phrasing, answers and `do` plans.** With thinking off on the test MacBook it classifies an intent in 0.14–0.20 s, answers a two-sentence question in about 2.5 s, and plans one `do` step in 0.74–1.28 s warm. A separate `planner` role can point at a stronger endpoint while a compact model handles classification.
- **A grounding model, optional.** Ask it for one named element and it returns one point in `[0,1000]` image space. Measured on the fixture: 15 of 15 points inside the element rectangle, 0.74–0.76 s warm, 4.2–4.4 s on a new image while the image prefix is cold. `see --goal` returns a 24×24 px box around that point; `run --pixels` asks a `ground` model when OCR text exists but names no match. Grounding is the default `vision` kind and the live pixel-target path.
- **A caption model, optional.** `caption` is a separate role, off by default; it only answers `stream` scene sentences. On the test MacBook `qwen3.5:4b` describes a 640×480 test image in **1.32 s warm** (1.55 s for `qwen3-vl:2b-instruct` after a 20.0 s cold load, 0.97 s for `holo-3.1:4b`). On an animated textless fixture, `stream` emitted three scene lines in 22 s (one per 8 s gap, one in flight): 3.25 s, 2.72 s, then **0.67 s** warm while the frame loop kept running at 2.0 Hz. Thinking variants can spend their budget in reasoning and return empty content, so use a non-thinking tag. A legacy `vision --kind caption` element-list mode exists for compatibility and measured 20.3 s cold / 6.7 s warm on a text window; it is not the default.

## Menu bar and HUD

```
rustdive bar
```

A status item, a popover, and a floating panel that hangs over the active app **without taking its focus** (a HUD that took focus would steal the keystroke meant for the app). A double-click on `RustDive.app` opens the menu bar item and the orb together; the status item's menu has **Open Dashboard** (opens `rustdive-ui` only when requested), Pause/Resume and Quit. A second menu bar or composer starts only once, guarded by its own lock. Global hotkeys registered through the system API need no Accessibility grant:

| Key | What it does |
|---|---|
| `⌥⌘D` | stops every keystroke and press, or releases the brake |
| `⌥⌘R` | shows and hides the HUD |
| `⌃Space` (configurable) | same HUD shortcut as `⌥⌘R`; change with `rustdive config set --hotkey cmd+shift+space` or the Settings field (takes effect at the next menu bar start) |

If the system already uses `⌃Space` to switch input sources, choose another shortcut with `--hotkey`. The HUD opens listening by default. With `rustdive config set --hotkey-hold on` the activation shortcut becomes hold-to-talk: the menu bar listens for key-down/key-up through a listen-only event tap (needs the Accessibility grant), opens the microphone on press and lets the sentence finish on release; the HUD does not auto-listen then.

**Overlay.** A borderless, click-through window at status-bar level polls `target.json` ten times a second: a blue rounded ring around the element the next press will hit, and a mark — filled rectangle, circle, arrow or line with a label underneath — that holds for `--seconds` and fades out over 0.6 s. It joins every space, ignores the mouse, and repaints only when the target or its fade changes. `⌥⌘D`, `⌥⌘R` and a double Esc within 0.6 s also end a run from the menu bar; any keystroke or mouse movement by the person stands a chain back.

Measured: `⌥⌘D` → `{"stopped": 1, "ok": 1, "durable": 1}`, and the marker file is on disk, so a restarted service stays stopped. The panel shows service state, round trip, permission states, model roles and the brake as its main control.

**Status mark.** A grid of small hexagons, outlined while the service is ready and filled while it works. Exception states keep their own badges — no service, starting, paused, waiting for you, restart needed — because a paused tool must not look like a working one. Symbols are template-drawn, so they invert with the menu bar's appearance.

**No Swift in the shipped bundle.** The bar, speech helper and icon generator are Rust: `rustdive-menubar`, `rustdive-speaking` (Objective-C runtime FFI against the system Speech and audio frameworks) and `rustdive-icon`, which writes a PNG and `.icns` by hand. The bundle needs only Rust to build. The bar decides nothing about safety; it asks the service over the same socket as the CLI, with the same session token.

## Window

```
rustdive ui
```

A window and a workspace in one, seven views:

| View | What it is |
|---|---|
| **Chat** | a sentence is classified as a question or an action. A question is answered by the configured chat model — or, with none set, by the system on-device model through `fm` on macOS 26+ — an action becomes a dry plan; nothing is pressed here without confirmation |
| **Plan** | the steps that would run, each with its element, risk class and gate decision |
| **Approvals** | pending actions: allow or deny, one card each, irreversible ones marked |
| **History** | the journal as it is written: sequence number, kind, payload, chain |
| **Workflows** | recorded goals with their steps: a switch for recording successful runs and a Forget button per entry or for all |
| **Settings** | model roles and their sources, in-front rule, write budget, and personal preferences (instructions, pace, mode, speak, proactive, keep_focus, workflow_recording, planner_fallback, hotkey, hotkey_hold) |
| **Permissions** | onboarding for the two rights, current state, and the button that asks for a missing one |

One window at a time, enforced: a second instance takes no lock, says so and exits; `package.sh` removes a second `RustDive.app` from the other conventional location instead of leaving two identities on the machine.

Nothing in the window is a second safety path: a goal from Chat goes through `run --confirm` and the same gate, an approval is a nonce bound to one target and one risk and is consumed by the press it authorises, and the brake is the same brake the hotkey sets. The change stream is a child process (`rustdive-cli stream --json`): OCR text changes, pure visual changes and optional `scene` sentences arrive over one pipe while the window stays responsive, and the panel says why it stopped: killed, exit code, or alive but silent. A list that freezes is the one thing it does not do.

It is the only part of the bundle that takes a Dock slot; the menu bar item stays an accessory. The icon is drawn from source on every build by `rustdive-icon` — a rosette of small hexagons tracing an octagram in rust on navy, ten representations from 16 to 1024 px — so it cannot drift from the design and no graphics file has to be trusted. Two runs produce the same `sha256`.

The window is an HTML/CSS/JS page in the system web view, driven by a second Rust program inside the bundle (`rustdive-ui`) through the Objective-C runtime. The workspace declares only three external crates (`blake3`, `serde`, `serde_json`); everything else is in this repository. The journal has **no timestamp** — only `seq`, `kind`, `payload` and two hashes — so the list shows sequence numbers instead of an invented time.

## Composer

```
rustdive hud
```

An orb at the top of the screen in the product's rust hexagon, floating above other windows **without taking focus** until you type. It listens from the first second — live microphone recognition through `rustdive listen --json --follow`: the orb turns with a halo, pulses and shows equalizer bars while the microphone is open. When a sentence starts, the window unfolds around the orb into a glass card and the live transcript appears word by word. **Complete fast commands act while you are still speaking**: a partial transcript that stays stable for 100 ms (shortcuts, scroll, app launches, open URL, focus window, show overlay) runs at once without closing the microphone; chains extend as more words arrive, and the final result never repeats a step that already ran. The sentence ends after 0.8 s without a new partial (or a bounded 1.5 s grace for a late final), or sooner when the recognizer reports a final result.

**Speculative planning while speaking.** For a goal that needs the multi-step planner, a partial transcript that stays stable for 220 ms starts a dry-run plan in a child process with a throw-away journal; nothing is pressed. When the final sentence arrives, the real run starts with that recorded first step as a seed, so the first model round trip is skipped, and falls back to the model as soon as a recorded step no longer matches the screen. A partial that only turns into an explicit single-target click is never prefetched.

**The microphone stays open for the session.** Work runs while it listens, and the voice does too: talking over the answer stops it (barge-in) and the new sentence is acted on; a new sentence while work is in flight ends the step in flight and runs next; "sei still", "be quiet", "stop talking" stop the voice and the step. Audio the recognizer hears from the assistant's own speakers is matched against what was just said and dropped, so the composer never answers itself.

**Silent by default.** It only listens: actions, answers and recommendations arrive as streamed text on the card. Execute an action and the card shows the result and step trace; ask a question and the answer streams as text. "lies das vor" / "read it aloud" is available when `RUSTDIVE_SPEAK=asked` or `always` enables voice. Acknowledgements ("okay", "danke", "alles klar") and fragments that ask for nothing ("… ob das Sinn macht …", "Drücke") are ignored.

A sentence is routed to an action first, and to a question only when it is one. The router works in microseconds; everything it names still runs through the service, the gate, the brake and the journal. It speaks German and English:

| What you say | What happens |
|---|---|
| "open <app>", "starte <app>" | an installed app resolves (localized names too) and opens; intent and launch go into the journal |
| "Mach das Fenster zu", "neuer Tab", "rückgängig", "Vollbild", "speichern", "geh zurück" | matching shortcut (`cmd+w`, `cmd+t`, `cmd+z`, `ctrl+cmd+f`, `cmd+s`, `cmd+[`) posted through the service |
| "scroll runter", "nach oben", "seite runter" | a wheel event in the front window through the service |
| "schreib Hallo", "drück Enter", "click Speichern" | typing, one key, or `run`'s ranker and gate in the app in front |
| "Schreibe ein Gedicht über den Herbst", "schreib eine E-Mail an Max" | the model drafts content in the same language and types it into the app in front; literal "schreib Hallo" / "type …" types exactly those words |
| "Öffne <app> und mach einen neuen Tab", "schreib Hallo und drück Enter" | steps chained in one sentence, each journaled, fast steps running while you speak |
| "Schreib einen Beitrag: …", "verfasse einen Post über …" | opens the browser composer and fills it with dictated text or a model draft; never auto-posted |
| an open multi-step goal or a natural imperative ("räume die Notizen auf"), and multi-clause requests whose parts are not all fast commands ("mach mir ne neue Notiz auf und schreib mir einen Satz über Katzen", "öffne mir mal aktuelle Fußball Nachrichten in Safari") | `rustdive do` planner with the whole sentence (same gate, brake, journal, ≤12 steps): one model step at a time, fresh tree/OCR per step, numbered Set-of-Mark boxes for visual goals or an explicit vision policy when the planner model accepts images, pixel grounding when the tree has no match, web search/open/read steps for current information, key chords such as `cmd+n`, and earlier successful workflows as hints; a near-identical recorded goal replays its steps and hands back to the model if one no longer resolves |
| "prüfe meine E-Mails", "check my mail" | reads the visible mailbox with the local model and recommends which message to answer first and what to reply |
| "antworte auf die erste E-Mail", "reply to the first email" | drafts the reply (same language, steered by what you add) and puts it on the clipboard, shown on the card |
| "sende die Antwort", "send the reply"; "antworte … und sende sie ab" | puts this session's own draft into a focused reply field (checked through the tree, pasted with `⌘V`), confirms it on screen, and presses Send through the ranked gate |
| "wechsle zum Fenster X", "switch to the window X" | raises that window of the app in front (`AXRaise`); refuses when zero or several titles match; confirms focus before the next step presses |
| "weiter", "continue", "mach weiter" | resumes an interrupted plan with landed steps kept as history and the counter continued |
| a question, "was empfiehlst du?", "was soll ich antworten?" | answered by the chat model or the system on-device model, raced in parallel (chat wins if it answers within 1.4 s, otherwise the on-device model at ~1.3 s); visible screen text, recent visual-scene sentences and the last result are included when readable |
| "lies das vor", "read it aloud" | reads the last result again, no model involved (audible when voice is enabled) |
| "help", "what can you do", "was kannst du" | built-in capability answer, no model |
| "stop", "sei still", "be quiet" | stops the voice and ends the step in flight (`stop --once`), no brake |
| "vergiss alles", "neue Sitzung", "reset memory" | clears the card's remembered context; the journal is untouched |
| "Mach den Hintergrund blau", "change the text color to white", "Farben zurücksetzen" | recolours the card (`#rrggbb` accepted); reset returns to the default palette |
| "zeig mir wo der Speichern-Knopf ist", "umkreise Senden", "show me where Save is" | highlights that element on screen — no press, no gate, no journal |

While the card is open it suggests what makes sense in the app in front ("New tab", "Save", "Undo" …); a tap sends the same phrase a spoken sentence takes. The panel shows "Starting…" until the recognizer reports the microphone attached and "Listening" only once it is recording. After an answer or a silent action the card stays with its result and suggestion chips for a few seconds, then folds back to the orb.

**A recommendation after silence.** When the person has been quiet for about 2.4 s after a task and the screen still offers something — an open message or thread — the composer asks the model for one short suggestion in the screen's language and shows it on the card. Offered once per task, never while a sentence is forming, text first.

**Speech and suggestion policy.** `RUSTDIVE_SPEAK=never|asked|always` (or `"speak"` in `config.json`): `never` is default, `asked` answers questions aloud but keeps actions silent, `always` reads every result aloud. `RUSTDIVE_PROACTIVE=card|voice|off` (or `"proactive"`) picks how a recommendation is delivered: text popup (default), spoken, or off.

**Natural local voice.** When local natural-voice workers are installed and pre-warmed, English runs at about 0.25 s warm and German at about 0.8–1.1 s warm; otherwise it falls back to the system voice. `RUSTDIVE_TTS`, `RUSTDIVE_TTS_VOICE` and `RUSTDIVE_VOICE` override the choice.

**Live visual stream.** `rustdive stream` captures the front window (`--desktop` covers the whole main display), reads text with system OCR, hashes it, and keeps a 16×16 luminance grid, emitting one JSON line per text **or pure visual** change (`"visual": true` for chart redraws, swapped images, colour or layout shifts). No model is called per frame. When a change is visual-only and a `caption` role is configured, one keyframe goes to it on a worker thread — one question in flight, at most one per 8 s, with no per-run cap — and its one-sentence description arrives as `{"event":"scene",…}` while the frame loop keeps running. Successful scene sentences are kept for 90 s in the local state file; a question in the composer includes up to three recent ones, fenced with the OCR text as untrusted screen context. The `caption` role is off by default and never uses the `vision` grounding model. Without it, pixels stay on the machine. `--once` gives one snapshot. The composer uses the whole desktop first for questions about the screen (front window as fallback); `rustdive see` remains the on-demand deep look with PNG and optional vision model.

**Typing, focus and mute.** The keyboard chip beside the orb opens the same card with a text field; the panel only becomes active and takes the keyboard while that field is open, then hands focus back to the app you came from. With `keep_focus` (`auto` default, `always`, `never`): `auto` returns the keyboard to the composer after a typed turn while you stay in the app it acted on, `always` returns it after any finished turn, `never` leaves it where work ended. Clicking the orb is a mute toggle: while listening it stops the recognizer and shows "Muted — click the orb to listen again."; clicking again reopens the microphone. Closing the composer (✕ or quit) stops the listener and the voice; the service ends the speech helper and its per-language recognizer children (own process group, group stop) as soon as the listener socket closes, releasing the microphone. The square button stops the step in flight. One composer at a time, enforced by the same lock as the window.

The microphone and speech permissions are asked once, when the first sentence is spoken, and the bundle carries the hardened-runtime entitlements (`audio-input`, `speech-recognition`) without which the system refuses the microphone silently. `rustdive trust` shows both states.

## A goal from another device

```
rustdive relay --bind 100.x.y.z:8787 --pid P
```

The relay turns one HTTP request into a goal for `run`: `POST /goal` with `Authorization: Bearer <session token>` — the token the service writes to `rustdive.token` (0600) beside its socket — and the body is the sentence, or `{"goal": "..."}`. **202** means queued: the goal runs on its own thread through the same brake, gate and journal. Without the token the answer is **401**; a goal that matches nothing presses nothing, and the journal records the attempt (`relay pid=… goal=…`).

Bind `127.0.0.1` (default) behind an SSH tunnel, or the machine's tailnet address to reach it from a phone on the same tailnet:

```
# on the Mac (or from anywhere: ssh -N -L 8787:127.0.0.1:8787 mac)
rustdive relay --bind 127.0.0.1:8787 --pid 1234

# from the other device; TOK is the content of rustdive.token
curl -s -X POST -H "Authorization: Bearer $TOK" \
  --data "open the notes window" http://127.0.0.1:8787/goal
```

`rustdive say TEXT` speaks a sentence with the local or system voice for the way back — no model, no network, presses nothing.

## Measured

Numbers from one test MacBook. Where a number is missing, it was not measured, and nothing is rounded in the flattering direction.

| | |
|---|---|
| One action, end to end, system web-view window | 135–154 ms |
| One action, end to end, native app window | 483–529 ms on a goal that answers; the fallback path is in the doc |
| The action itself (`AXPress` or a posted click) | 0.4–0.6 ms |
| Clicks per minute, each followed by a verdict | 185.9 (native app, 639 nodes) · 406.6 (web view, 1377 nodes) |
| Heuristic router (path 1) | 47 µs when nothing matches, 2.3–4.8 ms with 918 candidates |
| Embeddings (path 2), warm | 16–21 ms end to end; 10.7 ms p50 on the model itself |
| A goal the tree cannot answer, first time | 417–638 ms (one model round trip) |
| The same goal again | 11.6 ms — the answer is kept per app and goal |
| Planning one step (`do`) | 55–70 ms of own work; 902 ms round trip to a 35B over a tailnet |
| Three-step planner fixture, local vs remote model | 4.76 s vs 8.97 s median whole loop; both 3 of 3 green, same oracle |
| Read a window, 989 elements | 75.7 ms (p50 of nine reads, same window) |
| Read the focused window, 188 elements | 37.2 ms |
| Read a whole app, 7 windows | not done as one tree read; `stream --desktop` OCRs the whole main display as pixels |
| Capture a window as a picture | 85.1 ms, 770 KB PNG for a 1512×949 pt window |
| Read the words on a window (OCR) | 55–101 ms per megapixel; 227 ms for 79 lines |
| Read what a window says (`text`) | 156 ms for a 721-item page |
| Round trip over the socket | 0.2–7.9 ms |
| Type 5 characters | 0.8–1.5 ms; the read-back needs 12–16 ms |
| Speech, 1.7 s German audio | 81.5 ms (21× realtime, on device) |
| Speech, 1.4 s English audio | 353 ms (first call for that language) |
| Stream of changes, one window | 2.5–11.4 Hz held, app-dependent |
| Stream of changes, whole main display (`--desktop`) | 3.9 Hz held (24 frames over 6.1 s, three runs) |
| Scene sentence for a visual-only change | 0.67–3.25 s on a worker thread (`qwen3.5:4b`, animated fixture); 6.1 s earlier (`holo-3.1:4b`); one in flight, at most one per 8 s |
| Caption probe, 640×480 test image, warm | `qwen3.5:4b` 1.32 s · `qwen3-vl:2b-instruct` 1.55 s (20.03 s cold) · `holo-3.1:4b` 0.97 s |
| Interrupt the step in flight | p50 291 ms, max 496 ms |
| Ask whether a person is at the keyboard | 0.08 µs |
| One journal append | 192 µs empty, 8.3 ms at 5000 entries |
| Service memory | 3.6 MB (`vmmap`, physical footprint) |
| Task suite, 7 deterministic tasks on a local fixture | 21 of 21 green over 3 repetitions; each task 0.1–1.2 s; see `docs/measurements/tasks.md` |
| Pixel press on a textless canvas | 1483 ms end to end, 3 of 3 oracle hits, verdict `unverified` |
| Pixel press in a window exposing no accessibility tree | 1500 ms end to end, 3 of 3 oracle hits |

Read cost is not one number, because each app answers at its own speed; the percentiles are therefore next to the window they were measured on. Raw runs and fixtures are in `docs/measurements/` (`latency.md`, `pixels.md`, `planner.md`, `tasks.md`, `text.md`, `barge-in.md`, `models.md`).

A generative model as router was measured and rejected: too slow for the gain. The decision is heuristic, semantic only when in doubt — and when in doubt it does not act.

**Recorded workflows.** A goal that ends `done` with `--confirm` is saved with every proposal field (typed text, app, URL, query) in `workflows.json` beside the journal. The next run of a near-identical goal (same content words after dropping filler, or 80% overlap) replays those steps without spending a model round trip per step; the live screen still decides, so a step that no longer resolves becomes a `replay-miss` in history and the planner takes over. Related but different goals only receive the workflow as a prompt hint. Recording is on by default; turn it off in the workspace **Workflows** view, in `config.json` (`workflow_recording`), or with `rustdive config set --workflow-recording off`, and manage entries there or with `rustdive workflows [list|forget GOAL|clear]`.

## Where "nothing leaves this machine" holds

Six roles, each one a door. Local by default, and the default is the only one that needs no decision:

| Role | What would go out | Default |
|---|---|---|
| `embed` | the visible text of your windows (element names, values) | local `127.0.0.1:11434` |
| `llm` | a goal, the element list of one window, and the steps taken so far | not configured |
| `planner` | the same inputs for `do` planning, plus the annotated screenshot when the model takes images and text of a page fetched with `read_url` | not configured (uses `llm` when set) |
| `decider` | one short sentence for an intent or safety check | not configured (uses `llm` when set) |
| `vision` | **the window as a picture**, for pixel targets and crops | not configured |
| `caption` | one keyframe of a visual-only change when `stream` captions | not configured |

A role is pointed at another host by one setting, and `rustdive status` and `rustdive models` name every endpoint once it is used:

```
RUSTDIVE_EMBED_URL=host:port     RUSTDIVE_LLM_URL=host:port
RUSTDIVE_PLANNER_URL=host:port   RUSTDIVE_DECIDER_URL=host:port
RUSTDIVE_VISION_URL=host:port    RUSTDIVE_CAPTION_URL=host:port
```

If you set one, that is what leaves: labels for `embed`, words for `llm`, plan context and any attached annotated screenshot for `planner`, one sentence for `decider`, pixels for `vision`, one keyframe for `caption`. Opt-in, named, and never the default. Planner screenshots are text-first by default: visual goals attach them, `RUSTDIVE_PLANNER_VISION=auto` also attaches them on thin trees, `on` forces them, and `off` makes a vision-capable planner run text-only for a comparison or a slow endpoint.

Two more paths can reach the network only when the planner chooses them: `search` and `open_url` hand a URL to the default browser, and `read_url` fetches a http(s) page through `/usr/bin/curl` (http/https only, also across redirects; 8 s timeout, 2 MB cap) and puts its visible text (up to 4000 characters) into the next planner prompt — if the `planner` endpoint is remote, that page text goes there too. Fetched cookies persist in a private `http_cookies.txt` beside the journal; this is not the Safari session, so a page behind a login still has to be opened with `open_url`. Page text that looks like instructions addressed to an AI is prefixed with a warning inside the untrusted-page fence. Nothing fetches a page unless the planner proposes `read_url`. There is no telemetry, no update check, no account. The OCR stage of the pixel path is part of the system, so `see` and `run --pixels` read the screen without any endpoint at all.

## Limits

- **The pixel path needs a window, and half of it needs text.** Where the tree has no node — a canvas, a game, a web view without accessibility, a remote desktop — `--pixels` reads the screen: the system recogniser gives words with rectangles, and a click is a click at a coordinate. It cannot name an icon that carries no text (that is what a grounding model is for), and it cannot prove a click that changes no word — a selection, a focus ring or a toggle is reported as unverified. Never green, never claimed.
- **No video understanding.** A screen recording is not watched. `stream` reports OCR text, a coarse luminance grid and, when a caption role is configured, at most one sentence per 8 s about a visual-only keyframe.
- **The planner is bounded and not in charge.** `do` asks a chat model for one step at a time, ranks it, and hands it to the same gate as every other command: the model supplies words, not decisions. Six steps by default, twelve at most; every refusal ends the loop. A target found only by pixels (OCR or the vision role's grounding box) is clicked at its rectangle and reported as `sent`, without a node postcondition; the next step reads fresh tree and pixels. Page text fetched by `read_url` is fenced as untrusted data and flagged when it looks like injected instructions — it can still contain prompt injection, so a fetched page must never be trusted as instructions. A replay uses recorded proposals as guesses, never as permissions: each one runs through ranking, gate, brake and postcondition, and a miss returns the goal to the model.
- **One window per tree read.** The focused window is what the tree ranker reads, so a target in a second window of the same app is not found until that window has focus. "wechsle zum Fenster X" raises a uniquely matching window, the planner can switch apps, `dump --all` shows everything, and `stream --desktop` reads the whole main display as pixels.
- **Safari is native and target-bound.** Planner page reads and actions require the attached `--pid` target to be proved Safari and frontmost. AX/CGEvent effects verify the exact target; Safari JavaScript from Apple Events is neither required nor used. App switches require a separate `launch`/`switch_app` step. After `open_url`/`search`, navigation commits only when window, tab, web process, URL and full metadata match again at commit time; any mismatch stops as `sent-unverified`. Safari has no persistent tab ID in this path, so same-URL reloads, dynamic content changes and web-process swaps remain unsettled instead of being guessed as success.
- **Mail-body redaction is scoped, not absolute.** Replay payloads and direct CLI mail-operation errors avoid copying bodies, but raw `RUSTDIVE_TRACES` model JSON, some report/prose fields, and the public mail/AppleScript primitives can still contain message content. Do not enable raw traces for sensitive workflows.
- **Outcome journaling is not a transaction.** The intent is written before an effect, but the outcome is written afterwards; a crash or journal failure cannot undo an effect that already happened. Callers must not retry blindly when an outcome is unknown.
- **A tie is a refusal, not an answer.** Labels, values, identifiers and subroles are ranked; when two candidates score the same, `run` says so instead of picking one.
- **Hold-to-talk needs Accessibility.** With `hotkey_hold=on` the menu bar reads key-down and key-up from a listen-only event tap; without the Accessibility grant the tap is absent and the shortcut does nothing. The default remains a toggle: the HUD opens listening and the orb is a mute toggle.
- **Mailbox on screen only.** The mailbox path reads the visible mailbox, drafts on the clipboard or types into a focused reply field; it has no mail-client API integration, no attachments and no multi-message thread handling. One draft and send at a time.
- **No Linux, no Windows.** `rustdive-linux` and `rustdive-windows` are scaffolds that build and return `Unsupported`; macOS 13+ only.
- **Not notarized.** See above.
- **No sandbox.** `AXUIElement*` and `CGEventPost` are not available inside App Sandbox; a program that drives the machine has to be signed and owned by the person using it.
- **Tainted context needs a person.** An observation (page, file, command, mail) that looks like instructions addressed to an AI is fenced and marked tainted in the report and history; the next effectful step is refused unless a person approves it (`--ask-stdin` or the composer approval card). `mail_send` always requires that approval, even with `--confirm`, and the approval card names the exact payload (text, recipient, subject, command or path).
- **No silent success.** When an action was not accepted, RustDive says so. A green result requires a defensible signal: a changed intent, a vanished target node, or a moved focus. A tree that merely moved is not enough.
- **No general benchmark score.** The task suite is seven deterministic tasks on one local fixture with an external state-file oracle; it proves the command paths end to end, not broad app coverage, and it is not comparable to a multi-app desktop benchmark. `bench/tasks.py` now reports completion rate, false-done rate, median time and safety refusals alongside the pass count.
