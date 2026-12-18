# The pixel path: capture, OCR, and the click after it

Everything here was measured on this machine: Apple M4 (10 cores, 16 GB),
macOS 27.2.1 (build 26B131), built-in display 1512x982 points / 3024x1964
pixels (2.00x). The binaries are the debug build from `cargo build -p rustdive`,
so the absolute numbers are pessimistic — the relation between them is not.
Model service on the machine: Ollama 0.40.22 on 127.0.0.1:11434.

The reference window for the numbers below is one Electron app window:
1512x949 points at 0,33, captured as **3024x1898 pixels**, ratio **2.00**. That
window no longer exists, so section 6 measures the second look on the windows that
do: a 920x436 pt Finder window (1840x872 px) and a 656x422 pt TextEdit document
(1312x844 px), each row named with the window it came from. The windows on this
machine are shared with other work, and where that made a number a range, it says
so instead of pretending to a median.

## 1. Capture: the header declares it dead, the library still answers

`CGWindowListCreateImage` is marked `API_UNAVAILABLE(macos 15.0)` in this SDK
("obsoleted — please use ScreenCaptureKit instead"). An Objective-C file does
not compile against it any more; this is what clang says:

    error: 'CGWindowListCreateImage' is unavailable: obsoleted in macOS 15.0

A Rust declaration does not consult the SDK header — it consults the linker and
the library. Both said yes:

| Check | Result |
|---|---|
| `dlsym(RTLD_DEFAULT, "CGWindowListCreateImage")` | found, `0x19eb03e10` |
| link a Rust `extern "C"` declaration | links, runs |
| image of a 1512x949 pt window | 3024x1898 px, content in it |
| image of a 920x436 pt window | 1840x872 px, content in it |
| PNG signature of the result | `89 50 4E 47 0D 0A 1A 0A` |

So the pixel path is built on the C API, with `ScreenCaptureKit` as the
successor named in `screen.rs` for the day the symbol disappears. It is not
built on it now because ScreenCaptureKit costs an async API, a stream object and
a delegate for one still image — and because a path that has never answered here
cannot be reported as working.

What one capture costs (`rustdive see --pid 89983 --json`, n=5, same window):

| Stage | Value |
|---|---|
| window list + image + geometry (`capture_ms`) | 113.0, 79.5, 79.7, 86.7, 85.1 ms — median **85.1 ms** |
| PNG of 3024x1898 px | **770,175 bytes** |
| the same PNG as base64 for a `data:` URI | **1,026,900 bytes** (1.333x) |

PNG size follows content, not geometry: the same window measured 930,169 and
938,558 bytes an hour earlier, with base64 1,240,228 and 1,251,412 bytes. The
encode itself, measured on the 1840x872 image of a Finder window, was 15.5 ms.

The pixel size is not a guess: 1512 x 2 = 3024 and 949 x 2 = 1898, and the ratio
is computed from that pair, never from the main display — a window on a second
display with another scale would otherwise be mapped with the wrong factor.

## 2. OCR: a hundred text lines in a quarter of a second, no model

`VNRecognizeTextRequest` from the Vision framework, one request per capture,
`recognitionLevel = accurate`, `usesLanguageCorrection = YES`. Same window,
same five runs:

| Stage | Value |
|---|---|
| OCR of 79 text lines (`ocr_ms`) | 229.7, 218.0, 217.6, 229.8, 227.2 ms — median **227.2 ms** |
| the same request in-process, second call (1840x872 window, 77 lines) | 88.5 ms |
| lines found on this window | 79 to 102 depending on what was on screen |
| confidence of the lines it kept | 1.00 on almost all; below 0.5 is dropped |

The first OCR call ever on this machine took **30.2 s** (Objective-C probe) and
**31.5 s** (this crate) — CoreML compiles the recognition network once. After
that the same binary pays 190 to 300 ms in a fresh process. Rebuilt binaries pay
it again: `target/debug/rustdive` needed 30.4 s for its first call and 123 to
126 ms for every call after. A signed bundle with a stable identity pays once.

Two things about the rectangles, both of which were wrong in the first version:

* Vision reports normalized boxes with the origin at the **bottom left**. The
  conversion to pixels flips the y axis once, and only once. The topmost line of
  that sidebar comes back at pixel y 114 of 1898 — not at 1784.
