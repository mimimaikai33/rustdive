# Approvals: a second decision, what it may lift, and what it costs

An irreversible action has to become possible — the owner's decision is that this
tool gets the rights of a computer-use agent, and a tool that cannot delete a file
is not one. It becomes possible through a **second decision by a person**, bound
to the element, spent once, written down, and dead after two minutes. Never
through the same request that presses, and never silently.

What that looks like on the wire:

```
press  {"op":"press","pid":P,"id":N,"confirm":true}
   ←   {"ok":false,"approval_required":true,"nonce":"…","expires_in_s":120,…}
approve {"op":"approve","nonce":"…","allow":true,"confirm_irreversible":true,
         "token":"…"}
   ←   {"ok":true,"approved":true,"step":"allowed",…}
press  {"op":"press","pid":P,"id":N,"confirm":true,"approval":"…","token":"…"}
   ←   the press, and the nonce is gone
```

Base M4, 16 GB, macOS 27.2.1 (26B131). Every number below comes from the release
test binary of this tree — `cargo test --release` — because the measurement lives
next to the code it measures and because that is the same optimised code the
bundle runs. The measuring tests are named in §9 so anybody can re-run them. Where
a number is missing it says "not measured" and why.

## 1. Who may approve

Only a request that carries **this session's token**. Two locks, one key:

| lock | where | what it refuses |
|---|---|---|
| admission | `handle_connection`, before the brake, before `listen`, before `dispatch` | any line whose `token` is absent, empty, or another session's — answered `unauthorized` |
| operation | `approve_reply` | the same, checked again, because "who may approve" is not a property of the transport |

The check is a constant-time compare of two 64-character hex strings. It is the
same check on every op: a sweep over `OPS` proves each one — `stop`, `listen` and
`approve` included — is refused without the token, with an empty token and with
another session's, and admitted with the right one
(`every_op_needs_the_token_including_stop_and_listen`). A stop that an
unauthenticated caller could send would hand it the person's brake; an approve
would hand it the person's decision.

**What the token is not.** It is a capability, not an identity. Any process
running as the same user can read the file — that is what "0600 in a 0700
directory" means, and pretending otherwise would be the dishonest part of this
document. Measured on this machine:

```
$ stat -f "%Sp %N" "$TMPDIR" "${TMPDIR}rustdive.sock"
drwx------ /var/folders/…/T/            ← per-user temp dir, 0700
srw------- /var/folders/…/T/rustdive.sock
```

and the token (`rustdive.token`, written with `mode(0o600)`, renamed into place,
and refused if the path is a symlink) sits beside it. When `TMPDIR` is unset the
same two files go into `~/Library/Caches/rustdive`, which this program creates
with `0700` itself.

So the honest statement of the property is: **the token keeps out everything that
is not this user.** What it adds over the 0600 socket and the peer-uid check is a
short lifetime — it is regenerated from `/dev/urandom` every time the service
starts — and a second file to read for anything holding a stale file descriptor or
racing a leftover socket. It cannot tell two programs of the same person apart,
and the journal therefore records the *session*, not the person (§6).

## 2. The binding: one nonce, one target

A nonce is minted for exactly the four things the person was shown: the pid, the
node id, the risk and the decision. All four are compared on every use, in that
order — the target first, because what a nonce allows is worth nothing until it is
known to be about *this* element.

| what the caller does | answer | code |
|---|---|---|
| uses a nonce nobody minted | refused | `unknown_nonce` |
| uses it after 120 s | refused, the same answer as unknown | `unknown_nonce` |
| uses it for another node id | refused, the decision still stands for its own node | `wrong_target` |
| uses it for another pid, risk or decision | refused, same | `wrong_target` |
| presses with it before anybody answered | refused | `not_approved` |
| presents a nonce that names nothing | refused — and **not** replaced by a fresh one | `unknown_nonce` |

That last row is the one that matters most in code: the press handler has two
branches, "mint a question" and "spend an answer", and a caller that presents a
bad nonce must never fall through from the second into the first. Otherwise a typo
would hand out a licence.

