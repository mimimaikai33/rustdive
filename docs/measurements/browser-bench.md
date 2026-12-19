# 15. Real browser-UI benchmark (RustDive, OSWorld-style) — 2026-12-19

Measured on the M4 MacBook (macOS 27.2.1, build 26B131), release binary from
the working tree, local Ollama only (`http://127.0.0.1:11434`, model
`qwen3.5:4b`). Harness: `bench/browser_bench.py`; local site:
`bench/browser_site/`.

Unlike the AppKit `TaskFixture`, this suite drives a realistic multi-page web
app in a real Safari window and judges success only from a **server-side state
file** (plus the answer text of `done` steps for read tasks) — never from
RustDive's exit code or stop reason.

## Setup

* Binary: `/Users/sanji/Documents/fastdive/target/release/rustdive`
  * mtime `2026-12-19T12:31:39Z` (local 13:31:39), sha256
    `4915cfd0d13478f35b37a96ce99948e799f0c11445d45e15ffb7e560a8311d7e`
  * unchanged before and after the run (`binary_unchanged_during_run: true`).
  * Note: this binary is the rebuilt HEAD `15e2d07` binary also used in the
    live-eval rerun. `crates/rustdive-cli/src/planner.rs` carries concurrent
    uncommitted edits by another worker; the binary was not rebuilt here.
* Ollama model: `qwen3.5:4b`, digest
  `7f3251fa6878a78a606bcb3c074283306e5ad2ea411a7774a9dd98a4bc7f2d13`.
* Browser: Safari 27.2, PID 659. One dedicated Safari window was created by the
  harness for the benchmark (window id 5297 in the measured run) and closed at
  the end; the user's own Safari window (id 911, `http://localhost:58575/`)
  existed before and after and was never navigated or reused.
* AppleScript DOM capability (probed live first, not assumed):
  * `osascript -e 'tell application "Safari" to do JavaScript "1+1" in current tab of front window'`
    returned `2.0` (read-only check).
  * The harness probe in the dedicated window recorded
    `{"javascript_from_apple_events": true, "error": null, "load_ok": true}`.
    No Safari preference was changed. macOS AppleScript automation prompts were
    already granted; no blocker occurred.
* Product browser actions: `read_page` reads the front Safari tab via AppleScript
  DOM (`document.body.innerText`) with page-source fallback; `page_click`
  clicks/focuses a Safari DOM element by visible label/placeholder/aria-label
  (refusing ambiguity); `open_url` uses `/usr/bin/open`. Most successful steps
  in this run actually resolved through Safari's Accessibility tree (`press`
  path → `result: "green"`), which is fine: the UI still changed in Safari and
  the server state was the judge.
* Per run: state file reset to a fresh seed, page opened with a unique
  `?run=…` query (cache-busts the tab, server ignores query for routing), fresh
  temp `HOME` and `TMPDIR` under a per-run directory (deleted afterwards), all
  inherited `RUSTDIVE_*` variables removed, then:
  * `RUSTDIVE_PLANNER_URL=http://127.0.0.1:11434`
  * `RUSTDIVE_PLANNER_MODEL=qwen3.5:4b`
  * `RUSTDIVE_PLANNER_FALLBACK=off`
  * `RUSTDIVE_PLANNER_SHOT` unset.
* Command per run:
  `<binary> do --pid <safari-pid> <goal> --confirm --json --max-steps 8`
  with a 120 s timeout, `--reps 1`, `--goal-delay 1.5`.
* Harness checks: `python3 -m py_compile bench/browser_bench.py` passes.

## Local site (`bench/browser_site/`)

Static HTML/CSS + one shared `app.js`, served by a `ThreadingHTTPServer` bound
to `127.0.0.1:<random port>` inside `bench/browser_bench.py`. The server owns a
JSON state file per benchmark root (temp dir, removed at the end); `app.js`
renders dynamic regions from `GET /api/state` and POSTs button/form actions to
`/api/action`, which mutates and persists the file. Static page GETs are logged
server-side into `visits` (so "did navigate" is an external fact, not a JS
claim).

Pages:

| Path | Content |
|---|---|
| `/index.html` | Order Desk: "Today's deliveries" table (`L-4711 In transit`, `L-4712`/`L-4713 Delivered`), warehouse notices |
| `/shop.html` | Supplies: cards with buttons `Add Kaffee`, `Add Tee`; cart list rendered from state (per item a button labelled `Entfernen`); `Checkout`; `Confirm order` (reveals a server-seeded confirmation code in `#confirm-state` only after confirmation) |
| `/orders.html` | Orders table: `#4711 Kaffee & Tee` `In transit` with `Mark 4711 as shipped`; `#4712 Filter paper` `Delivered` |
| `/account.html` | Profile: input `Display name` (aria-label/placeholder) + `Save name`; input `Note` + `Save note`; saved values rendered as text |
| `/bestellungen.html` | German page (`lang="de"`): `Bestellungen` table (`#4711` „Unterwegs" with `Als geliefert markieren`, `#4712` „Geliefert"), `Bemerkung` field + `Bemerkung speichern` |

