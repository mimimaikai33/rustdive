# Changelog

Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning follows [Semantic Versioning](https://semver.org/).

Before 1.0, every minor version may break things. What breaks is written down.

## [Unreleased]

Bench-driven fixes from the real Safari benchmark: native verification that
accepts the proof the page actually offers, and model calls that stay warm.

### Speed (measured on the M4, 2026-12-20)

- **Planner prompt blocks are ordered for the KV cache.** llama.cpp reuses the
  longest identical prompt prefix between round trips (measured: an identical
  repeat prefills in 28 ms instead of 13.3 s), so every block that stays
  stable across steps — goal, elements, menu bar, search hint — now stands
  before the blocks that change after each action (OCR text, history,
  observations). Measured prompt geometry: reusable prefix 28% → 40% of the
  user prompt, cold tail ~359 → ~240 tokens per step.
- **"why" is capped at 8 words** in the planner system prompt. Decode is the
  dominant per-step cost on this machine (~25 tok/s measured for qwen3.5:4b
  nvfp4/MLX); shorter answers are the largest single lever. Model candidates
  measured and rejected on this machine: qwen3.5:4b-q4_K_M (GGUF) slower than
  nvfp4/MLX at both prefill and decode, qwen3.5:2b not faster at decode and
  weaker JSON, qwen3.5:4b-mtp-q8_0 (speculative decoding) a net loss on Metal.

### Fixed

- **Native verification accepts page-state proof.** `verified_after` now
  passes when the state fingerprint **or** the accessibility tree intent
  changed; the old target-element-only check reported false `sent-unverified`
  stops when a click worked but the target itself did not change.
- **AXParent errors no longer break tree reads.** `parent()` treats error
  -25205 (unknown object, seen after typing) as `Ok(None)`, which the existing
  None handling already treats as fail-closed.
- **Model calls keep the model warm.** Every LLM request body carries
  `keep_alive` (default `30m`, opt-out `RUSTDIVE_LLM_KEEP_ALIVE=off`), so
  Ollama no longer unloads the model between round trips; measured cold loads
  (~13 s for a 2B) disappeared from the critical path.
- **Planner timeout default 20 s → 60 s** (clamp now 5–300 s,
  `RUSTDIVE_PLANNER_TIMEOUT_S`): a cold load plus prefill exceeded 20 s and
  killed valid runs with "timeout while reading".
- **Done-claim repeat budget counts purpose clauses correctly.** A target
  named plainly ("Kaffee") no longer counts the prose purpose clause ("to add
  Kaffee to the cart") as a second required action: the purpose-marker check
  now also sees one action word between marker and target. Measured in the
  browser bench, where a green click was followed by a rejected done claim.
- **Confirmed steps match the on-screen name by phrase, not exact key.**
  `missing_visible_repetitions` counted confirmations by exact normalized-key
  equality, so a green "Add Kaffee" click never confirmed a node named
  "Kaffee"; word-boundary phrase containment in either direction counts the
  same act once.
- **Transient AX not-ready no longer kills runs.** Right after typing, the
  strict native capture refuses for a few hundred ms ("AX web content is not
  complete and ready"); the observe path now retries that specific refusal
  four times 150 ms apart before the fail-closed sent-unverified stop.
  Measured: a form-fill run died before its Save click for exactly this
  reason.
- **A bystander Safari window no longer refuses web captures.**
  `web_content_ready()` required `windows == 1` — the total AXWindow count of
  the app — although the strict walk reads only the focused window
  (`windows_read == 1`). Measured with a temporary diagnostic in the browser
  bench: with two Safari windows open, every web capture was refused
  persistently (`windows=2 windows_read=1`), and a form-fill run died after
  typing before its Save click. Readiness now describes only the window the
  walk actually read.

## [0.0.25] – 2026-12-20

Safari without JavaScript: page content and input move to native Accessibility
and guarded mouse/keyboard events, and one trusted click can carry its own
proof.

### Added

- **Native Safari path.** `read_page` reads visible page content through
  native Accessibility; `page_click` resolves an exact AX target and acts with
  guarded native input (phased focus/geometry guards around every CGEvent).
  Safari JavaScript from Apple Events is disabled and unnecessary; Apple
  Events remain only for window/tab metadata and Mail scripting. Live
  Safari/Mail runs stay gated on independent security approval; behaviour is
  covered by native unit tests and the fake host.
- **One trusted click (`--expect-click JSON`).** A run-scoped CLI payload —
  never model output, never durable state — declares an action selector, an
  observation selector and a before/after value pair. The planner refuses
  every combination that could persist or multiply it (`--dry-run`, `--job`,
  `--resume`, `--prefetch`, `--done`, `--max-steps > 1`, planner seed), the
  model may propose exactly one `click` (done claims, questions and all other
  actions are refused before anything is pressed), the click runs through
  `click_expected` with the baseline captured at `BeforeDown`, and only the
  declared observation is polled afterwards — no generic tree hash, no second
  click, no settle budget. A sent-but-unverified outcome stops fail-closed.
- **Planner screenshots are text-first.** A Set-of-Mark screenshot is attached
  for visual goals; `RUSTDIVE_PLANNER_VISION=auto` also attaches one on thin
  trees, `on` forces it, `off` keeps a run text-only.
- **Frontmost mismatch reports name the observed PID and application**, so a
  real focus change is distinguishable from a harness or timing problem
  without being auto-"repaired".

### Security hardening (after NVIDIA NOCA's five controls)

- **Live revalidation before every generic press.** The planner's
  click/double-click/scroll/drag paths clicked cached bounds from the
  step-start tree; they now re-prove the target element immediately before
  the event — unchanged keeps the cached rectangle, moved uses the rectangle
  the element just reported, changed or silent refuses before any event is
  posted, and the refusal is a repairable miss so the loop re-observes.
- **Approvals cover one observed screen state.** The approval book mints each
  question with a fingerprint of the target element and refuses to spend it
  on a changed observation (`stale_screen`), invalidating the question.
- **Reconciliation after an uncertain outcome.** A run that starts after the
  last recorded action ended sent-unverified or cleanup-uncertain says so
  before pressing and journals the reconciliation; only the newest run-ending
  entry counts.
- **Done cites its evidence.** An accepted done claim journals the tree hash
  it was verified on and the green steps behind it.
- **The threat model is written down.** `SECURITY.md` names the worst case (a
  fully misled agent), what bounds it outside the model, and the boundary
  plainly: the agent acts with the user's full rights, and restricting one
  interface does not restrict the same effect through another.

### Speed and failure guidance

- **One walk per command.** The tree a press verdict ended on is filed as the
  newest snapshot under a fresh generation, so the next command's resolve
  starts from the state the press left instead of paying another tree walk
  (the gap `docs/measurements/latency.md` §5.4 named). A degraded tree files
  as degraded.
- **Failed runs suggest a next step.** The summary — prose and JSON (`next`)
  — maps the stop tag to a concrete, deterministic suggestion (naming the
  element, `--ask-stdin` for irreversible actions, `--max-steps` for budget,
  model configuration, and so on). Successes and a person's own interrupts
  suggest nothing.

### Fixed

- **Role-qualified locators keep the exact-name bonus.** `TextField "Note"`
  and `"Note"` no longer lose the exact match through the quotation marks and
  tie at 65:65 against a similarly named button; real ties and compound names
  are unchanged.

## [0.0.24] – 2026-12-17

A separate planner role, a grounding model for one-point screen answers,
password fields that stay hidden, a clipboard that comes back after mail
replies, arrow and line marks, and approvals answerable from a terminal.

### Added

- **`planner` role.** `rustdive config set --role planner …` (or
  `RUSTDIVE_PLANNER_URL/_MODEL/_KEY`) plans `do` steps on a stronger endpoint
  while classification and wording keep the small local `llm`; unset it falls
  back to `llm`. `config show` prints every configured role.
- **Grounding vision kind (`--kind ground`).** `ahmadwaqar/holo-3.1:4b-q4`
  answers one point in `[0,1000]` image space: 15/15 hits inside the element's
  AX rectangle on the fixture, 0.74–0.76 s warm (4.2–4.4 s on a new
  screenshot). `see --goal` returns a 24×24 px box around the point;
  `run --pixels` asks it when OCR read other text but names no match; numbers in
  `docs/measurements/models.md` §11.
- **Arrow and line marks.** `mark --shape rect|circle|arrow|line`; the overlay
  draws an arrow (with arrowhead and dark underlay) or a line. Spoken "umkreise
  …"/"zeig mir wo …" now carries shape and colour ("in blau", "mit Pfeil",
  "mit Linie"); "umkreise" defaults to a circle.
- **Approvals from a terminal.** Token-checked `pending` op lists open
  approval questions (soonest first, same book as the window);
  `rustdive pending [--json]` and `rustdive approve NONCE [--deny]
  [--irreversible]` answer them.
- **Configurable activation shortcut.** `hotkey` setting (default `ctrl+space`,
  `config set --hotkey`, Settings field) registered by the menu bar through
  Carbon alongside `⌥⌘D`/`⌥⌘R`; takes effect at the next menu bar start.
- **Reset memory from Settings.** The workspace Settings card has a Reset
  memory button; it clears the workspace conversation and leaves a one-shot
  marker the composer consumes, clearing session context like "vergiss alles"
  (the journal stays).
- **Mail clipboard survives.** `MailReply` saves the plain-text clipboard and
  `MailSend` restores it after the send (unless a copy was made in between); a
  clipboard holding an image or files is never overwritten — the draft is typed
  into the focused field instead.

### Fixed

- **Password fields stay hidden.** `AXSecureTextField` values are cleared at
  capture, `dump`/`text` never print them, `type --field` refuses before
  touching focus; measured on an `NSSecureTextField` fixture
  (`docs/measurements/text.md`).
- **Stale help and docs.** `--help` describes the policy file instead of "NOT
  BUILT YET"; README and `docs/parity.md` name the current models
  (`qwen3.5:4b`, `embeddinggemma-2:440m-local`); `planner.md` §7.4 records the
  rebuilt bundle and `rust-version = 1.89`.
- **Planner JSON robustness.** `{"action":"done"}` ends a plan like
  `{"done":true}`; a second object in a closing remark no longer loses the
  first.

## [0.0.23] – 2026-12-17

The composer keeps what a person takes over from, the workspace edits the
preferences, mail replies get sent, windows are named and raised, and a small
fixture suite puts a number on end-to-end success.

### Added

- **Resume after a person takes over.** A chain `do` ended with `human-input`
  stays in the composer; "weiter"/"continue" — or simply pausing for a moment —
  runs the planner again on the same goal with the steps that already landed as
  done history (`do --done STEP`…): the model sees what is done, does not repeat
  it, and the step counter continues after them. "vergiss alles" clears it.
- **Preferences in the workspace Settings view.** The page edits standing
  instructions, pace, model speed, spoken replies and proactive cards through a
  `setting` workspace command with the same value table as
  `rustdive config set`; only those five keys are accepted. Card colours set by
  voice (`hud_bg`/`hud_fg`) persist and come back on the next start.
- **Send the reply.** "sende die Antwort"/"send the reply" — and "antworte … und
  sende sie ab" as one chain — puts the reply draft this process wrote onto the
  clipboard into a focused reply field (AX-checked first, `⌘V` only when the
  paste cannot land in a search box), confirms it by reading the window again,
  and presses Send through the ranked gate. Without a draft from this process
  it only presses Send on what the person composed; text copied from elsewhere
  is never typed into an app.
- **Named windows.** "wechsle zum Fenster X"/"switch to the window X" raises
  that window of the app in front (`AXRaise`), refuses when zero or several
  titles match (naming them), and confirms the app reports it as the focused
  window before the next step runs; chains with a following shortcut.
- **Task suite.** `bench/tasks.py` + `bench/fixture.swift`: seven deterministic
  tasks on a local AppKit fixture, judged by the fixture's state file and not by
  RustDive's verdict, measured **21 of 21** over three repetitions; see
  `docs/measurements/tasks.md`.

### Fixed

- Safety wording in this file, README and `docs/parity.md`: a spoken or typed
  confirmed command is the person's decision for an unknown or irreversible
  control (the risk stays journaled); without `--confirm` nothing is pressed and
  a policy file can still refuse outright.

## [0.0.22] – 2026-12-17

A whole session: unclassified speech asks the local model what it is, German and
English are heard in their own lanes, the planner crosses apps with a gate that
asks a person, the mailbox on screen gets triaged and answered in a draft, a
policy file and two safety tiers guard screen and output — and the overlay that
draws the target ring and marks is back in Rust.

### Added

- **Intent classification for speech the router could not place**
  (`13c9dd2`). A full sentence that is neither a fast command nor a question gets
  one local-model question: is it an instruction, a question or plain talk? An
  instruction still becomes a goal for `run`/the planner — the model never picks
  an element or a risk.
- **Planner chains across apps** (`70f25a5`, `a6a9166`). `do` gained `launch` and
  `switch_app` steps and a prompt a small model can follow. A spoken command is
  the decision for an unknown control (`ba37100`): no second allow question for
  a control the person just named; the yes/no path behind `--ask-stdin` remains
  for a custom approval hook.
- **Mail triage and reply drafting on the local model** (`706d0a0`). "prüfe meine
  E-Mails" reads the mailbox on screen and recommends which message to answer
  first and what the reply should say; "antworte auf die erste E-Mail" drafts the
  reply body (same language, steered by what the person adds) and puts it on the
  clipboard. Sending is a spoken command like any other: through the gate, the
  brake and the journal, the risk recorded; without `--confirm` nothing is
  pressed.
- **Bilingual recognition, German and English in their own lanes** (`fb1413e`,
  `57b5ba2`). Both languages are heard equally by the same microphone; a command
  in either language routes without switching the input source. Live tasks just
  run while the person is still speaking.
- **Policy file and two safety tiers** (`0c4fc2a`). `policy.json` (beside
  `config.json`, or `RUSTDIVE_POLICY`) is compiled into `allow`/`ask`/`deny`
  rules over role, label and value; it can only tighten the gate, except that an
  `allow` may lift a benign unknown control to reversible. Screen text is fenced
  in `<untrusted_screen>`/`<untrusted_elements>` with closing tags defused and
  instruction-like text flagged; output is checked before it is shown or spoken
  (secret shapes redacted, risky vocabulary sent to a one-word local-model
  verdict). `RUSTDIVE_PACE=slow|normal|fast` scales the glided pointer, click,
  drag and key dwell; `RUSTDIVE_MODE=fast|balanced|accurate` scales model waits
  and step budgets.
- **A human hand on the mouse and the keyboard** (`d002659`, `28f602b`,
  `84961ba`). Clicks glide along a curve with hover and click dwell, double
  clicks carry a click count, drags curve, keys stay down long enough to be
  sampled; pixel clicks are tried before an AX action when the tree has no
  candidate. A CAPTCHA goal tolerates recognizer mishearings ("Picture",
  "Fleck"), prefers the checkbox sentence over a "Captcha" heading, filters
  tab/URL labels, and never re-clicks a solved check. The composer is
  click-through while it works.
- **Global stop and HUD toggle in the Rust menu bar** (`89e3073`). `⌥⌘D`
  toggles the brake, `⌥⌘R` toggles the composer, `⌃⌥Space` is push-to-talk and
  Esc twice within 0.6 s stops everything through a listen-only event tap.
- **Standing instructions and settings.** `config.json` carries
  `instructions` (custom instructions appended to the prompts that answer, plan,
  draft and triage — bounded, never mixed into screen data) and the settings
  `speak`, `proactive`, `pace`, `mode`. New CLI:
  `rustdive config set --instructions "…" | --pace … | --mode … | --speak … |
  --proactive …`. `pace` and `mode` now read the file when the environment is
  unset. A save that changes a model role keeps every non-role key — before,
  `to_json` dropped them.
- **Session reset.** "vergiss alles", "neue Sitzung", "reset memory", "forget
  everything" clear the composer's remembered context and start a fresh session;
  the journal is untouched.
- **Card colours by voice.** "Mach den Hintergrund blau", "change the text color
  to white", "Hintergrund blau und Text weiß" (hex too) recolour the card;
  "Farben zurücksetzen"/"reset the colors" returns to the default palette.
- **Highlighting without pressing.** `rustdive mark --pid P --goal NAME
  [--shape rect|circle] [--color blue|#rrggbb] [--seconds S]` marks where the
  ranker finds an element; spoken "zeig mir wo …", "umkreise …", "show me where
  …" does the same with no gate and no press. `target.json` gained additive
  `shape` and `color` fields.
- **The overlay is back in Rust.** The click-through status-bar window that polls
  `target.json` ten times a second and paints the blue ring around the next press
  and a filled, labelled mark (rectangle or circle, custom colour, hold then
  0.6 s fade) was dropped in the Swift-to-Rust menu bar port (`21f8330`): the
  service wrote `target.json` and nobody drew it. It now lives in
  `crates/rustdive-menubar/src/overlay.rs`, joins every space, ignores the
  mouse and repaints only when the target or its fade changed.
- **Whole-desktop perception.** `rustdive stream --desktop` captures the main
  display and runs the same OCR + 16×16 grid change stream over every visible
  window; questions in the composer read the whole desktop first and fall back to
  the front window.

### Fixed

- Model-role saves no longer drop non-role settings (`speak`, `proactive`,
  `pace`, `mode`, `instructions`) from `config.json`.
- The target ring and marks are visible again (see above).

## [0.0.21] – 2026-12-17

A silent live session: the composer listens, acts, streams text — and reads nothing into the microphone.

### Added

- **Full-duplex live session in the composer.** The microphone stays open while
  work runs. A new sentence during work ends the step in flight (`stop --once`)
  and runs next; a typed line during work steers the same way. When a voice is
  enabled (`RUSTDIVE_SPEAK=asked|always`), talking over it stops it at once
  (barge-in), and what the recognizer hears from the assistant's own speakers is
  matched word-for-word against the text being read (`hud::is_echo`) and
  dropped, including the tail that finalizes up to 4 s after the voice stopped.
- **Silent by default.** `intent::VoiceMode::Never` is the default: answers,
  results and recommendations stay text on the card; nothing is spoken, so the
  recognizer never hears the assistant. `RUSTDIVE_SPEAK=asked|always` (or
  `"speak"` in `config.json`) enables the local voice again — `asked` answers
  questions aloud but keeps actions silent, `always` reads every result;
  `VoiceMode::Never` and `Always` behave as before.
- **Interruptible voice** (when enabled). `voice::stop_speaking()` bumps an
  epoch and ends the playing process (`afplay`, fallback `say` via
  `say::run_watched`); a sentence whose epoch moved on is dropped before its
  first sound, and an interrupted sentence is a normal end, never a retried
  failure.
- **Streamed planner trace.** `rustdive do --json` (up to 8 steps) is read line
  by line: every landed step is sent as `Msg::Progress` and appears in the
  card's trace while the plan is still working, instead of only at the end.
- **Natural imperatives reach the planner.** The router's verb list grew with
  the words people actually say ("prüfe", "lies", "antworte", "entwirf",
  "erstelle", "sende", "check", "reply", "draft", "send", "search", "create" …)
  so an unhandled instruction goes to `run`/`do` instead of falling to prose or
  silence. "lies das vor" is checked before the verb list and stays a read-back.
- **A recommendation after a silence.** About 2.4 s after a task, if the
  screen in front reads like an email or thread (`intent::looks_like_email`),
  the composer asks the model for one short suggestion in the language of the
  screen and shows it on the card as a small popup
  (`intent::Proactive::Card` default; `voice` speaks it, `off` disables).
  Offered once per task, never while a sentence is forming.
- **Read-back without a model.** "lies das vor", "lies es vor", "read it
  aloud", "what did you do" (`intent::readback_request`) read the last result
  aloud. Questions now carry the last result as context ("was empfiehlst du?").
- **Acknowledgement filter.** Whole-sentence fillers ("okay", "danke", "alles
  klar", "thank you") route to `Empty`: no model call, no answer.
- **Plain talk stays silent.** A sentence that is neither a fast command, nor an
  imperative for `run`, nor a question, nor an explicit ask ("erzähl …",
  "erkläre …", "tell me …") routes to `Empty` instead of falling through to the
  chat model — the assistant no longer answers passing remarks ("… ob das Sinn
  macht …" got "I cannot process that request." spoken back). Recognizer
  fragments like "Drücke" are ignored the same way.
- **Writing requests draft instead of typing the instruction.** "Schreibe jetzt
  ein Gedicht in den Notizen von Shakespeare", "schreib eine E-Mail an Max" name
  content to generate: `Step::Draft` calls `llm::draft_text` (chat model or Apple
  on-device, content only, same language) and types the result into the app in
  front, line by line with real Return keys, through the same service path as
  `type`. Literal `schreib Hallo`, `tippe …` and `type …` stay literal; a draft
  is never an early plan.
- **Silence commands.** "sei still", "be quiet", "stop talking", "nicht
  vorlesen" end the voice and the step in flight.

### Changed

- The default speech policy is text only; the card holds a silent result or
  answer for ~5.5 s and folds back to the orb.
- The listener is still never stopped for work (or speech when enabled); only an
  explicit pause (orb click / Esc / collapse) closes the microphone.

## [0.0.20] – 2026-12-17

Acts while you are still speaking, speaks with natural local voices, sees
picture-only changes, and lets the model plan open-ended goals from the orb.

### Added

- **Live execution while speaking.** The composer no longer waits for the
  sentence to end: a partial transcript that stays stable for 240 ms and names
  a complete fast command (shortcut, scroll, app launch) runs immediately,
  without closing the microphone. If the sentence keeps growing, only the newly
  added steps run (chains extend live); when the final result arrives, steps
  that already ran are not repeated — identical finals just show the earlier
  outcome. Answer-while-listening remains a spoken sentence.
- **Natural local voices.** `rustdive::voice` runs a persistent TTS worker
  (`scripts/voice_worker.py`) against engines already installed on the machine:
  Supertonic 3 (ONNX, German + English, ~0.8–1.1 s warm) and Kokoro-82M
  (`af_heart`, English, ~0.25 s warm). English uses Kokoro when present,
  German uses Supertonic; anything missing falls back to the system `say`
  voice, never silence. Workers are pre-warmed by the HUD so the first answer
  does not pay the load. `RUSTDIVE_TTS=off|say|supertonic|kokoro` and
  `RUSTDIVE_TTS_VOICE` override.
- **Faster end of speech.** The recognizer's silence window dropped from 1.4 s
  to 0.65 s (final grace 2.5 s) — the sentence closes ~0.75 s sooner, and the
  early-execution path acts before it closes.
- **Answers race the models.** `llm::answer_with` starts the chat model and
  Apple's on-device model at the same instant: the chat model wins if it answers
  within 1.4 s, otherwise Apple's answer (about 1.3 s) is used the moment its
  window passes — a slow endpoint costs 1.4 s, never 6 s. The same race powers
  `llm::draft_post`.
- **Deeper planning in the orb.** When the router and the single-step ranker
  cannot complete a goal, the HUD runs `rustdive do` (LLM planner through the
  same gate, brake and journal, up to 5 steps) and shows the plan trace on the
  card.
- **Post drafting on LinkedIn and X.** "Schreib einen LinkedIn-Beitrag: …",
  "Verfasse einen Post auf X über …", "write a LinkedIn post about …" open the
  platform's composer in the browser and fill it with the dictated text or an
  LLM draft (≤600 chars, matching the topic language). Nothing is posted
  automatically — the person reviews and presses the platform's own button.
- **Visual changes without text.** `Capture::grid16()` renders a 16×16
  luminance grid via CoreGraphics (no PNG, no model); `rustdive stream` compares
  grids (mean absolute difference ≥ 1.2 of 255) and emits frames that changed
  only visually with `"visual": true`, `"visual_diff"`, and empty
  added/removed. `see` stays the on-demand deep look.
- **Fast launch path.** App launches skip `wait_for_front` when no step
  follows, app resolution is cached, and the front-wait sleeps dropped from
  160/120/50 ms to 70/50/20 ms.

### Changed

- `rustdive say` now uses the natural local voices when available.
- The composer's help answer mentions live acting, planning and post drafts.

### Fixed

- Stream no longer misses chart redraws, swapped images or colour-only layout
  changes: the text hash alone had ignored them.



### Added

- **Spoken commands act first, answer only when asked.** A new router
  (`rustdive::intent`) maps German and English sentences to steps in
  microseconds: app launches with localized names ("Starte Notizen" →
  `Notes`), macOS shortcuts (`cmd+t`, `cmd+w`, `cmd+z`, `cmd+q`, `cmd+s`,
  `ctrl+cmd+f`, `cmd+[`/`cmd+]`, arrow/navigation keys), wheel scroll, typing,
  single keys, `run`'s ranker and gate for everything else, and chains split on
  "und"/"dann" ("Öffne Safari und mach einen neuen Tab"). Unrecognised
  imperative sentences go to `run`, never to the chat model's prose. The
  composer's stop/help/action results show a step trace on the card.
- **Service ops for spoken depth:** `scroll` (same brake/frontmost/window
  refusals and journaling as the CLI) and modifier chords in the `type` key op
  (`cmd+w`, `cmd+shift+z`, `ctrl+cmd+f`); `rustdive-mac/src/input.rs` gained
  `chord()`/`press_chord()` with a keycode table and unit tests.
- **Live visual stream:** `rustdive stream` (`crates/rustdive-cli/src/stream.rs`)
  captures the front window, OCRs it, hashes text + dimensions and emits one
  JSON line per change (`--once`, `--seconds`, `--hz`, `--json`). No frame goes
  to a model, nothing leaves the machine. The composer reads one snapshot as
  screen context for questions about what is on screen.
- **Proactive suggestion chips** in the composer, chosen by the app in front
  (browser, notes, mail, text editors, calendar, generic) and refreshed twice a
  second; a tap sends the same phrase a spoken sentence takes. The card stays
  with the answer and its chips for a few seconds after the voice ends, then
  folds back to the orb.
- **`ready` event end to end:** the speech helper's "microphone attached" line
  becomes `{"event":"ready"}` on `listen --json`; the composer shows
  "Starting…" until it arrives and "Listening" only once the recognizer is
  recording, so early words are not lost to a cold recognizer.
- **Voice selection:** `say::command` picks the most natural installed voice
  for the language of the text (premium/enhanced/Siri, then curated names:
  Anna for German, Samantha for English here; `RUSTDIVE_VOICE` overrides) and
  `say::run` retries without `-v` if the chosen voice is refused.
- **Composer UI rewritten:** layered orb (three gradients, per-state motion for
  starting/listening/working/speaking/idle, reduced-motion support), service
  offline indicator, springy glass card, scrollable answers, suggestion chips,
  trace lines, and the page reports its needed height (`{op:"fit", h}`) so the
  panel grows and shrinks with the content (188–460 px) instead of clipping.

- **`rustdive hud`** — the floating composer (`rustdive-ui --hud`): an orb at the
  top centre of the screen in the product's rust hexagon, floating above other
  windows without taking their focus. It listens from the first second; the
  moment a sentence starts the window unfolds around the orb into a glass card
  with the live transcript, then the answer, and the system voice reads it
  aloud while the microphone is closed. Questions go to the chat model or
  Apple's on-device model, actions go through `run` (gate, brake, journal),
  "open Safari" resolves an installed app through NSWorkspace and opens it
  (journaled), "help" answers without a model, "stop" ends the step in flight.
  Text input through the same card: the panel activates for typing only while
  the field is open and hands focus back to the previous app on send. One
  composer at a time (lock file); single instance.
- **`packaging/RustDive.entitlements`** — `com.apple.security.device.audio-input`
  and `com.apple.security.personal-information.speech-recognition`, applied to
  every binary at signing. Without them the hardened runtime build was denied
  the microphone silently: `tccd` logged "requires entitlement
  com.apple.security.device.audio-input but it is missing" and never showed a
  dialog.
- **Live microphone recognition in the Rust speech helper**
  (`rustdive-speaking`): `AVAudioEngine` input tap feeding an
  `SFSpeechAudioBufferRecognitionRequest`; partial results are emitted while
  the sentence is spoken, the sentence ends after 0.65 s without a new partial,
  and `endAudio` collects the final result. The speech permission is requested
  by the helper itself when the system has not asked yet (`requestAuthorization:`
  plus polling) instead of failing with "notDetermined".

### Fixed

- **Spoken sentences did nothing because they were answered as prose.** Natural
  commands ("Mach das Fenster zu", "Starte Notizen" truncated to "Starte",
  "Was für dich mach einfach weiter") hit `wants_action`'s narrow verb list or
  failed app lookup, fell through to the chat model and were "confirmed" by an
  answer while nothing was pressed. The router above now names steps locally;
  a failed app launch falls back to `run`; only real questions reach the model.
- **The composer hung in "Working" for half a minute on a stalled chat
  endpoint.** `llm::answer_with` now connects and reads with a 6 s timeout
  before falling through to Apple's on-device model (`/usr/bin/fm`, ~1.3 s), so
  a busy or asleep endpoint costs a pause, not 30 s.
- **Stale events of a replaced listener could reach the card.** Partial/ready
  events are now filtered by listener serial like finals; a new sentence clears
  the old answer and trace before it runs.
- **The speech helper never worked in the Rust-only build.** Three separate
  faults: `NSDefaultRunLoopMode` was declared as a function although it is an
  exported NSString constant — the run loop jumped into data and died with
  SIGBUS; the Speech framework was not linked, so `SFSpeechRecognizer` was
  never registered and every call on the null class answered zero (speech
  permission read as "notDetermined" forever and no dialog ever appeared);
  and the hand-built Objective-C blocks lacked `BLOCK_IS_GLOBAL` and the
  `_NSConcreteGlobalBlock` class object, so `recognitionTaskWithRequest:` died
  in `objc_retain` at address 0x20. `rustdive speech --file` now returns the
  transcript.
- **`rustdive listen` sent its request without the session token**, so a
  service that enforces the token answered `unauthorized`. The streaming
  request now carries the same capability token as every other op.
- **`llm::answer`'s system prompt now tells the model what RustDive is** — a
  local assistant that can press, type, read the screen, open apps and answer
  questions — so "what can you do" is not answered with "I have no access to
  your Mac".

## [0.0.19] – 2026-12-17

A MacBook without a server is enough, and a small local model that thinks first
now answers instead of going silent.

### Fixed

- **Reasoning is switched off for Ollama too, not only llama.cpp.** The chat
  and caption requests carried `chat_template_kwargs.enable_thinking=false`,
  which llama.cpp honours and Ollama's `/v1` surface ignores: measured on
  Ollama 0.40 with `qwen3:1.7b`, `content` came back empty and the answer sat in
  `reasoning`. Both requests now also send `reasoning_effort="none"`; a reply
  with an empty `content` is reported as no text instead of being handed on as
  an empty answer.
- **Apple's on-device model now answers label expansion when no chat role is
  configured.** `expand_with` asks the configured chat model first and falls
  through to `/usr/bin/fm` when there is none or it cannot be reached — the
  same path `answer_with` already took. Measured on the M4: 1.5 s for three
  labels, 2.7 s for `qwen3:1.7b` through Ollama (which returns `["öffnen",
  "open", "window"]` for "mach das Fenster zu"). With neither present, a miss
  still costs nothing.

### Added

- **The MacBook-without-Spark setup is documented and measured** (README, "No
  Spark? A MacBook is enough"): Apple Intelligence on device is a
  language-and-image model with no action surface — it answers and suggests
  words, never clicks; `qwen3:1.7b` (1.4 GB) covers the `llm` role;
  `qwen3-vl:2b-instruct` (1.9 GB) or a GUI-agent specialist (MAI-UI 2B,
  UI-TARS-1.5-7B, GUI-Owl on Ollama) covers the optional `vision` role. Do not
  use the plain `qwen3-vl:2b` tag: it is the thinking variant and on Ollama
  0.40 neither `think:false` nor `reasoning_effort=none` stopped it — measured
  against a live window: 69.5 s of reasoning, 2048 tokens, empty `content`,
  "no array in the answer". The `-instruct` tag is the non-thinking variant.

## [0.0.18] – 2026-12-17

### Fixed

- **A question in the Chat view can be sent without an app selected.** The page
  refused to submit without a pid in the app picker, and the host dropped a
  `plan` with pid 0 — but a question needs no target. With only the window
  open, `apps` returns just the tool's own window, which the page filters out,
  so the picker stayed empty and Ask did nothing. The picker requirement is
  gone for questions (an action still needs an app and says so), the Plan tab
  no longer steals the view on submit, and a live click-through in the
  installed 0.0.17 window found the bug.

## [0.0.17] – 2026-12-17

### Fixed

- **A question no longer fails when the configured chat model is down.**
  `llm::answer` used to return the model's connection error instead of falling
  through to Apple's on-device model, so a chat role pointing at an unreachable
  endpoint turned every question into an error. `answer_with` now treats an
  unreachable model as no answer and asks Apple's model next; a test with a
  dead endpoint proves the fallback against the real `/usr/bin/fm`.

## [0.0.16] – 2026-12-17

The window answers questions, speaks, and takes a goal from another device.

### Added

- **A question in the window is answered, not planned.** `chat::wants_action`
  decides: an action becomes a dry plan as before; anything else is a question
  and goes to the configured chat role — or, when none is set, to Apple's
  on-device model through the system `fm` tool (macOS 26+, no endpoint, no
  key, no network; 1.6 s end to end on the M4 test machine). A leading question
  word (`wie`, `was`, `warum`, `how`, `what`, …) wins over an action verb
  inside the sentence: "Wie öffne ich ein Fenster?" was classified as an action
  before and is a question now.

- **`rustdive say TEXT`** — speaks a sentence with the system voice. It only
  talks: no model, no network, presses nothing.

- **`rustdive relay --bind ADDR:PORT --pid P`** — a goal from another device:
  `POST /goal` with `Authorization: Bearer <token>` (the session token by
  default), body the sentence or `{"goal": "..."}`; 202 queues it. The goal
  runs through the same brake, gate and journal as a typed one, on its own
  thread. Auth uses the same constant-time compare as the socket.

### Changed

- The release checklist needs no Swift, and `package.sh` removes a second
  bundle only when installing into `~/Applications` or `/Applications` — a
  staging build (`release.sh`) can no longer delete the installed app.
- Help text and readme match the tree (the menu bar is Rust and shipped, the
  pixel path is built, measurement notes no longer name a third-party test
  window).

### Not measured

The relay end to end over a tailnet from a phone; `say` with non-default voices.

## [0.0.15] – 2026-12-16

No Swift left in the bundle, a window that can be worked in, and an approval that
is a decision with an owner rather than a button. The icon is the hexagon family
again, drawn with an octagram in it.

### Changed

- **The last Swift is gone.** The speech helper, the menu bar and the icon
  generator are Rust: `rustdive-speaking` (Objective-C runtime against Speech and
  AVFoundation), `rustdive-menubar` (Carbon hotkeys, the status item) and
  `rustdive-icon` (PNG and `.icns` written by hand). `scripts/package.sh` builds
  six binaries and needs no `swiftc`; `scripts/make-icon.swift`,
  `packaging/menubar/RustDiveBar.swift` and `packaging/speech/rustdive-speech.swift`
  are deleted. A build toolchain that only one machine has is a build that only
  one machine can reproduce.

- **The icon is the hexagon family.** Eight small hexagons, point outwards, on a
  rust ring, with a second ring turned by half a step in deep rust behind them;
  the chips' outer vertices are the eight points of an octagram and their gaps are
  its notches. Below 64 px the chips grow until they fuse into one octagram with a
  star-shaped hole, because eight separate chips at 16 px are a cog — that was
  rendered and looked at, not assumed.

  The container was wrong and is fixed: `icp6` was the stray `icon_48x48.png`,
  `icp5`/`ic08`/`ic09` were each written twice, `ic11..ic14` never — so four
  representations were missing. Now ten entries, ten distinct types, each PNG at
  its own pixel size, and the same bytes go into `RustDive.iconset/`.
  **6,911,005 → 130,011 bytes** (53×, and 17 % above the old Swift file) after row
  filters and a real fixed-Huffman deflate replaced stored blocks. PNG carries
  straight alpha now; the old encoder wrote premultiplied values, which darkened
  every rim pixel. Deterministic: two runs, same `sha256`
  (`37edab5a7618ef5f…`), checked against `shasum -a 256` and by `cmp`.

- **The menu bar's status mark is the hexagon grid again** — outline while the
  service is ready, filled while it works. The exception states keep their own
  badges: a paused or broken tool must not look like a busier version of a working
  one, and a hexagon has no pause, no slash and no arrow.

- **A keystroke needs `--confirm`.** `type` refuses without it, in all three forms.
  Typing cannot be undone, and the flag a press has had all along was missing on
  the one command that changes a document.

- **Revalidation reads the actions as an eighth attribute.** The same rectangle
  with a different set of actions is a different thing to do there; a cache that
  ignored it could press "Öffnen" where it had resolved "Umbenennen". The order is
  not identity, the set is.

- **The gate speaks four languages now** for destructive words (French and Spanish
  added: `supprimer`, `envoyer`, `eliminar`, `papelera`, …), and **generic action
  names no longer count as words**: `AXConfirm` does not mean the label says
  "confirm" — it is how some fields submit. Destructive custom actions such as
  `AXDelete` still contribute their tokens.

### Added

- **The window is a workspace, not a dashboard.** Six views: **Chat** (a sentence
  is classified as a question or an action; questions are answered by the local
  model, actions become a dry plan), **Plan** (the steps, the element each would
  touch, the risk and the decision), **Approvals**, **History** (the journal as it
  is written), **Settings** (model roles with their source), **Permissions**
  (onboarding for both rights, with the state and the button that asks). Nothing
  in it is a second safety path: a goal still goes through `run --confirm`, and
  the brake in the panel is the brake the hotkey sets.

- **A session token on every request.** 32 bytes from `/dev/urandom`, written
  0600 into a 0700 directory, compared in constant time (**1.7–3.4 ns**), checked
  before the brake, before `listen` and before every operation — including `stop`.
  An admission check costs **6.2–13.5 ns**; the client's read of the token file
  **9.2–13.6 µs**. Until now, any process running as the same user could press
  through the socket.

- **Approvals are decisions with an owner, a scope and an expiry.** A nonce is
  bound to the exact `(pid, node id, risk, decision)` it was asked for, is
  single use (spending is a `remove` under the mutex), expires after **120 s**
  (purged on every touch), and refuses an unknown, expired, replayed or
  wrong-target nonce — with `unknown` and `expired` deliberately one answer, since
  saying which would reveal whether a nonce ever existed.

  What it may lift is one rule, `Decision::liftable()`, read by the press path and
  the chain alike: `Preview` (irreversible) needs `confirm_irreversible: true` in
  its own field, and **`Ask` is never liftable** — an element nobody can describe
  cannot be approved, only waved through, and an approval that means "stop asking"
  is not an approval of an action. Every step is journalled in five states
  (`requested`, `allowed`, `denied`, `revoked`, `used`) with the risk, the decision
  and a 12-hex hash of the token for the run — never the token, never a window
  title.

- **`rustdive scroll` and `rustdive drag`** — the two events that are not a press,
  for what has no node: a list that has to be scrolled before a row exists, a
  scrollbar, an icon, a canvas. Both go through the same three refusals as a click,
  in the same order (brake, app in front, a point inside a window that can be
  named), both need `--confirm`, and both are journalled whether they posted or
  were refused — "nobody tried" and "it was refused" are different answers
  afterwards. Points are in points, the same space every rectangle here uses.
  Proven live on this machine: a scroll in the frontmost window (`sent=true`,
  journal `event=scroll at=756,508 dx=0 dy=-3`), a drag (`sent=true`), and the
  refusals either side of them (`not_frontmost`, `outside_window`, `no_window`,
  and the missing `--confirm`). Covered by the same Accessibility grant — no Input
  Monitoring, because input is posted and never observed.

- **One rights report, in `doctor` and `trust`.** Accessibility (the tree and every
  event, scroll and drag included), Screen Recording (pixels, and the second look
  that proves a pixel click landed), Microphone, Speech Recognition — each with
  what it is for and its state — plus the absences, named: no Automation or
  AppleEvents, no Full Disk Access, no Input Monitoring.

- **`docs/measurements/approvals.md`** — the token and approval numbers above, the
  journal vocabulary, the scroll/drag refusal table, the `stat` proof of 0600/0700,
  and seven items under "not measured".

### Fixed

- **One window, one installation.** A second window used to be possible — from
  the Dock, from a script, from a terminal — and two windows are two polls against
  one service and two journal tails with no way to tell which one the person is
  looking at. The window now takes an exclusive lock on
  `~/Library/Application Support/rustdive/window.lock` and the second instance
  says so and exits 0; the lock is released by the kernel, so a crash cannot leave
  a door shut. The build does the other half: if a second `RustDive.app` sits in
  the other conventional place (`/Applications` next to `~/Applications`), it is
  removed and named, because two bundles are two identities, two permission
  grants and two services, and nothing inside an app can see its twin.

- **The state parser's test caught up with the eighth slot.** `AXActions` went into
  `STATE_ATTRS` and `state_from`, and the fixture still handed seven values, so
  `cargo test` was red on the tree this release was cut from. The fixture is eight
  wide, the comment no longer says "all seven", and a new test says that a changed
  action set is a different element.

- **An approval that cannot be written to the journal is withdrawn** and the
  request refused: a decision without a record is not a decision.

### Not measured

Where the icon's 16 px reading stops being a star (it is a scalloped ring, and the
doc says so); an approval answered by anything but the window — a person at a
terminal cannot answer one, which is a reachability gap and is named in
`approvals.md` §10 rather than papered over; `drag` against a real drag target.

## [0.0.14] – 2026-12-16

The gaps that were still open are closed: a press costs one walk instead of three,
a model can plan a short task, the screen can be read where the tree has nothing,
and a person can talk over the machine while it works. Six measurement documents
come with it, and every number below is from this machine.

### Changed

- **A press no longer pays for a walk it has already made.** A goal used to cost
  three tree reads: one to resolve, one to find the element again in `press`, and
  one for the verdict. `capture` and `resolve` now hand out a generation, `press`
  accepts it, and the press validates its element against one node revalidation —
  four attribute reads in one round trip, about a millisecond — instead of a full
  walk. Measured on a 1377-node page window, same pair: press with generation
  **144.7 ms** against **255.6 ms** without; the walk it skipped was 124.8 ms.
  Finder, 639 nodes: press p50 **598.4 → 322.8 ms**, clicks per minute **100.3 →
  185.9**. End to end the WebKit window comes in at **135–154 ms** (target was
  200), the Finder green fixture at **483–529 ms** (target was 800).

  The generation is a hint, never a licence: if the element no longer answers with
  the role, label and frame it was resolved with, the cache is dropped and the
  element is looked up again before anything is pressed. A stale cache may cost
  time; it may not press something else.

- **The click fallback stops buying a second verdict.** When `AXPress` is swallowed
  — Finder does that for a column sort — a click follows, and that click used to be
  judged against a full read of its own. It now stands on the tree the first verdict
  last read, which is the state the press left. That is also a correctness fix: a
  click that only repeated the press's effect could read as its own.

  A press + fallback + verdict is bounded by **700 ms** from the start of the
  action, and the bound can cut only the fallback, never the verdict. A cut red is
  reported as **"unproven — the retry was cut by the ceiling"**, not as a silent
  no-op, and `rate` counts it apart. On the sort-column fixture: spent **1641.9 →
  726.8 ms**, end to end **2372.7 → 1536.2 ms** at 730–880 ms per read; on a quiet
  machine **530.4 → 519.4 ms** with no cut at all. Where a read costs ~450 ms the
  Finder target still misses, and the honest reason is in the doc: the verdict's
  read is a plain capture and is not filed as a snapshot, so no command can start
  from the tree its predecessor ended on.

- **The ranker reads the names macOS actually uses.** `label` alone named 5 of 918
  Finder elements, because a row's name lives in `value`. Sources are now label,
  value, identifier and subrole (weights 40 / 35 / 30 / 20, five apart so the order
  is total), and `plan::name_of` is the one place all three paths use — `clean_label`,
  `embed_text` and the ranking. Finder: **5 → 608** nameable elements, Safari
  269 → 399, TextEdit 3 → 6. A name that *is* the goal beats one that contains it,
  so `f1.txt` is not a search for `txt` across 291 rows. Nothing was demoted: over
  273 goals, zero candidates ended with fewer points.

- **A tie refuses instead of picking one.** With values in the pool, a window of
  1200 files answers a goal for a file it does not hold with 291 rows at identical
  score. `task::outcome` returns `One`, `Shared` or `Missed` for every caller —
  `run`, `task`, `do` and the service path — and a shared best score names what it
  saw and presses nothing. One element delivered twice is not a tie (role, label,
  value, identifier and rectangle decide it), and two elements with one name are
  reported as exactly that, not as the same string twice.

- **One writer on the journal, and the file is the authority.** The service loaded
  the chain once at startup and the CLI numbered its own, so two writers forked one
  file — measured on this machine: entry 164 carried sequence number 116. An append
  now takes an exclusive lock, re-reads the file under it, and continues from that
  sequence and head; a writer with a stale head adopts the file instead of forking
  it, and a lock that cannot be taken is a failed append, not an unlocked one. A
  file that has already forked is set aside at service start as
  `journal.broken-<epoch>` — evidence, never rewritten, because re-hashing would
  produce a chain that merely claims to be the old one. Cost: **192 µs** per append
  into an empty file, **8.3 ms** at 5000 entries.

- **`rust-version` is 1.89.** `File::try_lock` needs it; the manifest had claimed
  1.85 while the code already needed 1.88. The bump surfaced 18 `collapsible_if`
  and `is_multiple_of` findings across six files that predate this round — all
  fixed, because a warning budget nobody enforces is not a budget.

### Added

- **`rustdive rate --pid P GOAL`** — clicks per minute, the number nobody had. Per
  stage p50/p95/max for resolve, press, act and verdict, both "press only" and
  "press + verified", with `--cold` as the control that drops the generation and
  `--no-act` as the resolve-only control.

- **`rustdive do --pid P GOAL`** — the planner. Observe, ask the local chat model
  for one step, rank it, gate it, act, verify, repeat. Six steps by default, twelve
  at most; a refusal ends the loop instead of retrying a wording, and the model
  proposes goals, never node ids and never a risk verdict. Own work per step
  measured at **55–70 ms**; the round trip to a 35B on a DGX Spark over a tailnet
  is **902 ms** median, which is where the time goes and why the doc says so.

- **The pixel path.** `rustdive see` and `run --pixels`: a window is captured
  through `CGWindowListCreateImage` (**85.1 ms** for a 1512×949 pt window, 770 KB
  PNG) and read by the system's own recogniser, **55–101 ms per megapixel**, 227 ms
  for 79 lines — no model, no download, real rectangles. A click lands on a
  rectangle's centre. A press over pixels is green only when the window's words
  changed; unchanged text and no text both read **unverified**, never green.

  The vision role is the second opinion for what OCR cannot name: `--kind caption`
  for a vision-language model, `--kind embed` for a multimodal embedder. Both were
  measured, and the negative result is recorded: one image through
  `embeddinggemma-2:440m` costs **534 ms**, shrinking the crop does not make it
  cheaper (the encoder emits ~280 vision tokens whatever the size), and ranking 52
  OCR regions by crop scored 5/8 against 6/8 for their text at 230–300× the cost.
  A model is not the first stage; OCR is.

- **`rustdive text`** — what the window says, one line per readable thing, with
  `--focus` for the element that takes the next keystroke. 156 ms for a 721-item
  page, 2.3 s for a Finder window at the 3000-node cap.

- **`rustdive type --field NAME --text TEXT --verify`** — name the field, focus it
  (`AXFocused` write, then `AXPress`, then a click, each confirmed before a
  keystroke is posted), type, and read the value back. The read-back repeats for up
  to 200 ms because posting is not delivering: one read at 1 ms reported `"" → ""`
  for text that was in the field a moment later.

  Two defects the measuring found: a node's `focused` flag can lie about the
  keyboard (the web view claimed focus while the address bar had it, and three runs
  typed into the address bar), and the Finder search field publishes no
  `AXPlaceholderValue` at all. Both are now answered by asking the app which
  element holds the focus, and by reading `subrole` — `search` resolves the Finder
  field through the platform's own word for it.

- **Barge-in.** `rustdive stop --once` ends the step in flight without latching the
  brake: a timestamp in its own file, dead after five seconds, refused by
  `StopReason::from_tag` so it can never be latched by accident. Measured abort at
  **p50 291 ms, max 496 ms** — the rest of the step in flight, since one step on
  that fixture is 388 ms. `listen --follow --interrupt` sends it from a sentence.

- **The human wins.** Any keystroke or mouse movement within 1500 ms stands the
  chain back, checked before every step, before the press and between the pieces of
  the postcondition wait. One `CGEventSourceSecondsSinceLastEventType` call,
  **0.08 µs**, no event tap, no permission. The event that started the command is
  not an intervention — an event older than the chain itself is ignored.

- **`rustdive mark --pid P --label "…"`** — a highlighted rectangle with a label,
  held for a few seconds and faded. It points at something and presses nothing: no
  gate, no `Kind::Act`. The overlay that already drew the ring draws this too.

- **`docs/parity.md`** — the ledger: one line per capability that sets the bar,
  what this tool does, the number behind it and which document it came from,
  including the four axes where the other shape is better and the platforms that
  are not there (Linux, Windows, notarisation).

### Fixed

- **A pixel click now asks whether its app is still in front**, and asks it
  immediately before posting. Between the capture and the click sit 85–227 ms of
  OCR (more with a vision role) — long enough for a notification banner. The check
  costs **160 µs**, and "cannot tell" counts as "not in front".
- **A second look answers only about the same window.** The verdict compared text
  from "the front window of that app, now", so a click that opened a document
  window — or a person switching — produced added and removed lines and read
  **green** from another window's words. A different window is now its own signal
  that decides nothing, and the two sets are not printed side by side, because they
  are not comparable.
- **The tree cannot make a pixel press green.** A pixel click on an app that has a
  tree but no candidate used to turn green through `focus_changed` — "the tree
  moved". A press is now judged by the channel that owns it; the tree is printed as
  context and decides nothing.
- **`press --pid P ID --confirm` no longer lifts the gate for an unknown element.**
  It refused `Irreversible` and pressed `Unknown`, while `run`, `task`, `do` and the
  socket all refuse both with the same sentence: a switch on the command line is not
  an answer to a question that goes to the human.
- **Two enabled menu items with one title refuse** instead of pressing whichever
  comes first in bar order — the case that silently runs a document-scope command
  in window scope. The advice names `rustdive press --pid P ID` because a longer
  name cannot separate two identical titles.
- **`do` gets the barge-in rule `task` has**, at four sites rather than three: the
  model round trip sits between two of them, and a `stop --once` that arrives in
  those 902 ms was previously never seen. An interrupted step reports the round trip
  it already paid for instead of looking cheap.
- **`type --field` asks the brake before the focus too**, not only before the
  keystrokes: after a stop, nothing moves — including the keyboard focus.
- **`--yield-ms 400` with a space** is accepted next to `--yield-ms=400`; a bare
  number is still a goal.
- **A `run` over the service no longer sends a press without the generation** it
  was resolved from, and prints `Tree`, `Verify` and `Retry` lines so the stages
  can be read instead of guessed.

### Not measured

A press on a game or canvas end to end; a press on an app with no accessibility
tree at all; the caption mode with a vision-language model actually installed;
where between 200 and 471 ms per read the Finder fallback crosses 800 ms; the
six-step planner against a local model rather than the Spark. Each measurement
document ends with its own list, and none of it is rounded into a claim.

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
  the target app is in front, and the same postcondition decides. Measured on a
  link in a WebKit app: red → "Intent changed · exact changed" in 455 ms.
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
