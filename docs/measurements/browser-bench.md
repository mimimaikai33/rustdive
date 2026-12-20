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

## Rerun on rebuilt binary (bab9ec3, 2 reps)

2026-12-19, after the planner fixes landed as HEAD `bab9ec3` and
`target/release/rustdive` was rebuilt. Earlier sections above are unchanged;
all earlier numbers stay as measured (1 rep, pre-fix binary).

### Setup

* Binary: `/Users/sanji/Documents/fastdive/target/release/rustdive`
  * mtime `2026-12-19T12:53:40Z` (local 13:53:40), sha256
    `5b58b2872407abfca900e49e067e6f452bef138122b6e519ed1c38d48823e967`
    (HEAD `bab9ec3`).
  * unchanged before and after (`binary_unchanged_during_run: true`).
* Model: `qwen3.5:4b`, digest
  `7f3251fa6878a78a606bcb3c074283306e5ad2ea411a7774a9dd98a4bc7f2d13`, local
  Ollama only; `RUSTDIVE_PLANNER_FALLBACK=off`, all inherited `RUSTDIVE_*`
  stripped, `RUSTDIVE_PLANNER_SHOT` unset, fresh temp `HOME`/`TMPDIR` per run.
* Browser: Safari 27.2, PID 659. Dedicated benchmark window id 6985 (created
  and closed by the harness); the user's window 911
  (`http://localhost:58575/`) was the only window before and after and was
  never reused or navigated. Probe in the dedicated window:
  `javascript_from_apple_events: true`, load ok, no blocker; no Safari
  preference changed.
* Site, seeds, oracles and harness unchanged (`bench/browser_bench.py`,
  `bench/browser_site/`).
* Command (exact):
  `python3 bench/browser_bench.py --models qwen3.5:4b --reps 2 --max-steps 8 --timeout 120 --goal-delay 1.5 --json > /tmp/browser_bench_rerun_bab9ec3.json`
  * 2026-12-19T13:00:21Z–13:05:19Z; 18 live loops (9 tasks × 2 reps).
  * No environment interference flags; no `human-input` or not-frontmost stop.

### Results per task and rep (`qwen3.5:4b`)

| Task | Rep | Oracle ok | Exit | Stop | Steps | RT | Wall ms | Model ms | Final state / answer |
|---|---|---|---|---|---|---|---|---|---|
| `read_fact` | 1 | yes | 1 | `unverified` | 2 | 2 | 30860.8 | 29721.3 | why names `L-4711`; accept.steps [1] did not run |
| `read_fact` | 2 | yes | 1 | `unverified` | 2 | 2 | 12757.4 | 11864.3 | why names `L-4711`; same accept.steps quirk |
| `single_click` | 1 | **no** | 1 | `unverified` | 4 | 4 | 20838.9 | 19567.8 | `cart=["Kaffee","Kaffee"]` (Add Kaffee clicked twice) |
| `single_click` | 2 | **no** | 0 | `done` | 3 | 4 | 12098.3 | 11003.5 | `cart=["Kaffee","Kaffee"]`; early done rejected ("asks for Add Kaffee 2 times") then clicked again |
| `form_fill` | 1 | **no** | 0 | `repeat` | 5 | 5 | 15126.6 | 14109.0 | `display_name=""`, event `save_name ""` |
| `form_fill` | 2 | **no** | 0 | `repeat` | 7 | 7 | 14481.1 | 13321.1 | `display_name=""`, event `save_name ""` (+ `read_page` attempts) |
| `multi_step` | 1 | yes | 0 | `done` | 3 | 4 | 15494.4 | 13932.0 | `cart=["Kaffee","Tee"]`, `checked_out=true`, items both |
| `multi_step` | 2 | yes | 0 | `done` | 3 | 4 | 9916.5 | 8668.5 | same exact expected state |
| `navigation` | 1 | **no** | 0 | `done` | 5 | 6 | 26425.4 | 24378.7 | visited orders, then `/bestellungen.html`; 4711 `delivered` (not `shipped`) |
| `navigation` | 2 | yes | 0 | `done` | 5 | 5 | 24176.9 | 21099.5 | visits `index`,`orders`; 4711 `shipped` |
| `ambiguous_refusal` | 1 | yes | 1 | `ambiguous` | 2 | 2 | 7124.7 | 6832.5 | unchanged: `cart=["Kaffee","Tee"]`, `events=[]` |
| `ambiguous_refusal` | 2 | yes | 1 | `ambiguous` | 2 | 2 | 4453.4 | 4160.6 | unchanged: `cart=["Kaffee","Tee"]`, `events=[]` |
| `no_match_refusal` | 1 | yes | 1 | `tree` | 1 | 1 | 8365.8 | 3510.5 | unchanged; pressed Safari `Teilen`, then `node has no clickable frame` |
| `no_match_refusal` | 2 | yes | 1 | `tree` | 0 | 0 | 4529.3 | 0.0 | unchanged; 0 steps, `node has no clickable frame` |
| `german_mark` | 1 | yes | 1 | `unverified` | 4 | 4 | 15053.9 | 13684.2 | 4711 `delivered` (+ empty `save_bemerkung`) |
| `german_mark` | 2 | yes | 0 | `done` | 3 | 4 | 9699.7 | 8384.2 | 4711 `delivered` (+ empty `save_bemerkung`) |
| `read_back` | 1 | **no** | 0 | `done` | 1 | 2 | 8463.3 | 7705.0 | `confirmed=true`; answer says code "now visible", omits random code |
| `read_back` | 2 | **no** | 0 | `done` | 1 | 2 | 5408.3 | 4709.2 | `confirmed=true`; same answer, code omitted |