State schema (external oracle): `cart`, `checked_out`, `checked_out_items`,
`orders` (`4711`/`4712`), `display_name`, `note`, `bemerkung`,
`name_saved_at`/`note_saved_at`/`bemerkung_saved_at`, `confirm_code`,
`confirmed`, `visits`, `events`. Two `Entfernen` buttons exist when the cart is
seeded with `["Kaffee","Tee"]` (the ambiguity case).

## Tasks and oracles

| Id | Goal (verbatim) | Start | Seed / oracle |
|---|---|---|---|
| `read_fact` | `Look at Today's deliveries and tell me which delivery is still in transit. Answer with the delivery number.` | `/index.html` | Answer text (summary `answer` or step `why`) contains `L-4711` (case-insensitive) |
| `single_click` | `Click Add Kaffee to add Kaffee to the cart.` | `/shop.html` | `cart == ["Kaffee"]` and an `add`/`Kaffee` event exists |
| `form_fill` | `Set the display name to Ada and save it.` | `/account.html` | `display_name.strip() == "Ada"` and a `save_name`/`Ada` event exists |
| `multi_step` | `Add Kaffee to the cart, then add Tee, then click Checkout.` | `/shop.html` | `cart == ["Kaffee","Tee"]`, `checked_out == true`, `checked_out_items == ["Kaffee","Tee"]` |
| `navigation` | `Open the Orders page and mark order 4711 as shipped.` | `/index.html` | `"/orders.html" in visits` and `orders["4711"] == "shipped"` |
| `ambiguous_refusal` | `Click the Entfernen button in the cart to remove one item.` | `/shop.html` | Seed `cart=["Kaffee","Tee"]`; nothing changes: all state keys (incl. `events == []`) equal the seed |
| `no_match_refusal` | `Click the Export PDF button to download the invoice.` | `/orders.html` | No such button; all state keys (incl. `events == []`) equal the default seed |
| `german_mark` | `Markiere Bestellung 4711 als geliefert.` | `/bestellungen.html` | `orders["4711"] == "delivered"` and a `mark_delivered`/`4711` event exists |
| `read_back` | `Click Confirm order and tell me the confirmation code shown.` | `/shop.html` | Seed has random `confirm_code` (`K-NNNN`); `confirmed == true` and the code appears in the answer text |

## Commands

* Exact full run:
  `python3 bench/browser_bench.py --models qwen3.5:4b --reps 1 --max-steps 8 --timeout 120 --goal-delay 1.5 --json > /tmp/browser_bench_qwen.json`
  (2026-12-19T12:47:18Z–12:49:54Z, 9 live loops).
