# Parity gaps — working list

Open items from the gap review on 2026-12-17, in working order. Each item names
what is missing, the evidence, and the next step. Checked when the change is in
the tree, tested, and documented. Notarisation is out of scope until the owner
has a paid Developer ID membership.

## A. Perception and computer-use quality

- [x] **A1 — No video/motion understanding.** Done 2026-12-17; tightened
      2026-12-18: on a visual-only change `stream` / `stream --desktop` hand one
      keyframe to an explicit `caption` role on a worker thread and emit a
      separate `scene` line (one in flight, at most one per 8 s, no per-run cap).
      Captioning is off by default and separate from `vision`; a grounding
      `vision` role never answers scene sentences. Measured on an animated
      textless canvas: 6.1 s with Holo-3.1 (`pixels.md` §8.4), then **0.67–3.25 s**
      with local `qwen3.5:4b` and three scenes in 22 s (`pixels.md` §8.5).
      Textless shapes still need `ground` in `run --pixels`. The workspace live
      panel now runs the pixel stream (`stream --json`) and accepts visual/scene
      rows; the composer includes up to three recent scene sentences (90 s) in
      question context, fenced with OCR text.
- [x] **A2 — Pixel grounding instead of caption.** Done 2026-12-17; now the
      default vision kind (2026-12-18):
      `ahmadwaqar/holo-3.1:4b-q4` behind `--kind ground` (`see.rs`,
      `config.rs`) answers one point in `[0,1000]`: **15/15** hits inside the
      element's AX rectangle on the fixture, **0.74–0.76 s** warm (4.2–4.4 s
      on a new screenshot), numbers in `docs/measurements/models.md` §11.
      `see --goal` returns a 24×24 px box around the point; `run --pixels`
      asks a ground model also when OCR read other text, caption/embed stay
      limited to windows where OCR read nothing.
- [x] **A3 — Missing numbers.** Done 2026-12-17: `bench/canvas_fixture.swift`
      gives a textless canvas and an AX-hidden mode. Canvas press **1483 ms**
      end to end (ground 784 ms, click 108 ms, oracle 3/3, verdict `unverified`
      because no text compares); app with no AX elements (**1 node, 0
      windows**) **1500 ms**, oracle 3/3; `stream --desktop` **3.9 Hz** held over
      three 6 s runs at `--hz 10` (24 frames / 6.1 s). Numbers in `pixels.md`
      §8.1–8.3.

## B. Speech and controls

- [x] **B1 — "Acts while you are still talking".** Done 2026-12-17 (verified
      in the tree; shipped in 0.0.20): the speech helper streams partials while
      `TURN_SILENCE_S = 0.8 s` closes the final (1.5 s grace if no final arrives); the
      composer runs `intent::early_plan` after a partial is stable for 100 ms,
      restricted to fast no-payload steps (keyboard shortcut, scroll, app launch,
      open URL, focus window, show overlay), extends a
      growing chain once without re-running steps (`steps_after`), and a
      stop/steer sentence still wins (`hud.rs:1823`, `intent.rs:2390`, test
      `early_plans_are_only_fast_steps_and_extend_cleanly`; README).
- [x] **B2 — Configurable activation shortcut.** Done 2026-12-17: `hotkey`
      setting (default `ctrl+space`, canonical `ctrl/opt/shift/cmd+key`,
      `config set --hotkey`, Settings field) registered by the menu bar through
      Carbon alongside `⌥⌘D`/`⌥⌘R`; takes effect at the next menu bar start.
- [x] **B5 — Hold-to-talk key.** Done 2026-12-18: `hotkey_hold=on`
      (`config set --hotkey-hold on/off`, Settings table) turns the activation
      shortcut into hold-to-talk. The menu bar's listen-only event tap reports
      key-down/key-up to a `hold.state` file beside the journal; the composer
      opens the microphone on press and lets the sentence finish on release,
      and does not auto-listen in hold mode. Requires the Accessibility grant
      for the tap; the default stays a toggle (README).
- [x] **B3 — Keep-focus configurable.** Done 2026-12-17: `keep_focus` setting
      (`auto|always|never`, default `auto`) in config validation, `config set
      --keep-focus`, the workspace Settings select and CLI/composer wiring.
      Mapping from the reference wording ("type while it controls your apps"):
      `auto` returns the keyboard to the composer after a typed turn while the
      person is still in the app the composer handed it to; `always` returns it
      after every finished turn; `never` leaves it where the work ended. The
      composer never steals focus mid-work, because typing steps are posted to
      the front app (`hud.rs`).
- [x] **B4 — "Reset memory" in Settings.** Done 2026-12-17: the workspace
      Settings card has a Reset memory button (`reset_memory` workspace op);
      it clears the workspace conversation and writes a one-shot marker
      (`serve::request_memory_reset`) that the composer consumes on its next
      tick, clearing `last_result`, the resume state and pending sentences.

## C. Planner and models

- [x] **C1 — Separate `planner` role.** Done 2026-12-17: `config.rs`
      (`planner` role, `resolve_planner`, `RUSTDIVE_PLANNER_URL/_MODEL/_KEY`,
      show/set/unset), `planner.rs` uses it and falls back to `llm`; the
      refusal line names both.
- [x] **C2 — Planner depth on open multi-app goals.** Done 2026-12-17: A/B on
      the three-step fixture goal "Press Save, then Clear, then Add"
      (`--confirm`, fresh TaskFixture per run, state-file oracle): local
      `qwen3.5:4b` **4764 ms** median whole loop (3836 ms model, 3/3 green);
      Spark `deepseek-v4.1-flash` **8973 ms** (7997 ms model, 3/3 green); both
      4 round trips and the same oracle `{count:1, saved:true}`. Numbers in
      `docs/measurements/planner.md` §8.