Unknown and expired are deliberately **one** answer. Saying which of the two it
was says whether the nonce ever existed, and that is a question only a guesser
asks.

## 3. Single use

The book of pending questions is one `HashMap` under one mutex in the service
process. Spending an approval is `remove` — read and take in one step under that
lock, so two presses cannot read the same yes. The deliverable sentence "two
presses cannot share one" is a test with eight threads and no sleeps
(`two_presses_at_the_same_moment_cannot_share_one_approval`): exactly one of them
counts a press.

Three more rules fell out of "an approval is a decision with an owner":

* **One decision per question.** A second `allow` on the same nonce is refused
  (`already_decided`). A second owner for one press is not a thing.
* **A deny removes the question** (`denied`), and a deny *after* an allow is a
  revocation (`revoked`) that removes it too. A decision that can be taken back is
  not a decision.
* **A wrong target does not burn the right one.** An approval presented at another
  element is refused and left standing for the element the person was actually
  shown. Killing it there would let any mistaken press destroy a decision somebody
  made.

The table is bounded at 128 pending questions; the oldest makes room. A nonce is
128 bits from `/dev/urandom`, so the bound is not a security number — it is the
answer to a client that retries a refused press in a loop.

## 4. What an approval may lift — and the one thing it may not

`Decision::liftable` in `crates/rustdive-core/src/gate.rs` is the single place
that says this, and the press path, the chain and the tests all read it:

| decision | liftable? | what the approval must carry |
|---|---|---|
| `preview` (irreversible) | yes | `allow: true` **and** `confirm_irreversible: true` |
| `allow`, `allow+undo` | nothing to lift | — |
| `ask` (unknown) | **never** | — |

**Why `ask` stays refused, argued and not just asserted.** The gate asks `Ask`
exactly when the classifier could not describe the element: an unnamed button, a
control inside a dialog it does not understand (`classify` returns `Unknown` for
an unlabeled node and for a short label inside an open sheet). `Preview` is the
other kind of stop: the gate *knows* what this is — "Löschen", "Senden",
"Schließen ohne Speichern" — and knows it cannot be undone.

An approval is a decision about a known action: what it is, what it would cost,
what would be lost. For an `Ask` element there is nothing to point a person at,
so there is nothing they could be agreeing to. A yes there would not be a decision
about the action; it would be a decision to stop asking, which is a different and
much larger thing — and it would be the only place in this tool where the human
second decision is worth less than the tool's own uncertainty. The honest repair
is to make the element describable (name it, open its dialog, reconsider the
goal), and the reply says that instead of offering a button.

Consequences, all of them implemented:

* `approve` with `allow: true` on an `ask` entry is refused with `not_approvable`
  and the entry is **dropped** — a button that can never work must not stay in the
  window and teach people that the window lies. Denying one is still possible: a
  person may always say no.
* The press path refuses an `ask` proposal even if one were somehow approved
  (defence in depth: the same rule is checked when the answer is recorded and
  again when it is spent).
* The press never mints a nonce for an `ask` element at all. The reply says
  `approval_required: false`, carries no nonce, and the journal gets one
  `gate=stopped … reason=undescribable` line — the gate's record, with no
  `approval=` field, so nothing downstream can mistake it for a decision.

**`confirm_irreversible` is a field of its own on purpose.** `allow: true` says
"yes"; `confirm_irreversible: true` says "and I know this one cannot be undone".
One click in a list must not be able to mean both, and a request that carries only
the first is refused with `needs_irreversible_flag` — the question stays open, so
the person can answer it properly.

## 5. Expiry: two minutes, and why that number

`APPROVAL_TTL_S = 120`. Expiry is checked on every touch (`purge` before
`answer`, `consume` and `request`), so a nonce past its deadline is unknown even
if nobody ever swept the table; there is no timer that could be dead.