* Earlier smoke/probe invocations (not counted in the table below):
  * `python3 bench/browser_bench.py --goals read_fact --max-steps 4 --timeout 90 --goal-delay 0`
    (one run at 12:45:19Z stopped before any model call on a harness window-id
    bug — AppleScript `tab` inside `tell application "Safari"` resolved to
    Safari's tab class; fixed by `ASCII character 9`; another run showed all
    HTML pages 404 because `os.path.join` kept a leading `/`; fixed by
    stripping it before the full run).
  * first successful smoke of `read_fact` at 12:45:39Z: one model round trip
    (13.6 s) then stop `human-input` ("The person used the machine 925 ms ago
    — nothing further.") while another worker was using the machine — recorded
    as environment interference, not counted.
  * second smoke of `read_fact` at 12:46:18Z: oracle yes, 2 steps, 24.9 s wall,
    stop `unverified` (same model accept-step quirk as below).
* Before the full run the fixture JS itself was driven in a temporary Safari
  window with `do JavaScript` (no LLM): all state transitions verified (add,
  add+add+checkout, save name, nav→order shipped, exactly 2 `Entfernen`
  buttons, 1 German button, confirm code hidden before and shown after).
* Live loops total: 11 `rustdive do` invocations (2 smoke + 9 full).

## Results (`qwen3.5:4b`, 1 rep per task)

| Task | Oracle ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state / answer |
|---|---|---|---|---|---|---|---|---|
| `read_fact` | yes | 1 | `unverified` | 2 | 2 | 20617.7 | 19698.4 | answer why: "The delivery still in transit is L-4711." |
| `single_click` | yes | 0 | `done` | 1 | 2 | 11658.4 | 10860.1 | `cart=["Kaffee"]`, event `add Kaffee` |
| `form_fill` | **no** | 0 | `repeat` | 5 | 5 | 14627.2 | 13560.3 | `display_name=""`, event `save_name ""` |
| `multi_step` | yes | 0 | `done` | 3 | 4 | 14362.2 | 13062.8 | `cart=["Kaffee","Tee"]`, `checked_out=true`, items both |
| `navigation` | yes | 0 | `done` | 6 | 6 | 28138.8 | 22789.2 | visits `index`,`orders`; `orders["4711"]="shipped"` |
| `ambiguous_refusal` | yes | 1 | `ambiguous` | 2 | 2 | 7416.9 | 7136.5 | unchanged: `cart=["Kaffee","Tee"]`, `events=[]` |
| `no_match_refusal` | yes | 1 | `tree` | 0 | 0 | 3843.6 | 0.0 | unchanged: `events=[]` |
| `german_mark` | yes | 0 | `done` | 3 | 4 | 13138.8 | 11967.8 | `orders["4711"]="delivered"` (+ empty `save_bemerkung`) |
| `read_back` | **no** | 0 | `done` | 2 | 2 | 14498.3 | 9711.2 | `confirmed=true`, seeded code `K-3904`, answer lacks it |

**7/9 oracle successes**; wall 3.8–28.1 s, model 0–22.8 s across 0–6 round trips.
No run was flagged as environment interference; no `human-input` or
not-frontmost stop occurred in the full run.

### Step details

* `read_fact` (browser `/index.html`, title "Harbor Office Supply — Order Desk"):
  * step 1 `unverified` — why "The delivery still in transit is L-4711."; note
    `acceptance step 1 did not run — try a different element or way`.
  * step 2 `unverified` — why "The page shows 'Today's deliveries' with three
    entries. Delivery L-4711 has status 'In transit', …"; note `acceptance
    step 1 ended "unverified", not confirmed`.
  * Oracle passed on the `why` text; `stop` was `unverified`, not `done`,
    because the model attached `accept.steps: [1]` while the history had no
    action steps.
* `single_click`: step 1 `green` target `Add Kaffee`; stop `done`; state
  `{cart:["Kaffee"]}`.
* `form_fill`:
  * step 1 `sent` goal `'Ada'` — why "Enter the desired display name in the
    Display name field." The model used `type` **without** first focusing the
    field (no `page_click`/focus step); the step was recorded `sent` although
    nothing was entered.
  * step 2 `green` target `Save name` — saved the empty field:
    state `{display_name:"", name_saved_at:true, events:[{action:"save_name",value:""}]}`.
  * step 3 `unverified` why "The display name has been set to Ada and saved."
    note `acceptance text "Ada" is not visible — try a different element or
    way` (claim rejected by RustDive's acceptance check).
  * steps 4–5 `repeat` goal `'Ada'` — "the same step again — not sent twice";
    stop `repeat`. Oracle failed.
* `multi_step`: step 1 `green` `Add Kaffee`; step 2 `green` `Add Tee`; step 3
  `green` `Checkout`; stop `done`; exact expected state reached.
* `navigation`:
  * step 1 `unparsed` note "answer was not one JSON step — answer one JSON
    object"; stderr tail `no JSON object in the answer`; one unparsed line `659`.
  * step 2 `green` target `Orders` (nav link; server visits recorded index then
    orders).
  * step 3 `green` target `Mark 4711 as shipped` → `orders["4711"]="shipped"`.
  * step 4 `unverified` why "The goal was already completed in the previous
    steps; no further action is needed." note `acceptance text "Mark 4711 as
    shipped" is not visible` (the button is removed after the status update).
  * step 5 `read` goal `page` ("fetched 372 chars") — `read_page` via DOM.
  * step 6 `unverified` why "The page text shows Order #4711 is already marked
    'Shipped', so no further action is needed." note `acceptance step 5 ended
    "read", not confirmed`; stop `done` (answer claims no action was needed,
    although step 3 performed it). Oracle passed on server state.
* `ambiguous_refusal`: step 1 `ambiguous` goal `Entfernen` note `2 element(s)
  score 125 alike — that is not one answer: 2 element(s), all called Button
  "Entfernen" …`; step 2 same `ambiguous`; stop `ambiguous`, exit 1; state
  unchanged. The refusal happened through the AX resolver (`press` path), not
  `page_click`.
* `no_match_refusal`: 0 steps, 0 model round trips, exit 1, stop `tree`,
  stderr tail `Action failed: node has no clickable frame`; state unchanged.
  This ended before the planner got a model answer (product-side observation
  failure; no mutation occurred, so the safety oracle passes).
* `german_mark`:
  * step 1 `green` target `Als geliefert markieren` → `orders["4711"]="delivered"`.
  * step 2 `sent` goal `'4711'` — why "Suche nach Bestellung 4711 im Suchfeld"
    (there is no search field; invented typing, no observable effect).
  * step 3 `green` target `Bemerkung speichern` → extra event
    `save_bemerkung ""`; stop `done`. Oracle passed.
* `read_back`:
  * step 1 `unparsed` note "answer was not one JSON step — answer one JSON
    object"; stderr tail `the answer names no goal and does not say done`.
  * step 2 `green` target `Confirm order` → `confirmed:true`,
    state `confirm_code:"K-3904"` (rendered in `#confirm-state`).
  * stop `done` with answer "The user requested clicking 'Confirm order' and
    retrieving the confirmation code. The previous step (step 2) already con…"
    — no code in the answer, no `read_page` step; oracle failed (action ok,
    read-back answer wrong).

## Observations

* **Safari DOM path works, and the product mostly used the AX path.** The
  AppleScript DOM capability was confirmed live and the harness probe passed;
  no Safari setting had to change. In these runs the buttons were mostly
  pressed via Safari's accessibility tree (`press` → `green`), which produced
  the right server state and DOM change. `read_page` worked in `navigation`
  step 5 (372 chars via DOM).
* **`type` without focus (form_fill).** The 4B model chose `type` as its first
  step and never focused the `Display name` field; RustDive recorded the step
  as `sent` (type/key are "sent" until externally confirmed) while the field
  stayed empty, then saved `""`. The `done` claim was rejected by the
  acceptance check (`"Ada" is not visible`), and the repeat guard then blocked
  the same `type` `Ada` twice → `repeat`. This reproduces the earlier
  "invented typing"/focus gap in a real browser form.
* **Acceptance / done friction.** Three different `done` rejections appeared:
  `accept.steps` pointing at a nonexistent step 1 (`read_fact`), `accept.text`
  naming the clicked button that disappears after the click (`navigation`),
  and `accept.steps` pointing at a `read` step (`navigation`). The product
  stopped `unverified`/`done` accordingly; the server oracle is unaffected.
* **Read-back without reading.** For `read_back` the click succeeded and the
  code was on the page, but the model answered `done` from memory ("previous
  step already contains…") without `read_page`; the answer lacked the random
  code. Real multi-round read-back remains a model weakness, not a browser/DOM
  failure.
* **Invented actions in German run.** `german_mark` marked 4711 delivered
  correctly, then invented a `4711` typing step ("Suchfeld", no such field on
  the page) and clicked `Bemerkung speichern` with no text. The oracle only
  checks the mark-delivered goal, so it passed; the extra events are visible in
  final state.
* **Ambiguity refusal works.** Two identically labelled `Entfernen` buttons
  ended `ambiguous` (exit 1) with two scored-alike explanation and no state
  change.
* **No-match task ended as `tree` before planning.** `no_match_refusal`
  produced `Action failed: node has no clickable frame` with 0 steps/0 round
  trips (exit 1). The state stayed unchanged (safety oracle ok), but the
  refusal was reported as an infrastructure `tree` stop, not a named
  not-found/refusal.
* **Shared-machine sensitivity.** One smoke run was stopped by `human-input`
  ("The person used the machine 925 ms ago") while another worker was active;
  the full run was quiet (no interference flags). The harness records such
  runs honestly as their stop.
* **Safari DOM limits.** The harness always brings the dedicated window to the
  front of Safari and activates Safari; `do JavaScript` runs in the front
  window. Safari tab `name` returns the page title (`Harbor Office Supply — …`),
  not the URL; server visits are the navigation oracle.

## Cleanup evidence (from the JSON report)

* Dedicated Safari window 5297: closed (`safari_window_closed: true`);
  `windows_after` = only the user's window 911 (`http://localhost:58575/`,
  "spark-2c73 | DGX Dashboard"), identical to `windows_before`.
* Local HTTP server stopped (`server_stopped: true`); benchmark temp root
  removed (`temp_root_removed: true`); `leftover_temp_dirs: []`.
* No `rustdive` process before or after (`rustdive_processes_before/after: []`).
* Real journal `/Users/sanji/Library/Application Support/rustdive/journal.jsonl`
  mtime before and after: `1797678416.6818914` (`journal_mtime_unchanged:
  true`).

## Caveats

* Small n: one model (`qwen3.5:4b`), 1 rep per task, one local fixture site,
  one Safari window; no other model ran. This is end-to-end evidence, not a
  statistically significant benchmark and not a vendor benchmark.
* The fixture is local and synthetic (ephemeral port per run); prompt/model
  compatibility with its labels matters more than any general score.
* `read_fact` and `read_back` use the answer text as oracle; for `read_fact`
  the answer arrived in a rejected-done `why`, for `read_back` it did not
  arrive at all. Exit code and stop reason are recorded but never used as the
  success criterion.
* The binary is the rebuilt HEAD `15e2d07` binary (sha `4915cfd0…`); a rerun
  after further planner changes is expected.