* The conversion is **clipped** to the image. A box on the edge comes out as
  1e-13 instead of 0, and a box hanging over the edge comes out negative. Both
  would become a click beside the window.

What OCR does not give: roles, icons, buttons without text, and stable labels.
Measured on the same window, two captures a minute apart shared 91 labels, and four of those 91 came back with a different rectangle — OCR placed
the box a fraction of a pixel off, the id is hashed from the rectangle, so the
id changed. A pixel id is a key for one look, not a durable name; the tree's ids
are for that.

## 3. The nodes: the tree's vocabulary, unchanged

`rustdive see` turns every line and every model answer into a
`rustdive_core::Node`, so `plan::rank`, `classify`, `decide` and the intent hash
run over pixels with no second implementation:

| What the stage called it | role | risk the gate gives it |
|---|---|---|
| `button` | `AXButton` | compensable (labeled, pressable) |
| `link` | `AXLink` | reversible (navigation) |
| `text` | `AXStaticText` | compensable |
| `text_field` | `AXTextField` | compensable |
| anything unrecognized | `AXUnknown` | unknown → asks |

`actions` is `["AXPress"]` for a pixel node, because a click at its centre is
what would be attempted. `enabled` is `true` because pixels cannot tell a
disabled control from an enabled one — the postcondition is the only evidence,
and the doc says so rather than inventing a flag.

The id is `blake3("pixel.v1" role label rect)`, domain-separated from the tree's
`node.v2`. Sub-pixel jitter does not change it (`Rect::quantized`), a different
label, role or position does, and it can never collide with a tree id. Tested.

## 4. The vision role, and why it is second

The role is configurable like the other two, with no default endpoint on purpose
— a screenshot of someone's screen must not go to whatever is listening on a
port. `kind` defaults to `ground`; caption is opt-in, and live-stream scene
sentences use the separate `caption` role:

    rustdive config set --role vision --url HOST:PORT --model NAME [--kind ground|embed|caption]
    rustdive config set --role caption --url HOST:PORT --model NAME
    RUSTDIVE_VISION_URL / _MODEL / _KEY / _KIND
    RUSTDIVE_CAPTION_URL / _MODEL / _KEY

### caption mode: a vision-language model names elements

Measured on an M4 MacBook with Ollama 0.40.23 and `qwen3-vl:2b-instruct`
(1.9 GB) against a 656x422 pt TextEdit window (1312x844 px):

    ollama pull qwen3-vl:2b-instruct
    rustdive config set --role vision --url 127.0.0.1:11434 --model qwen3-vl:2b-instruct --kind caption
    rustdive see --pid P --goal "close the window"

| Stage | Time | Result |
|---|---|---|
| Capture | 92 ms | 1312x844 px |
| OCR | 204 ms | 2 text lines (`AXStaticText` nodes) |
| Caption | 20.3 s cold (model load), 6.7 s warm | 1 element: `AXButton` "close", 37x37 pt at 322,171 — the window's red close button, which the accessibility tree leaves unlabelled |

The caption node carries the same shape as an OCR node and goes through the same
ranker and gate. The pixel click that would follow was not posted on that
window.

The request is the common `/v1` form: one `/v1/chat/completions` with a `text`
part and an `image_url` part carrying the PNG as a `data:` URI, `temperature 0`,
`chat_template_kwargs.enable_thinking false`, `reasoning_effort "none"`, and a
system prompt asking for a JSON array of `{role, label, x, y, w, h}` in image
pixels. With no vision model, asked with an image, Ollama answers

    HTTP 400: Multimodal data provided, but model does not support multimodal requests.

for `qwen3:1.7b`; `rustdive run --pixels` prints that as a `Note` and keeps the
OCR answer — a model that is missing must not cost the stage that works.