The loop this bounds is "the gate asks → the window lists the question → a person
reads the line and clicks". Its mechanical parts are measured below: one approval
round trip through the socket costs **101–119 µs**, the window needs up to
**500 ms** to show the question at all (its loop sleeps 500 ms between updates,
`crates/rustdive-ui/src/main.rs`). Everything else in that loop is a human
deciding. A person looking at the screen answers in a few seconds; one who has
stepped into a call takes tens of seconds. Two minutes covers the second case with room to spare, and
it is about where a question stops being about the screen in front of somebody.

What expiry buys is the other end. A nonce that leaked — read off the screen during
a screen share, left in a terminal's scrollback — spends at most **one** press of
the **one** element it was minted for, and only inside those two minutes. There is
no standing permission here, so the number never has to carry a revocation story;
it only has to be short enough that "a question about the screen" is still a true
description of it.

A shorter number would start failing people who are reading; a longer one buys
nothing, because the press re-reads the element and revalidates it before it acts —
a stale approval cannot press something *else*, it can only press the same element
later. That is also why the lifetime is not tied to the tree's age (`WARM_TTL`,
500 ms): the tree is a cache that may be wrong and is proved before use, while the
approval is a decision that must not be reused.

## 6. The journal: who allowed what

Five field sets, one formatter, `approval=` as the discriminator:

```
approval=requested nonce=… pid=4711 id=42 risk=irreversible decision=preview confirm_irreversible=false session=9f3c1d2e4b5a
approval=allowed   nonce=… pid=4711 id=42 risk=irreversible decision=preview confirm_irreversible=true  session=9f3c1d2e4b5a
approval=denied    nonce=… pid=4711 id=42 risk=irreversible decision=preview confirm_irreversible=false session=9f3c1d2e4b5a
approval=revoked   nonce=… pid=4711 id=42 risk=irreversible decision=preview confirm_irreversible=false session=9f3c1d2e4b5a
approval=used      nonce=… pid=4711 id=42 risk=irreversible decision=preview confirm_irreversible=true  session=9f3c1d2e4b5a
```

`nonce`, the target (`pid`, `id`), the risk, the decision and whether the
irreversible flag was set — the five things the record needs to answer "who
allowed what" afterwards. `session` is the first 12 hex characters of a BLAKE3
hash of the token: enough to tell one service run from another in the chain, and
useless as a capability, because the token is 256 random bits. It is there because
"who" cannot honestly be a person (see §1) — it can honestly be *this
conversation with this service*.

Two things are deliberately **not** in the line: the token itself (a proof of what
happened must not become a way to make it happen again) and the element's label
(a journal that quotes window titles is a journal that records what somebody was
reading). The node id is enough to find it again in the tree the press read.

An approval that cannot be written down is not given: the record is appended
before the answer counts, and a failed append withdraws the decision and refuses
the request. Same for a requested question — nothing is minted that is not in the
chain, because an approval the journal does not know about is exactly the approval
nobody can be held to.

## 7. What the checks cost

Measured in the release test binary, 100 000 iterations for the compares, 200
round trips for the floor (`cargo test --release -p rustdive --lib are_measured --
--nocapture`):

| what | cost | note |
|---|---|---|
| constant-time compare, 64 bytes | **1.7–3.4 ns** | the compare alone |
| one admission check as a request runs it (field lookup + compare) | **6.2–13.5 ns** | 0.006–0.014 µs, per request |
| the same check with a **wrong** token | **6.2–12.4 ns** | inside the same range: nothing short-circuits |
| the client reading the token file before a request | **9.2–13.6 µs** | 2 000 reads of a 65-byte file; one open/read/close dominates |
| socket round trip, `ping` admitted (p50) | **5–7 µs** | floor: admission + dispatch + write + read |
| **one approval round trip through the socket** | **101–119 µs** | five runs; includes the journal append, which is the whole difference to the floor |
| window lookup for one `scroll`/`drag` | **248–488 µs** | `CGWindowListCopyWindowInfo`, see §8 |

Each row is the mean of one run (100 000 iterations, or 200 round trips for the
floor); the range is the spread over five runs taken while other work was running
on this machine. The spread is 2× on the nanosecond rows and 8 % on the round
trips — that is the machine, not the check, and it is why no row is quoted as a
single figure.