- [x] **C3 — Docs stale after model change/cleanup.** Done 2026-12-17: README
      and `docs/parity.md` name `qwen3.5:4b` and `embeddinggemma-2:440m-local`
      with the measured trade-off (`qwen3.5:4b` 0.14–0.20 s classify, ~2.5 s
      answer, 0.74–1.28 s plan step).
- [x] **C4 — `config show` prints every configured role.** Done 2026-12-17:
      embed, llm, planner (or "same as llm") and vision in `config.rs::show`.
- [x] **C5 — Stale help line.** Done 2026-12-17: `--help` now has a POLICY
      section naming the policy file, its allow/ask/deny rules and its
      fail-closed behaviour (`main.rs`).
- [x] **C6 — `planner.md` §7.4 outdated.** Done 2026-12-17: updated with the
      rebuilt bundle, `rustdive replay` = `Chain intact` (978 entries) and
      `rust-version = 1.89`.

## D. Safety and product gaps

- [x] **D1 — Approval answerable from a terminal.** Done 2026-12-17: service
      op `pending` (token-checked, same book as the window) lists open
      questions; `rustdive pending [--json]`, `rustdive approve NONCE
      [--deny] [--irreversible]`; `approvals.md` §10 updated, tests for list
      order/expiry/token.
- [x] **D2 — Secure/password fields.** Done 2026-12-17: `Node::is_secure`
      (`AXSecureTextField`), value cleared at capture in `ax.rs`, `dump`/`text`
      redact, `type --field` refuses before touching focus; measured on an
      `NSSecureTextField` fixture (masked bullets `U+F79A`, subrole captured),
      in `docs/measurements/text.md`.
- [x] **D3 — System clipboard.** Done 2026-12-17: `MailReply` saves the
      plain-text clipboard before `pbcopy` and `MailSend` restores it after the
      send (only if the clipboard still holds the draft; a copy made in between
      wins). A clipboard with image/file types is never overwritten — the draft
      stays on the card and `MailSend` types it into the focused field instead.
      `intent.rs`; live test `draft_copy_saves_and_restores_the_text_clipboard`.
- [x] **D4 — Mail only as far as the screen.** Documented as a known limit in
      `docs/parity.md`: no Mail.app integration, no attachments, no
      multi-message thread; one draft/send at a time. The clipboard step is
      closed above (D3).
- [x] **D5 — Notarisation / Windows-Linux / broad benchmark.** Done within the
      owner's boundary 2026-12-18: `scripts/notarize.sh` is ready and remains
      deferred until a paid Developer ID membership exists; `rustdive-windows`
      joins `rustdive-linux` as a compiling `Unsupported` scaffold (workspace
      and CI check); `bench/tasks.py` now prints completion rate, false-done
      rate, median time and safety refusals.

## E. Annotations and small items

- [x] **E1 — Arrow and line shapes, voice shape/colour.** Done 2026-12-17:
      `mark --shape rect|circle|arrow|line` (`main.rs`), overlay draws arrow
      (with dark underlay and arrowhead) and line (`overlay.rs`), and
      `Step::Show` carries `shape`/`color` from speech ("umkreise Senden in
      blau", "zeig mir wo Speichern ist mit Pfeil" → circle/blue, arrow).
- [x] **E2 — Window ambiguity is a deliberate refusal.** Kept, and documented
      as a known limit in `docs/parity.md` (tabs/spaces inside one window are
      not covered; a title tie refuses).


## F. Next improvements (2026-12-18)

- [x] **F1 — Live eval metrics.** `python3 bench/tasks.py --json` ran on the
      local fixture: 7 of 7 tasks, completion 100 %, false-done 0 %, median
      352.3 ms, safety refusals 2/2; numbers in `docs/measurements/tasks.md`.
- [x] **F2 — Live verification of hold-to-talk and fallback.** Hold-to-talk was
      exercised end to end: synthetic `ctrl+opt+shift+0` key-down/key-up via a
      real event tap wrote `hold.state` down/up, spawned the composer and opened
      and closed the listener child (debug log in `docs/measurements/planner.md`
      §11). The fallback is proven against a real socket failure (primary
      accepts and closes, secondary answers a chat completion; test
      `fallback_switches_on_a_real_socket_failure`).
- [x] **F4 — Native browser path and Mail scripting (implementation).**
      `read_page` reads visible Safari content through native Accessibility;
      `page_click` resolves an exact AX target and uses guarded native input.
      Safari JavaScript from Apple Events is disabled and unnecessary.
      `rustdive mail list|read|draft|send` and planner actions `mail_list`,
      `mail_read`, `mail_draft`, `mail_send` use Mail.app's scripting interface
      with argv-passed text (no AppleScript concatenation). Live Safari/Mail
      runs remain gated on independent security approval and were not executed;
      behaviour is covered by native unit tests and the fake host.
- [x] **F5 — Taint tracking.** Flagged observations set `Report.tainted`; the
      history prompt marks them, and any following effectful step (typed
      actions or ranked press) is refused with `denied` unless a person approves
      through the approval card (`--ask-stdin` / composer).
- [x] **F6 — Budgets and approval detail.** `do --budget-s N` bounds whole-run
      wall-clock time; approval events and prose carry the exact payload
      (`detail`) and `tainted` flag; the composer card words the question from
      the payload; the closing summary reports the highest risk class.
- [ ] **Notarisation (owner decision 2026-12-18).** Not planned: the project is
      open source on GitHub and installs with one command; `scripts/notarize.sh`
      stays for anyone with a Developer ID membership.