**Use the `-instruct` tag.** The plain `qwen3-vl:2b` tag on Ollama is the
thinking variant (renderer `qwen3-vl-thinking`, thinking default true), and on
Ollama 0.40.23 neither `reasoning_effort: "none"` on `/v1` nor `think: false` on
native `/api/chat` stopped it: measured against the same window, 69.5 s, 2048
tokens of reasoning, empty `content`, printed as `Note ... no array in the
answer`. `qwen3-vl:2b-instruct` (1.9 GB) or `qwen3-vl:4b-instruct` (3.3 GB) is
the non-thinking variant and is the one to pull. With llama.cpp instead:

    llama-server -m Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf --mmproj mmproj-Qwen2.5-VL-7B-f16.gguf --port 8080
    rustdive config set --role vision --url 127.0.0.1:8080 --model qwen2.5vl --kind caption

A box the model places on top of a line OCR already read is dropped, by geometry
and not by label: the model's spelling drifts, and a string comparison would let
both through.

### embed mode: a multimodal embedder, and the trap it set

`embeddinggemma-2:440m-local` (0.67 GB) **is** installed and does answer. Four
request shapes were measured against it:

| Request | Answer |
|---|---|
| `/v1/embeddings`, `input: [{"type":"text", …}]` | 400 `unknown input field "type"` |
| `/v1/embeddings`, `input: [{"type":"image_url", {"url": …}}]` | 400 `input.image_url must be a string` |
| `/v1/embeddings`, `input: [{"type":"image_url", "<data URI>"}]` | 400 `unknown input field "image_url"` |
| `/api/embed`, `{"input":[""], "images":[base64]}` | 200, 768 dimensions |

The fourth one looks like it works and does not: two unrelated windows produce
**cosine 1.0000**, and their vectors equal the vector of the empty string. The
image never reaches the model in this build; the endpoint answers, and the answer
is about nothing. A naive version of this stage reported "best 0.740 · confident"
on a comparison that had not happened.

So the stage carries its own control: every rerank embeds one crop of a different
corner of the same window, and if any candidate's vector equals the control's,
the stage refuses —

    the endpoint returned the same vector for every crop — it did not look at the image