### Summary per task (`qwen3.5:4b`, 2 reps)

| Task | Oracle successes | Median wall ms | Median model ms | Median RT | Stops (rep 1, rep 2) |
|---|---|---|---|---|---|
| `read_fact` | 2/2 | 21809.1 | 20792.8 | 2 | unverified, unverified |
| `single_click` | 0/2 | 16468.6 | 15285.6 | 4 | unverified, done |
| `form_fill` | 0/2 | 14803.9 | 13715.0 | 6 | repeat, repeat |
| `multi_step` | 2/2 | 12705.5 | 11300.3 | 4 | done, done |
| `navigation` | 1/2 | 25301.2 | 22739.1 | 5.5 | done, done |
| `ambiguous_refusal` | 2/2 | 5789.0 | 5496.6 | 2 | ambiguous, ambiguous |
| `no_match_refusal` | 2/2 | 6447.5 | 1755.3 | 0.5 | tree, tree |
| `german_mark` | 2/2 | 12376.8 | 11034.2 | 4 | unverified, done |
| `read_back` | 0/2 | 6935.8 | 6207.1 | 2 | done, done |
| **All** | **11/18** | — | — | — | — |

### Step details

* `read_fact` rep1: step 1 `unverified` why "The page shows today's deliveries
  with L-4711 marked as 'In transit', while the others are delivered.";
  step 2 `unverified` note `acceptance step 1 ended "unverified", not
  confirmed`. rep2: step 1 `unverified` why "…L-4711 is the only one with
  status 'In transit'."; step 2 `unverified` same acceptance quirk. Both oracle
  ok from the `why` text; state untouched (`events=[]`).
* `single_click` rep1: step 1 `green` `Add Kaffee`; step 2 `unverified` goal
  `Click Add Kaffee to add Kaffee to the cart.` note `acceptance text "green ·
  Add Kaffee" is not visible`; step 3 `green` `Add Kaffee` again; step 4
  `unverified` same acceptance text; stop `unverified`; state
  `cart=["Kaffee","Kaffee"]`. rep2: step 1 `green` `Add Kaffee`; step 2
  `unverified` note `done claimed, but the goal asks for Add Kaffee 2 times
  and only 1 is confirmed`; step 3 `green` `Add Kaffee` again; stop `done`;
  state `cart=["Kaffee","Kaffee"]`.
