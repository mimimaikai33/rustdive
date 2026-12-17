# Parity gaps — working list

Open items from the gap review on 2026-12-17, in working order. Each item names
what is missing, the evidence, and the next step. Checked when the change is in
the tree, tested, and documented. Notarisation is out of scope until the owner
has a paid Developer ID membership.

## A. Perception and computer-use quality

- [ ] **A1 — No video/motion understanding.** `stream` / `stream --desktop`
      are OCR plus a 16x16 luminance grid; canvas or game changes are only
      "changed pixels" (`docs/parity.md`). *Next:* on a visual change with no
      text, hand one keyframe to a vision model (Holo3.1 or a Spark vision
      model), budgeted.
- [x] **A2 — Pixel grounding instead of caption.** Done 2026-12-17:
      `ahmadwaqar/holo-3.1:4b-q4` behind `--kind ground` (`see.rs`,
      `config.rs`) answers one point in `[0,1000]`: **15/15** hits inside the
      element's AX rectangle on the fixture, **0.74–0.76 s** warm (4.2–4.4 s
      on a new screenshot), numbers in `docs/measurements/models.md` §11.
      `see --goal` returns a 24×24 px box around the point; `run --pixels`
      asks a ground model also when OCR read other text, caption/embed stay
      limited to windows where OCR read nothing.
- [ ] **A3 — Missing numbers.** No end-to-end measurement for a canvas/game
      press, an app with no accessibility tree at all, and the throughput of
      `stream --desktop` (`docs/parity.md`, `pixels.md` §7). *Next:* measure
      each and put the numbers in the measurement docs.

## B. Speech and controls

- [ ] **B1 — "Acts while you are still talking".** The composer waits for the
      sentence to end (`TURN_SILENCE_S = 1.2 s` in
      `crates/rustdive-speaking/src/main.rs`). *Next:* early commit on a stable
      partial with a clear imperative route; stop/steer still wins.
- [x] **B2 — Configurable activation shortcut.** Done 2026-12-17: `hotkey`
      setting (default `ctrl+space`, canonical `ctrl/opt/shift/cmd+key`,
      `config set --hotkey`, Settings field) registered by the menu bar through
      Carbon alongside `⌥⌘D`/`⌥⌘R`; takes effect at the next menu bar start.
- [ ] **B5 — Hold-to-talk key is documented but not registered.** README
      claimed `⌃⌥Space` push-to-talk, but the only Carbon registrations are the
      three in `hotkeys.rs` (stop, HUD, activation); the HUD opens the
      microphone with its button. The false paragraph is removed. *Next:* if
      hold-to-talk is wanted, an event tap with key-up is needed (Accessibility
      grant) or leave the always-listening HUD as the voice entry.
- [ ] **B3 — Keep-focus not configurable.** The composer behaviour is fixed.
      *Next:* a `keep_focus` setting (`auto|always|never`) in settings and UI.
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
- [ ] **C2 — Planner depth on open multi-app goals.** Bounded 6/12 steps, stops
      on the first refusal. *Next:* A/B the local 4B against Spark DeepSeek on
      a multi-step fixture goal and record the numbers.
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
- [ ] **D5 — Notarisation / Windows-Linux / broad benchmark.** Notarisation is
      deferred (no paid Developer ID membership). Windows/Linux stay a scaffold.
      *Next:* extend the local task suite where it is cheap; keep the gap
      documented.

## E. Annotations and small items

- [x] **E1 — Arrow and line shapes, voice shape/colour.** Done 2026-12-17:
      `mark --shape rect|circle|arrow|line` (`main.rs`), overlay draws arrow
      (with dark underlay and arrowhead) and line (`overlay.rs`), and
      `Step::Show` carries `shape`/`color` from speech ("umkreise Senden in
      blau", "zeig mir wo Speichern ist mit Pfeil" → circle/blue, arrow).
- [x] **E2 — Window ambiguity is a deliberate refusal.** Kept, and documented
      as a known limit in `docs/parity.md` (tabs/spaces inside one window are
      not covered; a title tie refuses).