That is the answer on this machine today. The mode is wired to both request
shapes (content parts first, then Ollama's native form) and both reply shapes
(`data[0].embedding` and `embeddings[0]`), so a server that really embeds images
needs no code change; none was available here to measure against.

## 5. The click

`rustdive run --pid P --pixels --confirm GOAL` on the same window, with path 2
pointed at a dead port so the tree has no candidate at all:

    Pixels   3024x1898 px · 79 of 79 text line(s) became elements in 243 ms
    Goal     StaticText "Projekte"
    Source   pixels · path 1 · score 55 · label matches, pressable
    Risk     compensable → allow+undo
    Action   click 43,202 pt in 44.8 ms · sent true
    Check    32.0 ms reading in 15 access(es) · waited 112 ms (upper bound 180)
      Intent same · exact same · target node still there · focus same
    Result red — silent no-op. That is the case a click without a
    postcondition does not notice.

The coordinate chain is checkable end to end: the OCR node for "Projekte" sits at
`{x 39.6, y 391.1, w 92.3, h 26.4}` in pixels, its centre is (85.7, 404.3) px, and
at ratio 2.00 that is **(42.9, 202.2) pt** — the click the run posted was
`43,202 pt`.

The verdict in that run is red: the app's Accessibility tree does not expose that
sidebar at all, so the tree saw nothing. That run predates section 6 — the same
press today is judged by the window's words as well, and a click that changed no
word is reported **unverified**, not red. What stays true from it:

* A screenshot comparison of the image cannot stand in for a postcondition: two
  captures of the same window taken 0.5 s apart **without any click** already
  differ (772,683 against 771,277 bytes) because the window animates. A
  difference after a click would prove nothing about the click. The text set
  (section 6) is the part of a capture that is repeatable.
* The tree's verdict is still the tree's: where the app has a tree and it sees
  nothing, a press on an element it *does* know is still red.

Measured overhead of one pixel decision, same window: capture 85 ms + OCR 227 ms
= about **0.31 s** before any model is asked, and the same again for the second
look (section 6). With the caption role configured but refusing (the 400 in
section 4), the run still answered from OCR alone.

That run predates both the text channel and the checks in section 6, and it shows
it: it printed **red** for a pixel press, which nothing in the current path can
print. Today the same press would first refuse outright if the app were not in
front, and its verdict could come only from the window's words — a click that
changed no word reads `Result unverified`, with the two sets beside it. The
coordinates it printed (42.9 pt and 202.2 pt for a rectangle read in pixels) are
still right, and so is the 0.31 s.

## 6. The postcondition over pixels: the window's words

A pixel press has no element to watch, so the tree's `Verdict` cannot answer for
it. What pixels do have is text, and text is the one part of a capture that is
repeatable: read the same window twice with no click in between and the *lines*
come back the same (their boxes drift by a fraction of a pixel — section 2), while
a step that changes what the window says changes the words. So the second channel
is the set of words, and it keeps text only:

* **before** the click the window is captured and read anyway — ranking needs
  those lines, so the first set costs nothing extra;
* **after** the click the window is captured and read again, and the two
  `TextSet`s are compared: normalised lines (lowercase, runs of spaces collapsed),
  **sorted and deduplicated**, boxes dropped. Order, position and duplicates are
  deliberately gone — a scroll reorders the same words, and OCR drifts on case and
  spacing between two passes; neither may read as a step landing.
* One confidence floor guards both jobs (`see::usable_lines`: confidence at least
  0.5 and a rectangle of at least 1 px). A line the recogniser was unsure about
  may not rank *and* may not read as a change on the next pass, where it guessed
  differently. That is one function, used by both, and a test holds it.

The verdict, in one place (`run::took_effect`): **green only if the channel that
owns the press saw the step land.** For a pixel press that channel is the text,
and the text alone. `Signal::Changed` — a line appeared or a line left — decides
green. `Signal::Unchanged` (the same set, at least one line), `Signal::NoSignal`
(nothing was read on either side) and `Signal::OtherWindow` (the window that
answered is not the window that was clicked) decide nothing, so a press that hit
nothing, or hit something OCR cannot see, ends **unverified**. Two consequences,
both deliberate: a pixel press is never red, because no channel can prove a
negative and a red over pixels would be a claim about an element the tree never
knew; and an empty read is not evidence — `0 → 0` on both sides is unverified,
never green. A tree press keeps the tree's old semantics, including the red for a
silent no-op on an element it does know.

### Three ways this channel could have lied, and what closes each

These were review findings against the first version of the channel. Each is
closed by a check in the path, not by an argument in a comment, and each has a
test:

* **The click lands on whatever is in front.** A pixel press posts global
  coordinates, and 0.3 s or more pass between the capture and the click — a
  notification banner, a dialog or an alt-tab fits. `run::in_front` asks
  `frontmost_pid()` immediately before `click_at` and refuses when it is not the
  pid that was aimed at:

      Front    pid 92459 is in front, the click was for pid 679 — nothing
      pressed. Bring it forward and run again.

  Unknown counts as not in front: a check that cannot be made is a reason not to
  press. Every other click path in the codebase already asked this; the pixel
  path did not.
* **A green from another window's words.** `look_again` captures whatever window
  of that process is in front *now*, so a click that opens a document, or a person
  switching windows, would hand back another window's words — a set that differs
  from the first almost by definition, and one that would win a green for a click
  nobody can describe. `Capture` names its window, `Second` now carries the window
  that answered, and `see::compare_in` returns `Signal::OtherWindow` when the ids
  differ, whatever the counts say. Identity, not position: a window that moved is
  still the same window, so `WindowRef::same_window` compares id and pid while
  `same_place` — the question a click asks — compares the rectangle too.
* **A green from the tree.** `Verdict::ok()` counts `focus_changed`, and a pixel
  press happens precisely where the tree knows no candidate for the goal: a canvas
  in a page, an image-only label. On such an app, a click on a canvas that merely
  moved the keyboard focus printed `green — the tree moved`, for an element the
  tree never saw. `took_effect` now takes the kind of press and lets the tree
  decide only a tree press; for a pixel press the tree is printed as
  `Tree     same · context only, a pixel press is judged by the window's text`.

### What stays unverified by design

OCR is conservative, so these all work and all read as `Unchanged`:

* **A menu that opens with no new words.** Items already rendered but covered by
  another window become visible; the words were on screen and in the set before.
* **A selection, a focus ring, a toggle.** Clicking a file row in a Finder window
  highlights it and adds no text. A person sees the step land; the set does not.
* **A canvas, a game, a video.** The change is in pixels the set ignores by
  construction.
* **New text below the confidence floor**, or text the recogniser skips (rotated,
  under about 12 px, or in a script without a recognition model).
* **A step that opens a sheet or a panel as its own window.** The second read
  returns that window, the identity check refuses it, and a step that did land
  reads unverified. That is the price of the rule that matters more: a green can
  never come from words the clicked window did not say.
* **A surface that draws its new words more slowly than the capture that follows
  the click.** The second read happens as soon as the press returns, so a window
  that needs longer than that is read before it drew, and the press ends
  unverified. The remedy is to wait before the read, which costs the press the
  same again — not measured here, because it needs a click on a window that
  animates, and this machine's windows are in use.

None of these is a reason to loosen the rule: a "green" for a toggle that did
nothing is worse than an honest "unverified". What `--pixels` does instead is
print the two sets whenever it is not green and the two sets are comparable,
capped at 12 lines a side, so a person can see what it saw and judge it:

```text
Text     116 ms · 5 → 5 line(s) · +0 −0 · words +0 −0
         before 5 line(s) · after 5 line(s)
         before:
           000
           88
           ^
           stel
           ¡lues
         after:
           000
           88
           ^
           stel
           ¡lues
```

That block is the real output of two reads of a live window with no click between
them, and it is worth looking at for what it shows: the window was displaying a
bitmap at the time, so the "words" are recogniser fragments and the sets still
matched exactly. Two identical fragments would also have matched — which is the
point of the confidence floor and of this being a set, not a picture. The shape is
pinned by `run::tests::the_two_sets_print_side_by_side_and_capped`. Added and
removed lines are listed when there are any, and the `Text` line always carries
the line counts, the counts of added and removed lines, and the words that changed
across the whole window.

### What it costs

Second look, measured with `see::tests::probe_pixel_costs` (debug build, this
machine; medians of 5 or 7). A second look is capture plus OCR of the same window
shape:

| Window | Variant read | capture | OCR | total |
|---|---|---|---|---|
| 1512x949 pt, 3024x1898 px, 79 lines | whole window | 85.1 ms | 227.2 ms | **312.3 ms** |
| 920x436 pt, 1840x872 px, 90 lines | whole window | 16.7 ms | 162.4 ms | **179.1 ms** |
| same, same run | 690x261 pt, centred | 15.6 ms | 62.4 ms | 78.0 ms |
| same, same run | 400x300 pt, centred | 18.1 ms | 44.0 ms | 62.1 ms |
| same, same run | 920x200 pt, top strip | 11.2 ms | 41.2 ms | 52.4 ms |
| 656x422 pt, 1312x844 px, 246 lines (wrapped text) | whole window | 11.6 ms | 170.1 ms | 181.7 ms |

Two checks came with the findings above, measured with
`run::tests::probe_check_costs` (n = 40, medians, this machine):

| Check | What it reads | Median | Range |
|---|---|---|---|
| the app is still in front, before the click (`run::in_front`) | `frontmost_pid()` | 160.0 µs | 142.5 to 2767.0 µs |
| the same window answered (`see::compare_in`) | one window list (`focused_window`) | 159.8 µs | 143.3 to 2741.6 µs |

Together **0.32 ms against a 179 ms second look** — 0.2 per cent, under the noise
of the OCR. The window list is the call `still_there()` already makes before the
click, which is why the guard was only ever missing half of the question: the
same app in front, and the same window of it.

Across three runs on the 920x436 pt window the crop rows were 41.9 to 62.1 ms for
400x300, 51.3 to 78.0 ms for three quarters, and 52.4 to 60.7 ms for the top
strip, while the whole window in the same runs was 106 to 184 ms. OCR tracks
**pixels, not lines**: the rows above come out at 55 to 101 ms per megapixel
(1.60 Mpx → 162 ms, 0.72 → 62, 0.48 → 44, 3.02 → 227), which is why a crop is
cheaper in proportion to its area and why a text-heavy window with few words is
not cheaper at all.

One caveat on those numbers, because it is real: the windows on this machine are
in use by other work, and the Finder window used for the crop rows changed
content between samples (the crops in that run read 9, 7 and 5 lines while the
whole window read 90). The whole-window rows and the crops therefore do not all
describe the same picture. The ordering — crop three to four times cheaper than
the whole window — held in every run.

**The decision: the second look reads the whole window.** The crop saves about
two thirds of the OCR (62 ms instead of 179 ms on that window) and about a
hundred milliseconds on a press that already spends roughly 0.67 s on
measurement (312 ms first look, 44.8 ms click, 312 ms second look on the large
window). What a person gives up for it is the changes outside the crop: a menu
that opens beside the click point, a status line at the bottom of the window, a
dialog anywhere else. Each of those would read as "unchanged" and turn a step
that worked into "unverified". So the full window stays the default, and the crop
is available as `see::look_again(pid, Some(rect))` for a caller that knows where
the change must appear — a trade of sensitivity, never of safety: the crop cannot
make a step greener than the whole window would.

### Which runs predate these checks

* **Section 5's click.** It printed red for a pixel press, which the current path
  cannot print, and it had no frontness guard: had the app not been frontmost,
  the click would have landed elsewhere and the run would have reported on it
  afterwards. Its coordinates and timings stand; its verdict is the old rule's.
* **Every look number above.** The probe posts no click, so findings 1 and 2
  cannot bite it, and the block it printed came from a window that did not
  change, so the identity check would have passed. `Second` has gained the window
  since — a clone of data the capture already holds, not a measurable cost, and
  not measured.
* **The green of finding 3.** It was never observed live on this machine; it is
  reproduced as a table in `run::tests::the_tree_cannot_make_a_pixel_press_green`,
  over the same `took_effect` the path calls.

## 7. What is not measured here, and why

Later measurements (canvas press, no-tree app, whole-desktop throughput and the
keyframe scene line) are in section 8; the bullets below are the state of the
first packet and stay for the record.

* **A pixel press decided from caption elements.** The caption stage was measured
  end to end (section 4), but the press that would follow was not posted — the
  window belonged to another task and a press cannot be taken back. The ranking
  and the gate over pixel nodes are unit tests
  (`a_pixel_press_is_decided_by_the_same_ranker_as_the_tree`).
* **embed mode with a working image embedder.** The installed multimodal model
  answers without looking at the image (section 4). The guard refuses; nothing
  was measured against a server that embeds images.
* **The permission denial.** Accessibility and Screen Recording are granted for
  this shell, so `SourceError::PermissionDenied` could not be provoked. The
  mapping is a unit test and the message names `rustdive trust --ask`.
* **A click on a window with no Accessibility tree.** Every app on this screen
  that had a window also had a (small) tree, so the "unverified" branch was not
  exercised against a live click — only its condition (`snap_before.nodes`
  empty) is written and reviewed.
* **Small windows.** A window counts from 200x150 points, the same floor the tree
  read uses. A 128x110 pt window is therefore not captured at all — measured
  before that floor existed: a 256x220 px image with one line beneath the
  confidence floor, nothing to rank.
* **A live click judged by the text set.** No press was posted in this packet: the
  windows on this machine are in use by other work (a benchmark was flipping a
  Finder window and a TextEdit document between samples while section 6 was being
  measured), and a press cannot be taken back from them. So the second look is
  measured against live windows with the click left out, its output is the real
  block above, and the rules that decide green, unchanged and no-text are unit
  tests over sets. The cost of the press itself (44.8 ms) is from the run in
  section 5, which predates this channel.
* **A crop variant against the same picture as its full-window row.** The crop
  rows in section 6 come from runs in which the window's content changed between
  samples, so they are ranges. The ordering held every time; the exact
  millisecond-per-megapixel slope does not.
* **A second look while the window is being animated or scrolled.** No test drives
  a scroll under the second look, so "a scroll must not read as a step" is a
  property of the set comparison (order and position are dropped), not an
  observation.
* **The frontness refusal, live.** The only app on this screen with a window of
  at least 200x150 pt was also the frontmost one while this was written, so the
  refusal could not be reached without first taking the front from another
  worker's app. The decision is a unit test over a stub front pid
  (`run::tests::the_front_pid_decides_whether_a_pixel_click_is_posted`), and the
  wiring is one comparison immediately above `click_at`.
* **A press that opens a new window.** The `Signal::OtherWindow` path is tested by
  constructing the two `Second`s, not by clicking something that opens a document
  here — same reason, plus a press cannot be taken back from another worker's
  window.

## 8. Measured 2026-12-17: canvas press, no-AX tree, stream throughput

All three used the debug binary (`target/debug/rustdive`) on the M4, with the
local grounding role `ahmadwaqar/holo-3.1:4b-q4` (`RUSTDIVE_VISION_*`, kind
`ground`) and a fresh `bench/.build/CanvasFixture` per run
(`bench/canvas_fixture.swift`, 420×320 pt / 840×640 px borderless window, a
green circle and a red square drawn without text, a state file recording clicks
and which shape was hit). The goal was **"click the red square"**; the oracle
wrote `square_hits=1` from the app itself, independent of the verdict.

### 8.1 A canvas window whose AX node has no actions

The tree is one `AXWindow` with empty actions (the fixture overrides
`accessibilityActionNames`), so the ranker has no target and the pixel path is
the only one. OCR read 0 lines.

| Event | 1 | 2 | 3 | median |
|---|---|---|---|---|
| whole command (wall) | 1483 ms | 1477 ms | 1502 ms | **1483 ms** |
| grounding answer (`ground`) | 784 ms | 781 ms | 787 ms | **784 ms** |
| posted click (`Action`) | 108.0 ms | 108.0 ms | 106.1 ms | **108.0 ms** |
| post-check reading | 5.2 ms | 6.5 ms | 6.5 ms | 6.5 ms |
| oracle | `square_hits=1` | `square_hits=1` | `square_hits=1` | 3 of 3 |

The verdict was `unverified` each time (exit code 1) because there is no text to
compare before/after — an honest result: the click landed by the oracle and the
word-set check cannot prove it. Two captures + OCR passes cost 62/25, 48/21 and
53/25 ms before the model; the warm grounding call is 0.78 s.

### 8.2 A window that exposes no accessibility elements at all

`CANVAS_NO_AX=1` makes the fixture call `setAccessibilityElement(false)` on the
window and content view. `dump` then reads **1 node · depth 2 · 1 of 0 windows ·
0 targets** (an `AXApplication` root, 18.3 ms), and `run --pixels` still reaches
the pixel path: the tree says nothing, the screen is asked.

| Event | 1 | 2 | 3 | median |
|---|---|---|---|---|
| whole command (wall) | 1500 ms | 1545 ms | 1460 ms | **1500 ms** |
| grounding answer (`ground`) | 788 ms | 864 ms | 788 ms | **788 ms** |
| posted click (`Action`) | 125.4 ms | 111.5 ms | 107.6 ms | **111.5 ms** |
| post-check reading | 8.7 ms | 9.5 ms | 8.5 ms | 8.7 ms |
| oracle | `square_hits=1` | `square_hits=1` | `square_hits=1` | 3 of 3 |

Verdict again `unverified` (no text), exit code 1. With the package's default
vision kind (`caption`, `qwen3-vl:2b-instruct`) the same goal on this tree gave
`caption: the answer held no element` and did not click; a textless canvas needs
the grounding kind for this path.

### 8.3 `stream --desktop` throughput

`rustdive stream --desktop --seconds 6 --hz 10`, three runs on the desktop with
the fixture present (the 4.0 Hz clamp is built in — the summary says `up to 4.0
Hz`):

| Run | Frames | Wall | Held rate | Change events |
|---|---|---|---|---|
| 1 | 24 | 6.2 s | 3.9 Hz | 2 |
| 2 | 24 | 6.1 s | 3.9 Hz | 2 |
| 3 | 24 | 6.1 s | 3.9 Hz | 1 |

So whole-display capture + OCR + text hash + 16×16 grid sustains **3.9 Hz**
(period 0.25 s; each frame is ~0.25 s of work, not limited by `--hz 10`). A
silent desktop costs a frame but emits nothing after the first; change events
are 1–2 in 6 s.

### 8.4 A keyframe on a visual-only change (A1)

Animated canvas (`CANVAS_FLASH=1`, the circle toggles green/blue every 1.2 s,
still no text), `stream --pid P --seconds 9 --hz 1 --json`, vision role
`ahmadwaqar/holo-3.1:4b-q4`:

```
Stream   9 frame(s) in 9.0 s · 1.0 Hz held · 8 change(s)
{"added":[],"changed":true,"lines":[],"removed":[],"t":1057,"visual":true,"visual_diff":2.4,...}
...
{"event":"scene","pid":42220,"scene":"A blue circle and a red square are displayed side by side on a white background.","scene_ms":6084.5,"t":1057}
```

One scene question was asked at the first visual-only change (`t=1057 ms`), the
answer arrived **6084.5 ms** later (capture + PNG + the 4B vision model on the
warm Ollama), and the stream kept emitting frames while it waited — the scene is
a separate `scene` line, not a stall in the frame loop. At that measurement the
keyframe used the `vision` role and was capped at 3 per run; the 2026-12-18
change below moves it to an explicit `caption` role and removes the per-run cap
(one question in flight, at most one per 8 s). The model was the local
`holo-3.1:4b` (one-sentence description; a standalone warm call on the same image
took 2.87 s, the difference being the in-stream capture/PNG stack and cache
state). A configured `qwen3-vl:2b-instruct` caption call on the same image took
**18.6 s**, which is why the keyframe question runs on its own thread and is
rate-limited.

### 8.5 Separate caption role and default grounding (2026-12-18)

Role split on this MacBook:

```
rustdive config set --role vision  --url 127.0.0.1:11434 --model ahmadwaqar/holo-3.1:4b-q4 --kind ground
rustdive config set --role caption --url 127.0.0.1:11434 --model qwen3.5:4b
```

`vision` now defaults to `ground` when `kind` is omitted; the explicit `caption`
role is off by default and is the only role `stream` uses for `scene` sentences.
A grounding `vision` role never answers a scene description, and a legacy
`vision --kind caption` still works for element lists.

Standalone one-sentence description probe on a synthetic 640×480 PNG (blue bar,
green circle, red square, blue rectangle; Ollama `/v1/chat/completions`,
thinking off, same prompt as `Vision::describe`):

| Model | Cold | Warm | Answer |
|---|---|---|---|
| `qwen3.5:4b` | 5.15 s | **1.32 s** | "A dark blue bar at the top, a green circle on the left, a red square below it, and a blue rectangle at the bottom." |
| `qwen3-vl:2b-instruct` | 20.03 s | 1.55 s | "A dark blue bar at the top, a green circle, a red square, and a blue bar are visible on a light gray background." |
| `ahmadwaqar/holo-3.1:4b-q4` | 5.66 s | 0.97 s | "A green circle, red square, and blue rectangle are on a white background with a dark blue bar at the top." |

Live stream on the animated textless canvas (`CANVAS_FLASH=1`, circle toggles
green/blue every 1.2 s), `stream --pid P --seconds 22 --hz 2 --json` with the
role split above:

```
Stream   44 frame(s) in 22.2 s · 2.0 Hz held · 18 change(s)
{"event":"scene","pid":8997,"scene":"A green circle and a red square sit on a white background.","scene_ms":3249.5,"t":1564}
{"event":"scene","pid":8997,"scene":"A blue circle and a red square sit on a white background.","scene_ms":2717.3,"t":10155}
{"event":"scene","pid":8997,"scene":"A green circle and a red square sit on a white background.","scene_ms":674.9,"t":18223}
```

Three scene lines in 22 s, spaced by the 8 s gap, with no per-run cap; the frame
loop held 2.0 Hz and emitted 18 change lines while the caption worker waited
(3.25 s, 2.72 s, then **674.9 ms** warm). The `vision` role stayed on `ground`:
`see --pid P --goal "red square" --json` on the same fixture reported
`"asked":"ahmadwaqar/holo-3.1:4b-q4 · ground · 4070 ms"` on a cold image and
returned one element, with `"role":"127.0.0.1:11434 · ahmadwaqar/holo-3.1:4b-q4 · ground · config"`.
Successful scene sentences are stored beside the config (`scenes.json`) for
90 s; the composer joins up to three distinct recent ones with the desktop OCR
text before fencing the whole screen context as untrusted (unit-tested in
`stream.rs` and `hud.rs`). The workspace live panel runs `stream --json` and
parses text, visual-only and scene rows (`live.rs` tests).