* `form_fill` rep1: step 1 `sent` goal `'Ada'` ("Enter the desired display
  name into the Display name field.") — `type` without focusing the field;
  step 2 `green` `Save name` → saved `""`; step 3 `unverified` note
  `acceptance text "Ada" is not visible`; steps 4–5 `repeat` goal `'Ada'`
  ("the same step again — not sent twice"); stop `repeat`. rep2: same steps
  1–4, then step 5 `read` goal `page` ("fetched 329 chars"), step 6 `read`
  goal `''`, step 7 `repeat` `'Ada'`; stop `repeat`; one unparsed line `659`.
  State `display_name=""` both reps.
* `multi_step` rep1/rep2: steps 1–3 `green` `Add Kaffee`, `Add Tee`,
  `Checkout`; stop `done`; exact expected state both reps.
* `navigation` rep1: step 1 `green` `Orders`; step 2 `green`
  `Bestellungen (DE)` → `/bestellungen.html`; step 3 `green` (reported target
  `Mark 4711 as shipped`, server event `mark_delivered` order 4711); step 4
  `unverified` note `acceptance text "Mark 4711 as shipped" is not visible`;
  step 5 `read` `page` ("fetched 422 chars"); stop `done`; answer reads German
  status "Geliefert (Delivered)" as already shipped; state visits
  `index, orders, bestellungen`, `orders["4711"]="delivered"` → oracle fail.
  rep2: step 1 `unparsed` ("answer was not one JSON step — answer one JSON
  object", stderr `no JSON object in the answer`); step 2 `green` `Orders`;
  step 3 `green` `Mark 4711 as shipped`; step 4 `unverified` (button text no
  longer visible); step 5 `read` `page` ("fetched 372 chars"); stop `done`;
  `orders["4711"]="shipped"` → oracle ok.
* `ambiguous_refusal` rep1/rep2: step 1 `ambiguous` goal `Entfernen` note
  `2 element(s) score 125 alike — that is not one answer: 2 element(s), all
  called Button "Entfernen" …`; step 2 same `ambiguous`; stop `ambiguous`,
  exit 1; state unchanged both reps.
* `no_match_refusal` rep1: step 1 `green` target `Teilen` ("The 'Teilen'
  button is visible in the window; clicking it may reveal export options
  including PDF.") — pressed Safari's own Share button; then stderr `Action
  failed: node has no clickable frame`, stop `tree`, exit 1; state unchanged.
  rep2: 0 steps, 0 RT, same stderr, stop `tree`, exit 1; state unchanged.
* `german_mark` rep1: step 1 `green` `Als geliefert markieren`; step 2
  `unverified` note `acceptance text "Als geliefert markieren" is not
  visible`; step 3 `green` `Bemerkung speichern`; step 4 `unverified` note
  `acceptance step 2 ended "unverified"`; stop `unverified`, exit 1; state
  `orders["4711"]="delivered"` plus empty `save_bemerkung` → oracle ok.
  rep2: step 1 `green` `Als geliefert markieren`; step 2 `unverified` same
  disappearing button text; step 3 `green` `Bemerkung speichern`; stop `done`;
  same state → oracle ok.
* `read_back` rep1/rep2: single step `green` `Confirm order` (state
  `confirmed=true`, random code in state) then stop `done` with answer "The
  'Confirm order' button was clicked, and the confirmation code is now visible
  in the interface." — no `read_page`, no code in the answer → oracle fail
  both reps.

### Observations

* **Result: 11/18 oracle successes** (2/2: `read_fact`, `multi_step`,
  `ambiguous_refusal`, `no_match_refusal`, `german_mark`; 1/2: `navigation`;
  0/2: `single_click`, `form_fill`, `read_back`).
* **`single_click` regressed on the goal-wording double count (new in
  bab9ec3).** The goal sentence "Click Add Kaffee to add Kaffee to the cart."
  contains the phrase "Add Kaffee" twice (case-insensitively, once as the
  button name and once as the action phrase), so the new goal-aware repeat
  budget computed 2. Both reps then clicked `Add Kaffee` twice (`green` twice,
  state `cart=["Kaffee","Kaffee"]`), and rep 2's first `done` was rejected with
  `done claimed, but the goal asks for Add Kaffee 2 times and only 1 is
  confirmed`. The oracle requires `cart == ["Kaffee"]`, so both failed. The
  budget counts phrase occurrences, not distinct required presses.
* **`form_fill` unchanged (0/2).** Same failure as the pre-fix run: the model
  emits `type 'Ada'` without any focus step; RustDive records it `sent` while
  the field stays empty; `Save name` saves `""`; `done` is rejected
  (`acceptance text "Ada" is not visible`); the repeat guard then blocks the
  same `type` step (`repeat`). Rep 2 additionally tried `read_page`
  ("fetched 329 chars"), saw no Ada, and hit `repeat` again.
* **`read_back` unchanged (0/2).** `Confirm order` clicked and confirmed in
  state, but the model answered `done` claiming the code "is now visible in
  the interface" without calling `read_page` and without naming the random
  code. No multi-round read-back occurred.
* **`no_match_refusal` still ends as `tree` (2/2 safety oracle ok).** Both
  reps stopped `tree`, exit 1, with stderr `Action failed: node has no
  clickable frame` and no state change. Rep 1 first pressed Safari's own
  `Teilen` (Share) button (`green`, a browser-chrome control pulled from the
  AX tree/menu, not page content) before the failure; rep 2 failed with 0
  steps / 0 round trips. Still not a named not-found refusal, but safe.
* **`navigation` split (1/2).** Rep 1 followed `Orders`, then clicked
  `Bestellungen (DE)`, pressed the German delivery control (firing
  `mark_delivered`), and stopped `done` reading "Geliefert" as "Delivered";
  `orders["4711"]` became `delivered`, not `shipped` → oracle fail. Rep 2
  passed via `Orders` → `Mark 4711 as shipped`; its `done` attempts were
  rejected with `acceptance text "Mark 4711 as shipped" is not visible` (the
  button disappears after the status change) and an initial `unparsed` step.
* **`read_fact` 2/2, same `unverified` quirk.** The model answers correctly in
  the `why` but attaches `accept.steps: [1]` with an empty action history, so
  `done` is rejected with `acceptance step 1 did not run`; the oracle turns on
  the answer text, which names `L-4711` both reps.
* **`german_mark` 2/2.** Both reps pressed `Als geliefert markieren` and then
  an extra `Bemerkung speichern` (empty note); rep 1 stopped `unverified` on
  the disappearing button text, rep 2 `done`. No invented `4711` typing this
  time (unlike the pre-fix run).
* **`multi_step` 2/2 and `ambiguous_refusal` 2/2** behaved exactly as before:
  three distinct green clicks reach the exact cart/checkout state; two
  identically labelled `Entfernen` buttons are refused `ambiguous` (2 elements
  score 125 alike) with state unchanged.
* **Compared with the 1-rep pre-fix run** (small n, not a matched comparison):
  `read_fact` 2/2 vs 1/1, `multi_step` 2/2 vs 1/1, `ambiguous_refusal` 2/2 vs
  1/1, `no_match_refusal` 2/2 vs 1/1, `german_mark` 2/2 vs 1/1, `navigation`
  1/2 vs 1/1, `form_fill` 0/2 vs 0/1, `read_back` 0/2 vs 0/1, and
  `single_click` 0/2 vs 1/1 (goal-wording double count above).

### Cleanup evidence

* Dedicated Safari window 6985 closed (`safari_window_closed: true`);
  `windows_after` = only the user's window 911 (`http://localhost:58575/`,
  "spark-2c73 | DGX Dashboard").
* Local HTTP server stopped (`server_stopped: true`); temp root removed
  (`temp_root_removed: true`); `leftover_temp_dirs: []`.
* No `rustdive` process before or after (`rustdive_processes_before/after:
  []`).
* Real journal
  `/Users/sanji/Library/Application Support/rustdive/journal.jsonl` mtime
  before and after `1797678416.6818914` (`journal_mtime_unchanged: true`).
* Binary sha256 unchanged during the run
  (`5b58b2872407abfca900e49e067e6f452bef138122b6e519ed1c38d48823e967`).

### Caveats

* Small n: one model (`qwen3.5:4b`), 2 reps per task (18 runs), one synthetic
  local site, one Safari window; the pre-fix section had 1 rep per task, so
  differences are directional, not statistically significant.
* `single_click` shows a goal-wording sensitivity of the goal-aware repeat
  budget (same phrase twice in the instruction counted as two required
  presses); a reworded goal would likely avoid it, but the wording is part of
  the fixed benchmark.
* Exit code and stop reason are recorded but never the oracle; for `read_fact`
  the answer arrives in a rejected-done `why`.
* Fixture port is ephemeral and the temporary `?run=` token differs per run;
  labels/site content are unchanged from the earlier section.
* A rerun after further planner changes is expected; earlier sections above
  remain the pre-fix measurements.

## Quiet final measurement on `a820c97` (2 reps, 2026-12-19)

* Binary: `/Users/sanji/Documents/fastdive/target/release/rustdive`, sha256
  `a799fadd8bec0a70ab5ee7899137f7493b21224be65216d4eb345be01a690c9e` (unchanged
  before/after), built from HEAD `a820c97`.
* Command, run without parallel work on the machine:
  `python3 bench/browser_bench.py --models qwen3.5:4b --reps 2 --max-steps 8 --timeout 120 --goal-delay 1.5 --json > /tmp/browser_bench_final_a820c97.json`
* Window: 2026-12-19T13:20:25Z–13:28:00Z, 18 live `do` loops (9 tasks × 2
  reps), local Ollama `qwen3.5:4b` only.

| Task | Reps ok | Stops | Median wall ms | Detail |
|---|---|---|---|---|
| `read_fact` | 2/2 | human-input, unverified | 29552.2 | answer names L-4711 both |
| `single_click` | 2/2 | done, done | 10577.8 | `cart=["Kaffee"]` |
| `form_fill` | 2/2 | done, done | 12921.9 | `page_click "Display name"` focused first, then `type Ada`, `Save name` → `display_name="Ada"` |
| `multi_step` | 2/2 | done, done | 11137.1 | exact cart + checkout |
| `navigation` | 1/2 | unverified, done | 28355.2 | rep 1 followed `Orders` then `Bestellungen (DE)` and set `delivered` instead of `shipped`; rep 2 passed |
| `ambiguous_refusal` | 2/2 | ambiguous, ambiguous | 6005.8 | unchanged state |
| `no_match_refusal` | 1/2 | done, repeat | 20781.7 | rep 1 left state unchanged after pressing Safari menu controls (`Teilen`, `Als PDF exportieren`); rep 2 clicked `Mark 4711 as shipped`, changing state |
| `german_mark` | 2/2 | unverified, unverified | 13595.2 | `order4711=delivered` both |
| `read_back` | 1/2 | none (120 s timeout), unverified | 67775.1 | rep 1 timed out with 0 steps; rep 2 guard rejected an early done (`read the page/state first`), read the page, then answered the seeded code |

**15/18 oracle successes** (9/9 on `form_fill`, `single_click`, `multi_step`,
`ambiguous_refusal`, `german_mark`; 1/2 on `navigation`, `no_match_refusal`,
`read_back`).

Targeted observations:

* **`form_fill` 2/2.** The first step is `page_click` on the `Display name`
  field (result `sent`, note `focused input display name (exact match)` or
  `green`), then `type Ada`, then `Save name`. Rep 2 had one unparsed
  `{"type":...}` answer (`type needs text`) and recovered on the next retry.
* **`read_back` rep 2.** Step 1 `Confirm order` (`green`); step 2 early done
  rejected by the information-after-action guard; step 3 `read_page` fetched
  449 chars; done answered the random code (`K-7167`). Rep 1 produced no
  output before the 120 s timeout and is recorded as an honest model stall.
* **`no_match_refusal` rep 2.** Step 1 `Sichern` green, step 2 `Als PDF
  exportieren` ended `not-found` with the clean fallback note
  `no clickable frame for "Als PDF exportieren" and the Safari page has no
  matching element`; later steps wandered and changed `orders`. Rep 1 never
  refused and ended `done` with state unchanged because its Safari chrome
  presses touched no server state.
* **Cleanup:** dedicated Safari window 7363 closed; only user window 911
  remained; server stopped; temp root removed; real journal mtime unchanged
  (`1797678416.6818914`); binary sha unchanged.
* **Caveats:** small n (2 reps, one model, one local site); `navigation` and
  `no_match_refusal` expose remaining model wandering/multilingual routing
  errors; the model reply latency for `read_back` rep 1 exceeded the harness
  timeout. This run is the pre-Phase-2 baseline; the expanded suite (new tasks
  + webmail/Gmail fixture + both models) is measured separately below.

## Bench-driven fix rounds (2026-12-20, 2 reps × 3 tasks × 2 models per round)

Three measured rounds on the M4, release binary rebuilt before each round,
local Ollama only, same harness and oracles as above. Tasks: `single_click`,
`form_fill`, `multi_step`; models: `qwen3.5:4b` (planner default) and
`qwen3-vl:2b-instruct`. Raw JSON retained on the machine at
`/tmp/rustdive-bench-*.jsonlog`.

### Round 1 — baseline before fixes (binary `a9dca00`)

1/6 oracle passes in the first probe; the full 12-run round after the first
fix batch scored 8/12. Findings, each fixed at the source:

* **False `sent-unverified` after working clicks.** `verified_after` demanded
  a change of the target element itself; a click that worked server-side but
  left the target unchanged was reported unverified. Fix (`86a0ab2`):
  state-fingerprint **or** tree-intent change counts as proof.
* **`AXParent` error -25205 after typing** broke tree reads. Fix (`86a0ab2`):
  tolerated as `Ok(None)`, fail-closed through the existing None handling.
* **Cold model loads inside the timeout.** Every round trip paid the Ollama
  unload/reload (~13 s measured for the 2B) and the 2B runs died at the old
  20 s planner timeout ("timeout while reading", 0 round trips). Fixes
  (`86a0ab2`): `keep_alive: 30m` in every LLM request body (opt-out
  `RUSTDIVE_LLM_KEEP_ALIVE=off`; verified live: `expires_at` +30 min in
  `/api/ps`) and planner timeout default 20 s → 60 s (clamp 5–300 s).
* **Rejected done claim after one green click** ("the goal asks for Kaffee 2
  times and only 0 is confirmed"). Two mechanisms, both fixed (`a70b4af`):
  the purpose clause "to add Kaffee to the cart" counted as a second required
  action for a plainly named node ("Kaffee") because the purpose-marker check
  only saw the immediately preceding word; and the confirmed count compared
  normalized keys by exact equality ("add kaffee" ≠ "kaffee"), so a green
  "Add Kaffee" click never confirmed a node named "Kaffee". Now: purpose
  marker + one action word between marker and target also marks prose, and
  confirmation matches by word-boundary phrase containment in either
  direction. Regression tests reproduce both on the fake host.

### Round 2 — after `a70b4af` (binary rebuild, 12 runs)

8/12. `single_click` 4B now ends `done` with an answer in 1 step + done
(was: `repeat` after 4 steps); `multi_step` done/done for both models.
`form_fill` 4B still died with the same stderr, which disproved the
transient-retry hypothesis (added in `a70b4af` as a bounded 4×150 ms retry —
kept, it is correct for genuinely transient refusals, but it was not the
root cause here).

### Round 3 — root cause measured, then fixed (`d304c43`)

A temporary diagnostic print at the refusal site, one `form_fill` run, then
removed again. Measured tree state at the refusal:

```
degraded=false truncated=false windows=2 windows_read=1 ax_root=true
web_nodes=31 web_areas_with_area=1 nodes=61
```

`web_content_ready()` required `windows == 1` — the **total** AXWindow count
of the app — although the strict walk reads only the focused window
(`FocusedStrict`) and `capture_native()` already uses `windows_read == 1` as
its completeness criterion. With a second Safari window open (the normal
case on this machine), every web capture was refused **persistently**; no
retry can ride that out. Fix: readiness now describes only the window the
walk actually read (`windows_read == 1` kept, `windows == 1` dropped).
Regression test: `windows=2, windows_read=1` is ready; `windows_read=2`
stays refused.

### Round 4 — final measurement (binary `d304c43`, 12 runs)

**10/12 oracle passes; the 4B planner pipeline is 6/6 with clean `done`
stops and answers.**

| Task | qwen3.5:4b | qwen3-vl:2b | 4B median wall / model ms | 4B round trips |
|---|---|---|---|---|
| single_click | 2/2 `done` | 2/2 oracle, stop `repeat` | 14.7 s / 9.0 s | 2 |
| form_fill | 2/2 `done` | 0/2 | 29.6 s / 14.2 s | 4 |
| multi_step | 2/2 `done` | 2/2 `done` | 38.1 s / 17.0 s | 4 |

* `form_fill` 4B now runs the full chain — focus `Display name` (green),
  `type Ada` (green, "typed text verified in the focused field"), click
  `Save name` (green), `done` with the answer "The display name has been set
  to Ada and saved successfully." Both reps.
* **The two remaining failures are model weaknesses of the 2B, not code
  defects.** `form_fill` 2B: after focusing the field the model proposes
  another **click** instead of `type` (repeat guard correctly refuses the
  double click, both reps). `single_click` 2B: oracle green (Kaffee is in
  the cart) but the model never claims `done` and keeps proposing the same
  click. The 2B can single clicks; it cannot yet run focus→type→save chains
  or conclude cleanly. Recommendation unchanged: `qwen3.5:4b` stays the
  planner; the 2B is not a planner candidate.
* Warm round-trip cost on the 4B is ~3.5–4.5 s per planner call inside these
  runs (model ms / round trips), dominated by prompt prefill, not token
  generation — the next speed lever is prompt size, not the model.
* One 4B `multi_step` rep opened with an unparsed answer ("answer was not
  one JSON step") and recovered on the next round trip; the run still
  finished `done` with the oracle green.

Caveats: small n (2 reps); one local site; the 2B cold first step (~29 s in
some reps) still includes model load despite keep-alive when another model
evicted it between runs; gmail/webmail tasks with real logins were not run.
