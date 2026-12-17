# RustDive

[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![macOS 13+](https://img.shields.io/badge/macOS-13%2B%20%C2%B7%20Apple%20Silicon-black.svg)](#install)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org)

**RustDive presses the button you name. Locally, in about a millisecond, and it
reads the screen only when the tree has nothing to say.**

It reads the accessibility tree macOS already keeps, decides which element you
meant, acts with `AXPress` or a keystroke, and then checks whether the action
actually landed. No account, no key, no upload: nothing leaves the machine unless
you point a model role at another host on purpose.

The design follows from two measurements. Reading a window's element tree — roles,
labels, rectangles, available actions — costs tens of milliseconds and is exact;
acting on one of those elements costs half a millisecond. Perception is the
expensive part, doing is nearly free, and both fit on the machine in front of you:
a window with 989 elements reads in 75.7 ms, the window you are in with 188 in
37.2 ms. Where there is no tree at all — a canvas, a game, a remote desktop —
`run --pixels` takes one picture and reads its words with the system's own
recogniser. One picture on request, never a stream of them.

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
carries no quarantine attribute. Needs Rust and a linker — the Command Line Tools
provide one. No Swift: the icon, the speech helper and the menu bar are Rust.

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
| Screen Recording | one picture, only for `see` and `run --pixels`; the tree needs no pixels | everything works except the pixel path |
| Microphone and Speech Recognition | dictation | no voice input |

The second row is the one to think about. RustDive reads the tree by default and
takes a picture only when you ask for `--pixels` or `see`, so the permission is
still the narrowest of the three: it buys a fallback, not a stream.

`rustdive trust` tells you what is missing, and it reports all four: Accessibility
and Screen Recording as granted or missing, Microphone and Speech Recognition as
granted, denied or *not asked* — the last one being different, because it sends you
to a different place than a refusal does. `rustdive trust --ask` raises the system
dialogs; the microphone is asked for the first time you run `rustdive listen`. The
grants belong to the **bundle**, not to your terminal: a `rustdive-cli` started
from a shell inherits the shell's grants, which is why typing and speech go
through the service.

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
rustdive live --pid P          the tree as a stream: one JSON line per change, with
                              capture percentiles (--seconds S, --hz N)
rustdive stream [--pid P]     the screen as a live stream: capture the front window,
                              OCR + 16×16 luminance grid, one JSON line per text or
                              visual change (--once, --seconds S, --hz N, --json);
                              --desktop captures the whole main display instead of
                              one window; pixels stay local
rustdive text [--pid P]       what the window says, one line per readable thing;
                              --focus names the element that takes the next keystroke
rustdive plan --pid P TARGET  rank candidates; --semantic uses path 2
rustdive ask --pid P TARGET   like plan, but through the service
rustdive press --pid P ID     preview an action; --confirm executes it
rustdive run --pid P TARGET   see, rank, check, act, verify; --pixels falls back to
                              the screen when the tree has nothing, and says so
rustdive task --pid P T1 T2   several acts, each with its own postcondition
rustdive do --pid P TARGET    the chat model plans the steps; --confirm presses,
                              --dry-run plans only, --json one object per step
rustdive type --pid P --confirm --text TEXT   type, only into that app and only if
                              it is in front. A keystroke cannot be undone, so it
                              needs the same --confirm as a press
rustdive type --pid P --confirm --key NAME    one key: return, tab, escape,
                              backspace, arrows
rustdive type --pid P --confirm --field NAME --text TEXT  name the field, focus
                              it, type, and read the value back with --verify
rustdive see --pid P          what the pixels show: OCR first, no model needed; the
                              vision role only for what has no text
rustdive scroll --pid P --confirm [--dy -5] [--at X,Y]   a wheel event in that
                              window, in points; the middle of the window unless
                              --at names where
rustdive drag --pid P --confirm --from X,Y --to X,Y      a drag, for what has no
                              node to press: a scrollbar, an icon, a canvas
rustdive speech --file FILE   speech to text, locally, through the service
rustdive say TEXT             speak a sentence with the local natural voice
                              (Kokoro/Supertonic when installed, else system say);
                              presses nothing
rustdive relay --bind ADDR:PORT --pid P   a goal from another device: POST /goal
                              with Authorization: Bearer <session token>
rustdive listen [--file F]    speech while it happens: partial results as they arrive,
                              the microphone without --file; with --pid P --confirm the
                              final transcript runs as a goal. --follow keeps one stream
                              open across sentences, and with --interrupt a sentence
                              ends the step in flight instead of naming a goal.
                              Needs the service.
rustdive stop [--clear]       the brake: no keystroke and no press until you clear it,
                              and it survives a restart of the service. --once ends the
                              step in flight and nothing else
rustdive mark --pid P        a highlight on the screen that points at something
                              and presses nothing: --label "…" for a free label,
                              --goal NAME to mark where that element is,
                              --shape rect|circle|arrow|line, --color blue|#rrggbb, --seconds S
rustdive bench --pid P TARGET measure: stages, percentiles, control run with --no-act
rustdive rate --pid P TARGET  clicks per minute: resolve, press, verdict, per stage;
                              --cold is the control that drops the tree generation
rustdive latency --pid P ID   how late the system reports a change
rustdive models               which models are present, and how fast
rustdive ui                   the window: state, the change stream, models, journal
rustdive hud                  the floating composer: an orb that listens first,
                              opens on the first spoken word and answers or acts
                              in the app in front — same brake, gate and journal
rustdive bar                  the menu bar and the HUD; ⌥⌘D stops, ⌥⌘R shows it
rustdive autostart [--off]    start the menu bar at login, and the service with it
rustdive serve | status       the service
rustdive replay               verify the journal: chain, head, entries
```

`dump` and the window read the window that has the focus, because a person works
in one. `dump --all` reads every window an app has, and both report "N of M
windows" so the difference is visible.

The five settings above are not model roles: they live in the same file and shape
how RustDive behaves. `instructions` are the standing custom instructions,
appended to the prompts that answer, plan, draft and triage — bounded to 600
characters and never mixed into untrusted screen text. A save that changes a
model role keeps them intact. Environment variables still win over the file.

A policy file (`policy.json` beside `config.json`, or `RUSTDIVE_POLICY`) is
compiled into the gate: `allow`, `ask` and `deny` rules over role, label and
value (`|` alternatives, `*` wildcard). It can only make the gate stricter, with
one deliberate exception — an `allow` rule may lift a benign unknown control to
reversible, never an irreversible danger word. A file that exists but does not
parse fails closed: every action becomes a question.

## Use another model

Four roles, and they are not interchangeable. All can point anywhere that speaks
plain HTTP — local, in the tailnet, or a machine on your desk.

| Role | What it does | Default |
|---|---|---|
| `embed` | ranks the tree for path 2 | local Ollama; this Mac runs `embeddinggemma-2:440m-local` |
| `llm` | names other phrasings when a goal matches nothing literally, answers and classifies one-word checks | none |
| `planner` | plans the steps of `do`; unset it falls back to `llm` | none (same as `llm`) |
| `vision` | names what the pixels show where OCR has no word and the tree has no node — `--kind caption` for a vision-language model, `--kind embed` for a multimodal embedder, `--kind ground` for a grounding model that answers one click point | none |

The pixel path does not need the vision role to work: `rustdive see` and
`run --pixels` read text with the system's own recogniser first, on device, in
about 100 ms per megapixel. A model is the second opinion, not the first.

```
rustdive config                                        # what is set, and where it comes from
rustdive config set --role llm --url 100.64.0.2:8000 --model Qwen4-35B-A3B
rustdive config set --role embed --url 127.0.0.1:11434 --model embeddinggemma-2:440m-local
rustdive config set --role planner --url spark-2c73:8080 --model deepseek-v4.1-flash
rustdive config set --role vision --url 127.0.0.1:11434 --model qwen2.5vl:7b --kind caption
rustdive config set --role vision --url 127.0.0.1:11434 --model ahmadwaqar/holo-3.1:4b-q4 --kind ground
rustdive config set --role llm --key sk-…              # bearer token, file is 0600
rustdive config unset --role llm                       # back to the default

rustdive config set --instructions "Answer in German, keep it short"
rustdive config set --pace slow|normal|fast            # cursor, click and key speed
rustdive config set --mode fast|balanced|accurate      # model wait and step budget
rustdive config set --speak never|asked|always         # voice policy
rustdive config set --proactive off|card|voice         # suggestion after silence
rustdive config set --keep-focus auto|always|never     # where the keyboard returns after work
rustdive config set --hotkey ctrl+space                # activation shortcut (default)
rustdive config unset --instructions                   # or --pace, --mode, …

The same preferences can be edited in the `rustdive ui` window under
**Settings** (instructions text field, four selects, activation shortcut
field); both write the same local `config.json` through the same validation. Card colours set by voice
(`hud_bg`/`hud_fg`) are stored there too and come back on the next start.

Order: environment (`RUSTDIVE_EMBED_URL`, `_MODEL`, `_KEY` and the same with
`LLM` and `VISION`), then `~/Library/Application Support/rustdive/config.json`,
then the local default. `rustdive models` prints the endpoint, which source won,
and whether the chat role answers.

Measured on a MacBook against a DGX Spark over a tailnet (Qwen4-35B-A3B on
llama.cpp): the goal "mach das fenster zu" matched nothing literally, and path 2
offered **the wrong node** ("Macintosh HD") with a margin of 0.011 — too close,
so it refused. With the chat role configured the same goal resolved to the menu
item **"Fenster schließen"** in 383 ms, and the gate still reported that the item
is disabled in that app.

What the model does not do: decide. It supplies words; the same ranking and the
same gate run over them. A goal that already matches literally costs no round
trip, and with no `llm` configured and no on-device model present nothing is
slower than before.

Limits: plain HTTP/1.1 only — no TLS, so a local or tailnet address (put a proxy
in front if you need HTTPS). The chat role needs fields the server may ignore:
`chat_template_kwargs.enable_thinking=false` (llama.cpp; took a 35B answer from
5.2 s to 1.2 s) and `reasoning_effort=none` (Ollama's `/v1` surface; measured
on 0.40 with qwen3:1.7b, which leaves `content` empty and answers only into
`reasoning` without it). The same pair is sent with the caption request.

### No Spark? A MacBook is enough

Nothing needs a server. The default path — the accessibility tree and the local
`embeddinggemma` — runs with no chat model at all. A MacBook adds the rest from
`127.0.0.1:11434` (Ollama), or not, as the owner chooses:

- **Apple Intelligence, zero setup (macOS 26+).** With no `llm` configured, a
  question in the Chat view and a wording miss in `expand` go to Apple's
  on-device model through the system `fm` tool — no endpoint, no key, no
  network. Measured on an M4: 1.6 s for an answer, 1.5 s for three labels.
  `fm respond --image` also works (a red test image came back "Red"), so the
  model can see a screenshot. What it is not: a computer-use model. It has no
  action or coordinate surface — it cannot click, type or press anything. It
  answers and suggests words; the ranker and the gate decide as always.
- **A small local chat model for phrasing, answers and `do` plans.**
  `ollama pull qwen3.5:4b` (4.0 GB), then
  `rustdive config set --role llm --url http://127.0.0.1:11434 --model qwen3.5:4b`.
  With thinking off (`enable_thinking=false`, `reasoning_effort=none`) on the M4
  it classifies an intent in 0.14–0.20 s, answers a two-sentence question in
  about 2.5 s and plans one `do` step in 0.74–1.28 s warm. A stronger planner on
  another machine can be set with `--role planner` (falls back to `llm`).
- **A vision model for the pixel path (optional).** `qwen3-vl:2b-instruct`
  (1.9 GB) or `qwen3-vl:4b-instruct` (3.3 GB) as `--kind caption` — the
  non-thinking tags. Measured on a TextEdit window: 20.3 s cold (model load),
  6.7 s warm, and it named the red close button ("close", 37x37 pt) that the
  accessibility tree leaves unlabelled. Do not use the plain `qwen3-vl:2b`: on
  Ollama it is the thinking variant (renderer `qwen3-vl-thinking`), and on
  Ollama 0.40 neither `think:false` nor `reasoning_effort=none` stopped it —
  measured: 69.5 s, 2048 tokens of reasoning, empty `content`, "no array in the
  answer". GUI-agent specialists exist on Ollama too (`maternion/mai-ui:2b`
  2.6 GB — 73.5 % ScreenSpot-Pro at 8B, UI-TARS-1.5-7B, GUI-Owl). The pixel path
  still reads OCR first; a model is the second opinion.
- **A grounding model for one named element (optional).**
  `ollama pull ahmadwaqar/holo-3.1:4b-q4` (3.7 GB), `--kind ground`. It answers
  one JSON point in `[0,1000]` image space: 15/15 hits inside the element's
  rectangle on the fixture, 0.74–0.76 s warm (4.2–4.4 s on a new screenshot
  while the image prefix caches). `see --goal` returns a 24×24 px box around
  that point; `run --pixels` asks it when OCR text exists but names no match,
  where a caption's 20–50 s would never be a live step.

## The menu bar and the HUD

```
rustdive bar
```

A status item, a popover and a floating panel that hangs over the active app
**without taking its focus** (`.nonactivatingPanel` — a HUD that took focus would
steal the focus the next keystroke is meant for). Global hotkeys, registered
through Carbon so they need no Accessibility grant:

| Key | What it does |
|---|---|
| `⌥⌘D` | stops every keystroke and press, or releases the brake |
| `⌥⌘R` | shows and hides the HUD |
| `⌃Space` (configurable) | same HUD shortcut as `⌥⌘R`; change with `rustdive config set --hotkey cmd+shift+space` or the Settings field (takes effect at the next menu bar start) |

If the system already uses `⌃Space` to switch the input source, choose another
shortcut with `--hotkey`. Voice starts from the microphone button in the HUD; no
hold-to-talk global key is registered in this tree.

**The overlay.** A borderless, click-through window at status-bar level polls
`target.json` ten times a second: a blue rounded ring around the element the
next press will hit, and a mark — a filled rectangle, circle, arrow or line with a label
under it — that holds for `--seconds` and fades out over 0.6 s. It joins every
space, ignores the mouse, and repaints only when the target or its fade
changed. `⌥⌘D`, `⌥⌘R` and a double Esc within 0.6 s also end a run from the
menu bar; any keystroke or mouse movement by the person stands a chain back.

Measured: `⌥⌘D` → `{"stopped": 1, "ok": 1, "durable": 1}`, and the marker file is
on disk, so a restarted service stays stopped. The panel shows service state,
round trip, both permissions, both model roles and the brake as its one big
control.

The status mark is the product's: **a grid of small hexagons**, outline while the
service is ready and filled while it works. The exception states keep their own
badges — no service, starting, paused, waiting for you, restart needed — because a
paused tool must not look like a busier version of a working one. Every symbol is
template-drawn, so it inverts with the menu bar's appearance instead of carrying a
colour of its own.

**There is no Swift in this bundle.** The bar, the speech helper and the icon
generator are Rust: `rustdive-menubar`, `rustdive-speaking` (Objective-C runtime
FFI against Speech and AVFoundation) and `rustdive-icon`, which writes a PNG and
an `.icns` by hand. The reason is the same one that kept a UI framework out: a
second toolchain is a second precondition, and a build that needs `swiftc` cannot
be reproduced on a machine that has only Rust. The bar still decides nothing about
safety — it asks the service over the same socket the CLI uses, with the same
session token.

## The window

```
rustdive ui
```

A real window and an agent workspace in one, six views:

| View | What it is |
|---|---|
| **Chat** | write a sentence. It is classified as a question or an action: a question is answered by the configured chat model — or, with none set, by Apple's on-device model through the system `fm` tool (macOS 26+, no endpoint, no key, no network) — an action becomes a dry plan, and nothing is pressed from here without a confirmation |
| **Plan** | the steps that would run, each with the element it would touch, the risk the gate assigned and the decision it would take |
| **Approvals** | what is waiting for you: allow or deny, one card per pending action, the irreversible ones marked as such |
| **History** | the journal as it is written — sequence number, kind, payload, chain |
| **Settings** | the model roles with the source each one came from, the in-front rule, the write budget — and the five personal preferences (instructions, pace, mode, speak, proactive), editable in the page |
| **Permissions** | onboarding for the two rights, with the current state and the button that asks for the missing one |

One window at a time, enforced: a second instance takes no lock, says so and
exits, and `package.sh` removes a second `RustDive.app` from the other
conventional location instead of leaving two identities on the machine.

Nothing in the window is a second safety path: a goal from the chat goes through
`run --confirm` and the same gate, an approval is a nonce bound to one target and
one risk and is consumed by the press it authorises, and the brake in the panel is
the same brake the hotkey sets. The change stream is still a real child process
(`rustdive-cli live`), and the panel says why it stopped when it stops: killed,
exit code, or alive but silent. A list that simply freezes is the one thing it
does not do.

It is also the only part of the bundle that takes a Dock slot, under the name
RustDive and with the app's own icon; the menu bar item stays an accessory. The
icon is drawn from source on every build by `rustdive-icon` — a rosette of small
hexagons whose points trace an octagram, in rust on navy, ten representations from
16 to 1024 px — so it cannot drift from the design and no graphics file in the
repository has to be trusted. Two runs produce the same `sha256`.

How it is built, and why: the page is HTML/CSS/JS in a **WKWebView**, driven by a
second Rust program inside the bundle (`rustdive-ui`). That is the same engine
Tauri uses on macOS — without Tauri's dependency tree, its CLI and its Node
tooling, because this project has no foreign crate at all. Everything Tauri hands
you (window, bridge, bundler) is here a few hundred lines of
`crates/rustdive-ui/src/objc.rs`, written against the Objective-C runtime the same
way the accessibility code already talks to AppKit.

Two facts the window made visible, and neither was in a document: the journal has
**no timestamp** (only `seq`, `kind`, `payload`, two hashes), so the list shows
sequence numbers instead of an invented time; and a WebKit framework that nothing
references is dropped by the linker, so `WKWebView` simply does not exist until
one symbol from it is read.

## The composer

```
rustdive hud
```

An orb at the top of the screen in the product's rust hexagon, floating above
other windows **without taking the focus** until you type. It listens from the
first second — live microphone recognition in the Rust speech helper
(`rustdive listen --json --follow`): the orb turns with a halo, pulses and
shows equalizer bars while the microphone is open. The moment a sentence starts,
the window unfolds around the orb into a glass card and the live transcript
appears word by word. **Complete fast commands act while you are still
speaking**: a partial transcript that stays stable for 240 ms (shortcuts, scroll,
app launches) runs at once without closing the microphone, chains extend as more
words arrive, and the final result never repeats a step that already ran. The
sentence closes after 0.65 s without a new partial.

**The microphone stays open the whole session.** Work runs while it listens, and
the voice does too: talking over the answer stops it at once (barge-in) and the
new sentence is acted on; a new sentence while work is in flight ends the step
in flight and runs next; "sei still", "be quiet", "stop talking" stop the voice
and the step. What the recognizer hears from the assistant's own speakers is
matched word-for-word against what was just said and dropped, so the composer
never answers itself.

**The composer stays silent by default.** It only listens: actions, answers and
recommendations arrive as streamed text on the card, nothing is read into the
microphone — the recognizer can never mistake its own voice for an instruction.
Execute an action and the card shows the result line and the live step trace;
ask a question and the answer streams as text. Asking "lies das vor" /
"read it aloud" is ready for when `RUSTDIVE_SPEAK=asked` or `always` enables the
voice. Acknowledgements ("okay", "danke", "alles klar") and passing remarks that
ask for nothing ("… ob das Sinn macht …", a fragment like "Drücke") are ignored,
not answered.

A sentence is routed to an action first, and to a question only when it is one.
The fast router works in microseconds; everything it names still runs through the
service, the gate, the brake and the journal. It speaks German and English:

| What you say | What happens |
|---|---|
| "open Calculator", "starte Notizen", "Taschenrechner öffnen" | an installed app resolves (localized names too) and opens; the intent and the launch go into the journal |
| "Mach das Fenster zu", "neuer Tab", "rückgängig", "Vollbild", "speichern", "geh zurück" | the matching macOS shortcut (`cmd+w`, `cmd+t`, `cmd+z`, `ctrl+cmd+f`, `cmd+s`, `cmd+[`) posted through the service |
| "scroll runter", "nach oben", "seite runter" | a wheel event in the front window through the service |
| "schreib Hallo", "drück Enter", "click Speichern" | typing, one key, or `run`'s ranker and gate in the app in front |
| "Schreibe ein Gedicht über den Herbst", "schreib eine E-Mail an Max" | the model drafts the content (same language, content only) and types it into the app in front; literal "schreib Hallo" / "type …" still types exactly those words |
| "Öffne Safari und mach einen neuen Tab", "schreib Hallo und drück Enter" | steps chained in one sentence, each journaled, fast steps already running while you speak |
| "Schreib einen LinkedIn-Beitrag: …", "Verfasse einen Post auf X über …" | opens the platform's composer in the browser and fills it with the dictated text or an LLM draft (never auto-posted; you review and publish) |
| an open multi-step goal the router cannot finish, or a natural imperative ("räume die Notizen auf") | `rustdive do` LLM planner (same gate, brake, journal, ≤12 steps), each step streamed into the trace on the card as it lands |
| "prüfe meine E-Mails", "check my mail" | reads the visible mailbox with the local model and recommends which message to answer first and what the reply should say |
| "antworte auf die erste E-Mail", "reply to the first email" | drafts the reply body on the local model (same language, steered by what you add) and puts it on the clipboard, shown on the card |
| "sende die Antwort", "send the reply"; "antworte … und sende sie ab" | puts this session's own reply draft into a focused reply field (AX-checked, `⌘V`), confirms it on screen, and presses Send through the ranked gate; the chain form runs draft, paste and send together |
| "wechsle zum Fenster X", "switch to the window X" | raises that window of the app in front (`AXRaise`), refuses when zero or several titles match, and confirms it is focused before the next step presses; chains with a following shortcut |
| "weiter", "continue", "mach weiter" | resumes the plan a person interrupted, with its landed steps kept as history and the step counter continued |
| a question, "was empfiehlst du?", "was soll ich antworten?" | answered by the chat model or Apple's on-device model, raced in parallel (chat wins if it answers within 1.4 s, otherwise Apple at ~1.3 s); visible screen text and the last result are included when they can be read; the answer streams as text on the card |
| "lies das vor", "read it aloud" | the last result on the card is read again, no model involved (audible when the voice is enabled) |
| "help", "what can you do", "was kannst du" | the built-in capability answer, no model involved |
| "stop", "sei still", "be quiet" | stops the voice and ends the step in flight (`stop --once`), no brake |
| "vergiss alles", "neue Sitzung", "reset memory" | clears the card's remembered context; the journal is never touched, a fresh session starts |
| "Mach den Hintergrund blau", "change the text color to white", "Farben zurücksetzen" | recolours the card (`#rrggbb` also accepted); reset returns to the default palette |
| "zeig mir wo der Speichern-Knopf ist", "umkreise Senden", "show me where Save is" | highlights that element on screen — no press, no gate, no journal; the overlay draws the mark |

While the card is open it suggests what makes sense in the app in front ("New
tab", "Save", "Undo" …); a tap sends the same phrase a spoken sentence takes.
The panel shows "Starting…" until the recognizer reports the microphone
attached and "Listening" only once it is recording. After an answer or a silent
action the card stays with its result and suggestion chips for a few seconds,
then folds back to the orb.

**A recommendation after a silence.** When the person has been quiet for about
2.4 s after a task and the screen still offers something — an open email or
thread — the composer asks the model for one short suggestion in the language
of the screen (for example what to reply) and shows it on the card as a small
popup. It is offered once per task, never while a sentence is forming, and it
is text first.

**The speech policy is an option**: `RUSTDIVE_SPEAK=never|asked|always` (or
`"speak"` in `config.json`) — `never` is the default (text only, nothing read
into the microphone), `asked` answers questions aloud but keeps actions silent,
`always` reads every result aloud. `RUSTDIVE_PROACTIVE=card|voice|off`
(or `"proactive"` in `config.json`) picks how a recommendation is delivered:
text popup (default), spoken, or not at all.

The voice is natural and local: English speaks through Kokoro-82M (`af_heart`,
~0.25 s warm) and German through Supertonic 3 (~0.8–1.1 s warm) when those
engines are present in `~/.venvs/supertonic` / `~/.venvs/kokoro-v4`; workers are
pre-warmed at HUD start and fall back to the system voice (`say`) when an
engine is missing. `RUSTDIVE_TTS=off|say|supertonic|kokoro` and
`RUSTDIVE_TTS_VOICE` override; `RUSTDIVE_VOICE` still picks the system
fallback voice (Anna/Samantha here).

`rustdive stream` is the live visual stream: capture the front window, read its
text with the system OCR, hash it, and keep a 16×16 luminance grid, emitting one
JSON line per text **or pure visual** change (`"visual": true` when only the
picture moved: chart redraws, swapped images, colour/layout shifts). No model is
called per frame. When a change is visual-only and a vision role is configured,
one keyframe is handed to it on a worker thread (budgeted: at most one question
per 8 s and three per run) and its one-sentence description arrives as a
separate `{"event":"scene",…}` line — the frame loop keeps running while the
model looks. Without a vision role, pixels stay on the machine. `--once` gives
one snapshot; `--desktop` runs the same pipeline over the whole main display —
every visible window in one capture and one change stream. The composer uses
the whole desktop first for questions about the screen (front window as
fallback), and `rustdive see` remains the on-demand deep look with PNG +
optional vision model.

Say it or type it: the small keyboard chip beside the orb opens the same card
with a text field; the panel only becomes active and takes the keyboard while
that field is open, and hands focus back to the app you came from when the goal
is sent. With `keep_focus` (`auto` default, `always`, `never`) the composer can
keep or return the keyboard after work: `auto` returns it to the field after a
typed turn while you are still in the app it acted on, `always` returns it after
any finished turn, and `never` leaves it where the work ended. Clicking the orb
is a mute toggle — while it listens it stops the recognizer and shows "Muted —
click the orb to listen again."; clicking again reopens the microphone. Closing
the composer (✕ or quit) stops the listener and the voice; the service ends the
speech helper and its per-language recognizer processes as soon as the listener
socket closes (the helper runs in its own process group and the whole group is
stopped), so the microphone is released too. The square button stops the step in flight. One composer at a
time, enforced by the same lock as the window.

The microphone and speech permissions are asked once, when the first sentence
is spoken, and the bundle carries the two hardened-runtime entitlements
(audio-input, speech-recognition) without which macOS refuses the microphone
silently. `rustdive trust` shows both states.

## A goal from another device

```
rustdive relay --bind 100.x.y.z:8787 --pid P
```

The relay turns one HTTP request into a goal for `run`: `POST /goal` with
`Authorization: Bearer <session token>` — the token the service already writes
to `rustdive.token` (0600) beside its socket — and the body is the sentence, or
`{"goal": "..."}`. **202** means queued: the goal runs on its own thread through
the same brake, gate and journal a typed one takes. Without the token the
answer is **401**; a goal that matches nothing presses nothing, and the journal
records the attempt (`relay pid=… goal=…`).

Bind `127.0.0.1` (the default) behind an SSH tunnel, or the machine's tailnet
address to reach it from a phone on the same tailnet:

```
# on the Mac (or from anywhere: ssh -N -L 8787:127.0.0.1:8787 mac)
rustdive relay --bind 127.0.0.1:8787 --pid 1234

# from the other device; TOK is the content of rustdive.token
curl -s -X POST -H "Authorization: Bearer $TOK" \
  --data "open the notes window" http://127.0.0.1:8787/goal
```

`rustdive say TEXT` speaks a sentence with the system voice for the way back —
no model, no network, presses nothing.

## Measured

Numbers from one MacBook. Where a number is missing, it was not measured, and
nothing here is rounded in the flattering direction.

| | |
|---|---|
| One action, end to end, WebKit window | 135–154 ms |
| One action, end to end, Finder window | 483–529 ms on a goal that answers; the fallback path is in the doc |
| The action itself (`AXPress` or a posted click) | 0.4–0.6 ms |
| Clicks per minute, each followed by a verdict | 185.9 (Finder, 639 nodes) · 406.6 (WebKit, 1377 nodes) |
| Heuristic router (path 1) | 47 µs when nothing matches, 2.3–4.8 ms with 918 candidates |
| Embeddings (path 2), warm | 16–21 ms end to end; 10.7 ms p50 on the model itself |
| A goal the tree cannot answer, first time | 417–638 ms (one model round trip) |
| The same goal again | 11.6 ms — the answer is kept per app and goal |
| Planning one step (`do`) | 55–70 ms of own work; 902 ms round trip to a 35B over a tailnet |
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
| Interrupt the step in flight | p50 291 ms, max 496 ms |
| Ask whether a person is at the keyboard | 0.08 µs |
| One journal append | 192 µs empty, 8.3 ms at 5000 entries |
| Service memory | 3.6 MB (`vmmap`, physical footprint) |
| `rustdive-app` | 956,192 bytes |
| `rustdive` | 1,454,192 bytes |
| Task suite, 7 deterministic tasks on a local fixture | 21 of 21 green over 3 repetitions; each task 0.1–1.2 s; see `docs/measurements/tasks.md` |

Read cost is not one number, because the app answers at its own speed: the same
walk that takes 76 ms against a WebKit window takes 0.6 ms per element against
Finder's. The percentiles above are therefore always next to the window they were
measured on, and each group is in `docs/measurements/` with the fixture, the run
count and the spread.

The 8.9 MB that `ps` reports as RSS is not the requirement: it includes shared
dyld and `__TEXT` pages that exist once physically. The honest number is the
footprint.

A generative model as router was measured and rejected: too slow for the gain.
The decision is heuristic, semantic only when in doubt — and when in doubt it
does not act.

## Where the "nothing leaves this machine" claim holds

Three roles, and each one is a door — local by default, and the default is the
only one that needs no decision:

| Role | What would go out | Default |
|---|---|---|
| `embed` | the visible text of your windows (element names, values) | local `127.0.0.1:11434` |
| `llm` | a goal, the element list of one window, and the steps taken so far | not configured |
| `vision` | **the window as a picture** | not configured |

A role is pointed at another host by one setting, and `rustdive status` and
`rustdive models` name every endpoint once it is used:

```
RUSTDIVE_EMBED_URL=host:port     RUSTDIVE_LLM_URL=host:port     RUSTDIVE_VISION_URL=host:port
```

If you set one, that is what leaves: labels for `embed`, words for `llm`, pixels
for `vision`. Opt-in, named, and never the default. Nothing else opens a
connection: there is no telemetry, no update check, and no account. The OCR stage
of the pixel path is part of the system, so `see` and `run --pixels` read the
screen without any endpoint at all.

## Limits

- **The pixel path needs a window, and half of it needs text.** Where the tree has
  no node — a canvas, a game, an Electron surface without accessibility, a remote
  desktop — `--pixels` reads the screen instead: the system recogniser gives words
  with rectangles, and a click on one is a click at a coordinate. What it cannot
  do: name an icon that carries no text (that is what the vision role is for), and
  prove a click that changes no word — a selection, a focus ring, a toggle is
  reported as unverified. Never green, and never claimed.
- **The planner is bounded and it is not in charge.** `do` asks a chat model for
  one step at a time, ranks it, and hands it to the same gate as every other
  command: the model supplies words, not decisions. Six steps by default, twelve at
  most, and every refusal ends the loop instead of retrying a wording.
- **One window per tree read.** The focused window is what the tree ranker
  reads, so a target in a second window of the same app is not found until that
  window has the focus. The planner can switch apps (`launch`, `switch_app`)
  and keep going; `dump --all` shows everything, and `stream --desktop` reads
  the whole main display as pixels for questions and change detection.
- **A tie is a name, not an answer.** The ranking now reads labels, values,
  identifiers and subroles, which makes a window of files nameable at all — and it
  makes some goals ambiguous that used to have no candidate. When two candidates
  score the same, `run` says so instead of picking one.
- **No Linux, no Windows.** `rustdive-linux` is a scaffold that builds.
- **Not notarized.** See above.
- **No sandbox.** Not an omission: `AXUIElement*` and `CGEventPost` are not
  available inside App Sandbox. A program that drives the machine cannot be
  boxed in — it has to be signed and owned by the person using it.
- **No silent success.** When an action was not accepted, RustDive says so. A
  green result requires a defensible signal: a changed intent, a vanished target
  node, or a moved focus. A tree that merely moved is not enough — trees move
  when nothing happened.