So the token costs **under 0.014 µs on the server** and **9.2–13.6 µs on the
client**, and the approval round trip — the only step in the loop that a person is
not part of — is **0.10–0.12 ms**. For scale: reading one window rectangle costs
**248–488 µs** (§8), and the window redraws at most twice a second. The person is
the loop; everything measured here is the noise around them.

Not measured here: the constant-time property as a *timing distribution* under a
remote observer. The service is a Unix socket, so there is no remote observer;
what is asserted is that the miss costs the same as the hit at this resolution,
which is what the loop in `constant_time_eq` is for.

## 8. `scroll` and `drag`: the two posts that aim at a coordinate

A click aims at an element the tree named. A scroll and a drag aim at a *point*,
so the only thing between a stale coordinate and the wrong window is a gate of
four facts read at the moment of the post (`rustdive_mac::input::Reach`):

| the fact | refused with | why it matters |
|---|---|---|
| the brake is set | `braked` | the one instruction that outranks a request |
| the app meant is not in front | `not_frontmost` | the point belongs to whoever is in front now |
| no readable window for that app | `no_window` | a window that cannot be named is not a place to aim |
| the point is outside that window | `outside_window` | a drag that ends over another app drops into it |
| a coordinate that is not a number | `not_finite` | `NaN` compares false everywhere and would post at 0,0 |
| an amount over 5 000 | `too_large` | the pre-existing bound, kept |
| the system refuses the event | `not_posted` | Accessibility missing is the usual cause |
| no mouse injection on this platform | `unsupported` | the non-Apple stub |

The brake is checked first: a person who said stop gets one sentence, not a list
of everything else that was also wrong. The point on the window's own border counts
as inside — refusing the last row of a list because it sits one point from the edge
would be an off-by-one in the direction of a bug report.

Nine tests cover this with a stub `Reach` and a stub poster, so no wheel moves and
no window has to exist (`an_allowed_scroll_posts_exactly_once_with_the_coordinates_it_was_given`,
`a_drag_needs_both_ends_in_the_same_window`, and seven more in §9). The FFI is not
tested — see §10.

The window rectangle comes from `CGWindowListCopyWindowInfo` — geometry only, no
Screen Recording grant needed for a frame — and it costs **248–488 µs** per post,
which is the dominant cost of a scroll (the post itself is a `CGEvent` and a
`CGWarpMouseCursorPosition`). That is the price of not aiming blind; it was not
cached, because a window rectangle older than the tree the point came from would
undo the check it exists for.

## 9. The tests, mapped to the deliverable

`cargo test --release -p rustdive --lib approval`, `… --lib serve`, `… --lib
task`, `cargo test -p rustdive-mac`, `cargo test -p rustdive-core gate`:

| the claim | test |
|---|---|
| approve with no token → unauthorized | `approving_needs_the_session_token` |
| wrong token → unauthorized | `approving_needs_the_session_token`, `every_op_needs_the_token_including_stop_and_listen` |
| unknown nonce → refused | `an_unknown_nonce_is_refused`, `a_present_but_wrong_nonce_is_refused_and_never_replaced` |
| expired nonce → refused, and gone | `an_expired_nonce_fails_closed` |
| deny removes the question and nothing is pressed | `a_deny_removes_the_question_and_nothing_is_pressed` |
| allow of a preview runs the press exactly once | `an_allowed_irreversible_press_runs_exactly_once` |
| allow without `confirm_irreversible` → refused | the same test, first assertion; `an_approval_lifts_preview_and_never_ask` |
| allow with it → allowed | the same two |
| the same nonce a second time → refused | the same, plus `two_presses_at_the_same_moment_cannot_share_one_approval` |
| bound to another id → refused | `an_approval_belongs_to_one_target_and_to_nothing_else` |
| `ask` can be dismissed, never approved | `an_unknown_action_can_be_dismissed_but_never_approved` |
| one question, one decision; a deny revokes | `one_question_gets_one_decision` |
| the journal line carries all five fields | `the_journal_line_names_the_nonce_the_target_the_risk_the_decision_and_the_flag` |
| the session is named, the token is not | `the_session_tag_names_a_session_without_carrying_it` |
| the whole approval over a real socket, journal on disk, spent once | `one_approval_goes_through_the_socket_and_is_measured` |
| `scroll`/`drag` refusals, with a stub | eight tests in `rustdive_mac::input::tests`, from `the_brake_stops_a_scroll_before_anything_else` to `every_refusal_has_its_own_word_and_its_own_sentence` |
| a chain never lifts an irreversible step itself | `a_chain_never_lifts_an_irreversible_step_by_itself` (stub host, `--confirm`, zero presses) |
| the chain's two sentences differ | `the_chain_gate_separates_what_may_be_approved_from_what_may_not` |
| the rights report is the whole list | `the_rights_report_is_the_whole_list_and_names_the_absences` |

The press that follows an approval is modelled as a counter: nothing is pressed in
a test, and the claim is the one that can be proved without a machine — the book
grants at most one consumption per nonce, and the press takes it before it looks
up the element.

## 10. What cannot lift an irreversible step, and why

Two paths refuse by design, and both say so in their own words:

* **`rustdive press --pid P ID`** (the direct CLI path). `--confirm` is not a
  token: it says "do it", not "somebody allowed it", and the path refuses an
  irreversible or unknown element with `--confirm does not lift this`.
* **The chain** (`task`/`do`). An approval is bound to one press of one element a
  person saw *named*; a chain step's target is picked by the ranker **after** the
  person decided, so there is nothing they agreed to yet. A nonce the chain minted
  for itself would be the chain approving itself — precisely the shape the owner's
  decision rules out. So the chain stops, says why, and names the element (node
  id) that a person can press alone. If `liftable()` ever changes, the chain follows
  it from the same place; what it must never do is keep its own copy of the rule,
  which is what an inline `Preview || Ask` was.

So today the only road to an irreversible press is: a press request through the
service, the pending list, a person's answer with the flag, and the same press
again with the nonce. Update 2026-12-17: **a terminal is a client that can answer
too.** The service has a token-checked `pending` op listing every open question
(soonest to expire first: nonce, pid, id, risk, decision, answered, time left);
`rustdive pending [--json]` prints it, `rustdive approve NONCE` allows,
`--deny` refuses and `--irreversible` sets the second flag. The window's pending
list and the terminal read the same book, so a question answered in one is
answered for both; the token and one-decision rules are unchanged.

## 11. Not measured, and why

* **A real AX press behind an approval.** The press needs a window with a real
  irreversible button, and a test that presses one would delete something on the
  machine running it. The decision layer is tested; the press is not.
* **The approve → press latency a person actually experiences.** The 101–119 µs
  round trip is the machine's part. The rest is a human reading and clicking,
  which is not a number this document can produce. The 120 s lifetime is argued
  from that, not measured into it.
* **`scroll`/`drag` end to end.** The decision layer is tested with a stub; the
  FFI is not, because it moves the pointer and the scroll wheel of whatever is in
  front — including the machine writing this. The window lookup is measured; the
  post is not.
* **The window lookup on a window that exists.** The number above was taken for
  the test process's own pid, which has no layer-0 window, so the list read is
  paid and nothing is found. A found window does the same read plus a few
  dictionary lookups; that delta was not measured.
* **Contention between two approvals that arrive together.** Connections are
  served on their own threads (up to `MAX_CONNECTIONS = 64`), so two approvals can
  be in flight at once and the book's mutex is a real contention point. It is held
  for a hash lookup and a removal, which is tens of nanoseconds (§7), so the
  contended case should cost the uncontended one plus a wakeup — but two approvals
  landing in the same instant were not staged, so that delta is **not measured**.
  The rule they contend over is (`two_presses_at_the_same_moment_cannot_share_one_approval`).
* **Timing side channels of the token compare under an observer.** See §7: there
  is no remote observer on a Unix socket, and the local one is the same user.
