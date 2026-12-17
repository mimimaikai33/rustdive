# Text: what is measured and what is not

Reading the text of a window, typing into a field that was named by its name —
with a read-back that says whether the text arrived — giving a field the keyboard
focus without a click, and which strings the ranking reads when it looks for an
element by name.

Base M4, 16 GB, macOS 27.2.1 (26B131). Main display 3024x1964 px, that is
1512x982 pt at 2.00x. Every number below comes from `./target/debug/rustdive`,
never from the installed bundle. Reading happens in that process; typing goes
through the running service, which is the program that holds the keystroke
permission.

One thing holds for all of it: **the walk is the read.** A read is one
Accessibility walk of one window; the filtering, the JSON lines and the summary
cost so little that they disappear inside the measurement (see "What the Time
line does not include"). So the cost of `text` is the cost of the tree, and
nothing else.

The series were taken while other work was running on this machine — Finder
windows opened and closed underneath them. The item counts are named with every
number for that reason: a window with 1200 rows and a window with one row are
not the same measurement.

## What the tree offers, per app

Five findings that shaped the code, each from a real window:

| App | What the tree gives |
|---|---|
| Finder, list window | Each filename is an `AXTextField` whose **value** is the name and whose label is empty. Actions: `AXOpen`, `AXShowMenu`, `AXConfirm` — **no `AXPress`**. |
| Finder, toolbar | The search control is an `AXButton` with subrole `AXSearchField`, label „Suchen", action `AXPress`. A button that *opens* a search field is not a field; pressing it opens one. |
| Finder, search mode | The opened search field is an `AXTextField`, subrole `AXSearchField`, `label ""`, `value ""`, `identifier "_NS:122"`. **No `AXPlaceholderValue`** — the prompt is not in the tree at all (probe below), so the subrole is the only word it says about itself. |
| Safari, find bar | Same shape and the same gap: `AXTextField`, subrole `AXSearchField`, identifier `FindBannerSearchField`, and `AXPlaceholderValue` is absent. |
| Safari, a web page | A `<input placeholder>` and a `<textarea placeholder>` **do** carry `AXPlaceholderValue`; that is where the prompt source becomes real (see "The prompt"). |
| Electron app (pid 89983) | Two text nodes for the whole window: `AXWindow` and `AXGroup`, both named. No DOM: a Chromium app does not expose its content to this reader. |

### The five attributes of the two search fields, read one by one

Both are `AXSearchField`s, and neither publishes a prompt. Read with a
throwaway probe against the live element:

```
Finder:  AXRole AXTextField · AXSubrole AXSearchField · AXTitle None ·
         AXDescription None · AXValue Some("") · AXPlaceholderValue None ·
         AXIdentifier _NS:122 · AXRoleDescription "Feld für Suchtext"
Safari:  AXRole AXTextField · AXSubrole AXSearchField · AXTitle None ·
         AXDescription None · AXValue Some("") · AXPlaceholderValue None ·
         AXIdentifier FindBannerSearchField · AXRoleDescription "Feld für Suchtext"
```

So the earlier expectation — that the Finder search field's prompt would arrive
in `AXPlaceholderValue` — is **wrong on this system**: `NSSearchField` publishes
nothing, and the field is nameless in the tree no matter how many attributes are
read. What it does publish is its subrole, and that is what names it now (see
"The prompt" for the source order this produced).


## Reading the frontmost app

`./target/debug/rustdive text` with an Electron app in front. Window „KI-Video
Verbesserungen", **2 text items**, one window read of one:

```
n=4   26.97 · 29.58 · 29.79 · 39.05 ms      min 26.97 · median 29.58 · max 39.05
```

One run in full:

```
Time     32.54 ms
  of it  frontmost 13.0 · create 0.0 · windows 17.8 · walk 1.1
```

Two things are worth naming. 13.0 of the 32.5 ms are the frontmost lookup —
`text` without `--pid` asks the window list which app is in front, and that is
not free. And a run taken while the Electron app was still coming to the front read Finder
instead: "the frontmost app" is a race by nature, which is why `--pid` exists
and why the summary always names the app it read.

## What a real page costs (Safari)

The same command with Safari in front, a web page (a GitHub repository page) with
a full tree: **721 text items**, 288 of them labelled, 1 window of 1.

```
n=5   170.41 · 155.10 · 156.52 · 157.81 · 155.56 ms    min 155.10 · median 156.52 · max 170.41
  of it  frontmost 10.5 … 11.9 · windows 13.8 … 22.8 · walk 128.4 … 135.9
```

This is the number to carry away: 721 pieces of text out of a WebKit page cost
about 156 ms, and 10 to 12 ms of that is finding out which app is in front. The
Electron case above is cheap because a Chromium app hands out two nodes, not because
reads are cheap.

## Reading one window of an app that has seven

`./target/debug/rustdive text --pid 679`, a Finder window holding one file.
**65 text items**, 1 of 7 windows read:

```
n=5   67.46 · 67.93 · 56.81 · 50.33 · 50.82 ms     min 50.33 · median 56.81 · max 67.93
  of it  windows 13.1 … 21.6 · walk 37.1 … 50.6
```

The `windows` phase (13 to 22 ms) is what it costs to find out which window has
the focus; the walk (37 to 51 ms) is the window itself.

Now the same window with a folder that holds 1200 empty files. **1203 text
items**, and the walk hits the 3000-node cap — `text` says so:

```
n=5   2151.59 · 2257.23 · 2347.37 · 2365.18 · 2536.05 ms   min 2151.59 · median 2347.37 · max 2536.05
  of it  windows 13.8 … 26.0 · walk 2134.3 … 2520.0
```

```
Text     1203 items · 22 with a label · 1181 with a value · 1 focused · 1 of 7 windows
WARNING  tree incomplete — text may be missing
```

**What this is not:** 1203 is a lower bound. The window had 1200 rows and the
walk stopped at the cap, so the tail of the list was never read; the summary's
warning is the only honest part of that count. A large Finder window cannot be
read completely by this reader at all — the cap is 3000 nodes and one row costs
two to three.

## `--focus` costs what a full read costs

Same one-file window, `text --pid 679 --focus`:

```
n=3   49.56 · 50.56 · 52.29 ms
```

Against 50.33 to 67.93 ms for the whole read of the same window. Focus does not
make the read cheaper: `--focus` reads one window tree either way, and the filter
afterwards is what the numbers cannot separate.

On the 304-item Finder window measured earlier (one run each): 798.51 ms for the
full read, 905.60 ms for `--focus`. The difference is the machine's noise at that
moment, not the filter — presented here only so nobody reads a saving into it.

## `--limit` cuts the output, not the read

Same 1200-file window:

```
./target/debug/rustdive text --pid 679 --limit 5
Time     2242.26 ms        (wall 2.28 s)
Shown    5 of 1203 (--limit 5)
```

Five lines out, 2242 ms spent: the walk is the price and `--limit` does not
touch it. The two numbers exist so that a truncated list cannot be mistaken for
a complete one — 5 lines and a note saying they are 5 of 1203, never 5 lines
that look like everything.

## What the `Time` line does not include

`Time` is measured around the capture, before the first line is written. The
rest — process start and writing the lines — is only visible against the wall
clock. On a Finder window with 1182 rows, both taken in the same five runs:

```
Time  2305.88  2051.18  2101.32  1969.76  2105.89 ms
wall     2.35     2.09     2.13     2.00     2.14 s
delta      44       39       29       30       34 ms
```

30 to 45 ms for 1182 JSON lines, and part of that is the process starting. The
extraction sits inside that difference and was not separated from it.

## Typing, plain form, with a read-back

Finder, a folder with one file, search field open and focused. Three runs of
`type --pid 679 --text "Abcde" --verify`, the field cleared between them with
five backspaces:

```
5 characters in 1.5 ms      wall 0.21 s      verified: true (the text is appended to the old value)
5 characters in 0.8 ms      wall 0.18 s      verified: true (the text is appended to the old value)
5 characters in 1.0 ms      wall 0.17 s      verified: true (the text is appended to the old value)
```

The millisecond figure is the service's own: the time between posting the
events and returning. The wall clock holds what the comparison costs — one tree
before, one tree after — so 170 to 210 ms for a small window, of which the
keystroke is about a millisecond.

Every run was checked a third time, outside the tool:

```
$ ./target/debug/rustdive text --pid 679 --focus --json
{"focused":true,"identifier":"_NS:122","label":"","rect":{…},"role":"AXTextField","value":"Abcde"}
```

## Typing, field form

`type --pid 679 --field "Abcde" --text "Fgh" --verify`, the same search field —
resolved by the value it already held:

```
Field    TextField "" · value exact · 1992,396 484x76 · id 3521526598813514177
Focus    already focused · confirmed true
Typed    3 characters in 1.0 ms
Value    before "Abcde" → after "AbcdeFgh"
verified: true (the text is appended to the old value)
```

Wall clock 0.19 s. One earlier run of the same command, before the focus line was
worded this way, gave 3 characters in 0.7 ms with the same result.

## The guard: a field that does not take the focus

The case the whole design is for. A Finder list row whose filename is
`probe.txt`:

```
$ ./target/debug/rustdive type --pid 679 --field "probe.txt" --text "zzz" --verify
Field    TextField "" · value exact · 1156,554 122x36 · id 14435968053722918052
Focus    click · confirmed false
The field did not take the focus — nothing typed: the keystroke
would go to whatever holds it now.
                                                              (exit 1)
```

The click selected the row; the keyboard focus went to the `AXCell`, not to the
text field, and the fresh tree said so. Nothing was typed, and the file was
still `probe.txt` afterwards. Without that check the three characters would have
landed in the Finder window as type-select — at best a jumping selection, at
worst the beginning of a rename.

## A verification that reads nothing

Plain form, the keyboard focus on a Finder row cell rather than in a field:

```
$ ./target/debug/rustdive type --pid 679 --text "zzz" --verify
3 characters in 3.6 ms
Focus    Cell "" · 2034,552 194x40
Value    before (unreadable) → after (unreadable)
verified: unverified (the value before typing could not be read: Cell "" · 2034,552 194x40)
                                                              (exit 1)
```

The keystroke was posted and the row takes no text: there is no value to compare,
so the answer is `unverified` and the exit code is 1. A green check here would be
the one lie this command must never tell.

## The app is not in front

With an Electron app in front, `type --pid 679 --text Q --verify`:

```
The service could not type: The app in front is pid 89983, not 679 — nothing typed.
Bring 679 to the front and try again.
verified: unverified (the value before typing could not be read: Cell "" · 1064,616 1426x0)
                                                              (exit 1)
```

The service refuses before an event exists — the check is its own, not the
client's — and the read-back then has nothing to compare, because bringing
another app to the front moved Finder's own focus to a row.

## The prompt: where it is published, and what names the rest

`AXPlaceholderValue` is now one of the twelve attributes the walk asks for in a
single call. It is folded into the node's **label** — after `AXTitle` and
`AXDescription`, and it stays there after something has been typed.

The decision matters in one case: a node's ID is derived from its label, so a
prompt that disappeared with the content would give the same field a new identity
at the very moment somebody types — after the handle for it was taken. The prompt
belongs to the field, not to what is in it. Where the two really differ, the
reader tells them apart by the value: an empty field *shows* its prompt, a filled
one shows its content, and `rustdive type --field` reports the source it really
is (`prompt` or `label`).

What it names, measured on a local page with three controls:

```
$ ./target/debug/rustdive text --pid 92459 | grep -E "TextField|TextArea"
TextField    "Search the web" · 96,548 672x60
TextArea     "Your message" · 96,638 664x134
StaticText   = "Your message" · 108,644 148x28
TextField    "Ignored placeholder" = "already typed" · 96,808 672x60
```

The first two were nameless before this change — empty value, no title — and the
last row shows why the fold does not depend on the value: WebKit keeps
`AXPlaceholderValue` once the field has text, and the reader keeps the name.

The Finder and Safari search fields publish no prompt at all (measured one
attribute at a time, above), so the prompt source could not close that case. The
source that does is the **subrole**, which both of them carry: `AXSearchField`,
stripped of its prefix and matched like any other string. The order of sources is
therefore

| source | kind | why here |
|---|---|---|
| `label` / `prompt` | label | the word on the control; a prompt is the same word before it has content |
| `identifier` | identifier | an anchor, invisible to the person |
| `value` | value | what is inside the field |
| `subrole` | subrole | the kind of control — the only word left when the platform publishes nothing else |

and a match's *completeness* still comes first: an exact match on a weaker source
beats a contained match on a stronger one. At equal strength a name beats a kind,
so a field that says "Search" on its face wins over any search field in the
window, and two search fields with no names are an ambiguity that is refused, not
a coin flip.

End to end, one after the other:

```
$ ./target/debug/rustdive type --pid 92459 --field "Search the web" --text rust --verify
Field    TextField "Search the web" · prompt exact · 96,548 672x60 · id 17527183558834146923
Focus    AXFocused write · confirmed true
Typed    4 characters in 1.4 ms
Value    before "" → after "rust"
verified: true (the text is appended to the old value)

$ ./target/debug/rustdive type --pid 679 --field search --text x1 --verify
Field    TextField "" · subrole contains · 2050,454 484x76 · id 3521526598813514177
Focus    already focused · confirmed true
Typed    2 characters in 1.2 ms
Value    before "" → after "x1"
verified: true (the text is appended to the old value)
```

Neither needed a click: the first is a WebKit input whose prompt names it, the
second the Finder search field named by its kind.

## Giving a field the focus without a click

Three ways in, in this order, and the answer is checked after each of them by
asking the app which element holds the keyboard focus (`AXFocusedUIElement`, two
round trips; see the cost below):

1. **`AXFocused = true`** written on the element — the same attribute the walk
   reads, so the write and the check speak about the same thing.
2. **`AXPress`**, only when the element offers exactly that. `AXOpen` and
   `AXConfirm` are never used: in the Finder a filename field offers those, and
   one opens the file while the other commits the row.
3. **A click** at the centre, the way a person would.

**What the write is worth, measured.** On a **WebKit text area it works**: after
the write, the app named an element with this role, this name and this rectangle
as the one holding the keyboard focus, and the typing that followed landed in it.
On a **Finder list row it does not**: `AXUIElementSetAttributeValue` answered `0`
in 0.044 to 0.053 ms — the only place the write itself was timed — and the app's
focused element stayed the `AXOutline "Listendarstellung"`: the whole list, not
the field. `AXConfirm` on the same element was acknowledged and changed nothing
either. The click then selected the row and left the focus on the cell.
So the row's filename field cannot be given the keyboard focus from outside on
this system, and `type` says so instead of typing:

```
$ ./target/debug/rustdive type --pid 679 --field "probe.txt" --text zz --verify
Field    TextField "" · value exact · 1214,612 122x36 · id 1880770089817639467
Focus    AXFocused write, then click · confirmed false
The field did not take the focus — nothing typed: the keystroke
would go to whatever holds it now.
                                                              (exit 1)
```

The file was still `probe.txt` afterwards, and nothing was typed.

### The brake is asked before every way in, not only before the typing

A click is a real event on the person's screen, and it used to be posted even
when the tool was stopped: the brake reached `serve::type_text` and the keystrokes
were refused, but the focus click had already happened. The brake is read before
each of the three ways in now — the write, the press and the click — because each
of them changes something. The step that was refused is named in the `Focus`
line. Measured with the brake planted during the walk, `HOME` pointed at a scratch
directory so the machine's own brake stayed untouched:

```
$ ./target/debug/rustdive type --pid 679 --field f1.txt --text zz --verify
Field    TextField "" · value exact · 1214,612 72x36 · id 17705854203946093894
Focus    AXFocused write refused — the brake is set · confirmed false
Stopped — nothing typed. Clear it with `rustdive stop --clear`.
                                                              (exit 1)
```

The same command with the brake clear is the row case above
(`AXFocused write, then click · confirmed false`) — so the line comes from the
stop, not from the row being unfocusable. The window this closes is the one
between the brake check at the start of the command and the event: the walk of a
Finder window with 1200 rows takes **2226.6 ms** (measured), which is time in
which a stop can arrive and used to be ignored.

## The focus a node claims and the focus the app has

The reason the check comes *before* the keystroke and not after: a node's
`focused` flag is what the app says about its own elements, and it can be wrong
about the keyboard. Measured in Safari with the text page open and the address
bar focused by ⌘L:

```
focused_state (the app's AXFocusedUIElement): AXTextField "Intelligentes Suchfeld"
tree nodes with AXFocused:                    AXTextArea "Your message"   ← the web view's own claim
                                              AXTextField "Intelligentes Suchfeld"
```

Three `type --field "Your message"` runs that believed the tree printed
`verified: false` — and the measured effect was that the characters landed in the
address bar, not in the text area (the address field's value was `"y"` after
them). With the check first, the same scenario reads:

```
Focus    AXFocused write, then AXPress · confirmed true
Typed    1 characters in 1.2 ms
Value    before "halloW1W2QQQxxxz" → after "halloW1W2QQQxxxzq"
verified: true (the text is appended to the old value)
```

The write alone did not move the keyboard out of the AppKit address field; the
`AXPress` after it did — that is the fallback earning its place. The check costs
two round trips, measured at 0.094 ms warm and 1.147 ms on the first call in a
process.

## A read-back can arrive before the text

Posting a keystroke is not delivering it. The service returns from `CGEventPost`
in about a millisecond and the app has not finished with the key at that point:
measured with a probe that posted one character and then polled the field's
`AXValue`, the new value was there **0.2 to 0.3 ms after the posting call
returned**, and the posting call itself took 108 to 115 ms. From the service's
side — a different process, warm — the same post returns in about a millisecond,
so the value can arrive 100 ms after `Typed … in 1.2 ms` has been printed.

One read at that moment saw the old value and reported

```
Value    before "" → after ""
verified: false (the value did not change)
```

for a text that was in the field a moment later (`TextArea "Your message" =
"hallo"` when read afterwards).

The read-back now reads the element's `AXValue` directly — one round trip plus
the identity check, instead of a tree — and repeats it 10 ms apart for at most
200 ms, stopping at the first value that differs from the one before typing. In
three runs of the case that used to fail (⌘L into the address bar, then type into
the text area) it needed **two reads, 12 to 16 ms including the reads**, and the
comparison passed each time:

```
Focus    AXFocused write, then AXPress · confirmed true
Value    before "halloW1W2QQQxxxzqmm" → after "halloW1W2QQQxxxzqmmk"
verified: true (the text is appended to the old value)
```

Every read goes to the app, so a keystroke that never arrives still ends as "the
value did not change" — the wait only decides *when* the last honest answer is
taken, never what it says.

## What the twelfth attribute costs

A twelfth name in the same `AXUIElementCopyMultipleAttributeValues` call, not a
twelfth call. Both directions measured.

**One element, one batch, 200 reads of each, interleaved** (a throwaway probe on
a live element):

| app | eleven attributes | twelve attributes | difference |
|---|---|---|---|
| Safari, one element | 0.0452 ms · 0.0453 ms | 0.0467 ms · 0.0468 ms | +1.5 µs (+3.3 %) |
| Finder, one element | 0.0770 ms · 0.1095 ms | 0.0794 ms · 0.1146 ms | +2.4 µs · +5.1 µs |
| Finder, one element, third run | 0.4255 ms | 0.3916 ms | −34 µs — noise, "twelve" came out faster |

**Whole walks, the old reader and the new one interleaved**, alternating which
one runs first, one warm-up each, on the three windows of this document:

| window | items | walk before (median) | walk after (median) | paired difference, median of 9 (or 7) rounds |
|---|---|---|---|---|
| TextEdit, one document | 5 | 9.2 ms | 9.2 ms | 0 ms |
| Safari, GitHub page | 837 | 267.2 ms | 271.6 ms | +4.4 ms |
| Finder, 1200 rows (capped at 3000 nodes) | 1202 | 2707.7 ms | 2601.7 ms | +63.9 ms, range −1475 to +847 |

The two small windows show nothing, which is what 1.5 to 5.1 µs times a few dozen
nodes should show. The Finder window's own runs spread over 2.4 to 5.6 seconds,
so the attribute is not separable from the app's own noise there; 3000 nodes at
the measured 1.5 to 5.1 µs per element would be 4.5 to 15 ms — below the spread
of one and the same window on this machine. **Not measured:** a window whose walk
is quiet enough for that difference to rise above the noise, and a walk in a
release build.

## Naming an element: what the ranking reads

Path 1 used to read two strings per element — `label` and `identifier`. The
platform keeps its names somewhere else. Measured on the three windows below: in
a Finder window with 1200 rows, **3 of 918** rankable elements carry a label and
**291** carry their file name in `value`; TextEdit's document text is a `value`
as well, and a control whose face is a glyph has only a `subrole`.

The four sources, strongest first, and the reason for each:

| source | what it is | why in that place |
|---|---|---|
| `label` | `AXTitle`/`AXDescription` | the word the app puts on the control, and the one a person reads off it |
| `value` | `AXValue` | for a row, a cell, a text view or a slider it is the *only* name there is. A ranking answers "what did the person see", and a value is on the screen |
| `identifier` | `AXIdentifier` | exact and invisible: a developer's anchor, not a name anybody reads |
| `subrole` | e.g. `AXCloseButton` | a kind, not a name — every row of a table shares `AXOutlineRow` — so it counts last, and only for an element that has no other name at all |

Two rules ride along with it, both measured below:

* **exactness** — a name that *is* the goal beats a name that merely contains it
  (+60). Without it, "f1.txt" is a search for "txt", which 291 rows answer to.
* **the tie-break** moved from the label's length to the length of the name that
  matched: for a row the label is empty, and "shorter label" would have meant
  "no name at all".

A goal word of two characters that holds a digit stays a word (`f1`, `A4`, `4K`);
one that does not is a stop word as before.

The weights add up — 40 for a label, 35 for a value, 30 for an identifier, 20 for
a subrole, per matched word or once for the two anchors — so at equal strength a
label cannot lose to a value. Corroboration still counts, exactly as label and
identifier already combined before this change: an element that carries the name
in two places outranks one that carries it in one.

Nothing can lose: every term is an addition, so **no candidate of the three
windows ended up with fewer points than before** (checked over all 273 goals, 0
cases). Reordering is therefore always a gain — exactness, a value, a subrole, or
a two-character word that used to be dropped, and it moves the answer towards the
element the person named.

### What became nameable

The pool is what path 1 may ever propose: enabled, with actions, with an area.

| window | nodes | pool | label | value | identifier | subrole | nameable **before** | nameable **after** |
|---|---|---|---|---|---|---|---|---|
| Finder, 1200 files (walk capped at 3000) | 3000 | 918 | 3 | 291 | 5 | 313 | **5** | **608** |
| Safari, a GitHub repository page | 1355 | 936 | 269 | 25 | 21 | 114 | **269** | **399** |
| TextEdit, one open document | 13 | 6 | 1 | 1 | 3 | 4 | **3** | **6** |

### Goals that resolved, and goals that moved

The same frozen tree, the old rule and the new one. `—` is "no candidate with a
literal signal". Seven of these rows were also run against the binary twice — once
with the old source list built into it, once with the shipped one (`Code`,
`Go to file`, `f77.txt`, `f1.txt`, `row`, `Rechnung`, `pruefen`); the rest come
from the frozen trees by the same rule. `f1.txt` is the one row where the live
"after" differs: by the time the new binary ran, the front Finder window was a
different folder, and the goal — naming a file that is not there — returned a row
that merely shared `.txt` at 45, which is the hazard written down below.

| goal | before (score · role · name) | after |
|---|---|---|
| Finder `f77.txt` | — | 140 · TextField · `f77.txt` |
| Finder `f1.txt` | — | 140 · TextField · `f1.txt` |
| Finder `row` | — | 20 · Row · `AXOutlineRow` |
| Finder `Listendarstellung` | 60 · Outline · `Listendarstellung` | 120 · Outline · `Listendarstellung` |
| Finder `Papierkorb` | — | — |
| Safari `Code` | 65 · Link · `Code` | 125 · Link · `Code` |
| Safari `Go to file` | 65 · **Button · `Edit file`** | 115 · ComboBox · `Go to file` |
| Safari `Contributing` | 65 · Link · `Contributing` | 125 · Link · `CONTRIBUTING.md` |
| Safari `Forks` | 65 · Link · `0 forks` | 100 · Heading · `Forks` |
| Safari `IMG_2857` | — | — (the file is not in this window) |
| TextEdit `Rechnung` | — | 55 · TextArea · the document text |
| TextEdit `pruefen` | — | 55 · TextArea · the document text |
| TextEdit `notiz` | 40 · Window · `notiz.txt` | 40 · Window · `notiz.txt` |

`Papierkorb` and `IMG_2857` stay empty: the Trash row of the sidebar is not in
the pool, and the file is in no window on this machine. The gap was closed where
the name is on screen, not everywhere.

### Nothing that was right became wrong

The strict test: **every label of the Safari pool used as a goal** (269 of them),
top candidate before against top candidate after, by node id.

```
269 goals   same top node 239   different 30   lost (had one, now none) 0
```

All 30 go to the element whose name *is* the goal: 14 are a `Permalink: …` link
giving way to the heading it belongs to, and 16 are a partial name giving way to
the exact one — `macos` → `macOS 13+`, `Contributing` → `CONTRIBUTING.md`,
`bemlerlabs` → `@bemlerlabs`, `Edit file` → `Go to file`, `0 forks` → `Forks`.

Deeper in the list the order also moves: of the 226 goals with more than one
candidate in common with the old list, 79 come back in a different order. 48 of
those are the exact-name rule applied further down; the rest are candidates that
gained a word (`Rust 84%` now matches two words instead of one, because `84` is a
token) or a value. No candidate was demoted — see the arithmetic above.

### Where a value makes it ambiguous

Two measured cases, and the preview now says so out loud:

```
./target/debug/rustdive plan --pid 679 "row"
Path 1   heuristic, without a model
         the best score 20 is shared by 311 candidates — a name, not an answer
1. [ 20] Row  "AXOutlineRow" · subrole
```

`row` was nothing before and is 311 equally ranked rows now — the subrole names
the kind, and there are 311 of that kind. The same shape appears for a file that
is *not* in the window:

```
plan --pid 679 "f999.txt"
         the best score 45 is shared by 291 candidates — a name, not an answer
1. [ 45] TextField  "f1.txt" · value
```

291 rows share `.txt`, so a goal naming an absent file now yields a plausible
row instead of nothing. The tie line is the honest part of that answer, and the
count is printed from the full list, not from the five shown.

A tie is not acted on. `run`, `task` and `do` stop before the gate and before any
press, name what they saw and say what to do instead; the service resolves with
the same function, so a goal that ties there comes back as a refusal and not as a
target. Measured through `task` on a Finder window whose rows all scored 20:

```
$ ./target/debug/rustdive task --pid 679 row
Step 1/1  "row"
  Goal     24 element(s) score 20 alike — that is not one answer
  Among    24 element(s), all called Row "AXOutlineRow"
  Do       name one of them by something only one of them carries, or run `rustdive plan` to look
  Chain stops at step 1 of 1.

Chain   0 of 1 green, not one element · stopped at step 1 (ambiguous) · 70.2 ms
```

### The gate is untouched

Naming does not decide. The newly reachable elements are gated by role, actions
and rectangle exactly as before:

| element | how it became reachable | gate |
|---|---|---|
| Finder file field | `value` (exact) | `AXOpen AXShowMenu AXConfirm` · **irreversible → preview** |
| TextEdit document | `value` | `AXShowMenu` · compensable → allow+undo |
| Finder table row | `subrole` | `AXShowDefaultUI` · **unknown → ask** |

### What the extra sources cost

Path 1 is still the cheap path, but no longer free: a tree in which every row has
a name is a tree with thousands of candidates to build and sort. Release build,
51 runs of the same call, median:

| tree | candidates | before sources | after sources |
|---|---|---|---|
| 3030 nodes, every row named (built for this) | 0 → 3000 | **47 µs** | **2608 µs** (p90 3192) |
| Finder, 1200 rows, live | 918 | not measured on this tree | 2.3 – 4.8 ms (n=8) |

Path 2's embedder, measured once on the same machine while its page was up:
`70.0 ms · dimension 768 · embeddinggemma:300m`. So path 1 is still more than ten
times cheaper on the worst screen measured — and the figure in the module comment
was replaced by these, because "17 to 73 µs" was true of the old rule only.

### Path 2 now names an element the same way

`embed_text` used to prefer `identifier` over `value`; both paths now take the
name from `name_of`, in the same order, so the two can be compared at all. The
pool (`semantic_pool`, 48 entries) changes at its edges:

| window | pool before | pool after | what entered |
|---|---|---|---|
| Finder, 1200 rows | 48 entries, first `TextField: f145.txt` | 48 entries, first `Row: OutlineRow` | one row kind, deduplicated by text |
| Safari | 48 entries | 48 entries | one `Group: CodeStyleGroup` |
| TextEdit | 3 entries | 6 entries | the three glyph buttons, now named `Button: CloseButton`, `Button: MinimizeButton`, `Button: FullScreenButton` |

## A password field, measured on a fixture (2026-12-17)

A synthetic AppKit window with an `NSSecureTextField` holding `hunter2secret`:
the tree reports role `AXTextField`, subrole `AXSecureTextField`, label
`Password` (the prompt), and an `AXValue` of 13 masked bullets (`U+F79A`) —
AppKit masks it, the clear text never appeared. RustDive now clears the value
at capture (`ax.rs`), so `dump` prints `"value":""`, `text` prints
`TextField "Password" = •••• (secure, hidden)`, and `type --field Password
--confirm` refuses with exit 1 before any focus write. Plain `type --text`
still works on a field focused by hand; a secure field reads back as
unreadable, never as verified.

## What is not measured, and why

| Not measured | Why |
|---|---|
| `verified: false` on a real app | It needs a focused element that reports a value and then swallows keystrokes. Nothing reachable on this machine does both: the fields either take the text (verified true) or refuse the focus (unverified). The comparison is covered by unit tests. |
| `AXPress` as a focus action, on its own | It was only reached as the second step, on a WebKit text area whose write alone did not take the keyboard out of the address field; what it cost and what it returned there was not timed separately. |
| The ambiguity refusal against two real fields | No two fields on this machine answer to the same name. Both the tie and the order (exact before contained, label before identifier before value before subrole) are covered by unit tests. |
| Xcode, Notes, Mail, and every other app | Not read. The cost of a window is the cost of its rows, so a number guessed from the four apps above would be cheap and dishonest. |
| Per-item extraction cost | Folded into the 30 to 45 ms wall-clock difference above; not separated. |
| Anything on Linux | The reader is `AXUIElement`; the Linux module has no tree reader to measure. |
| What path 2 *answers* after the pool changed | The pool of the two windows was counted (§ Path 2), but which candidate the embedding picks needs a judged answer, and a single embedding call is not evidence of that. Not measured. |
| `AXPlaceholderValue` on an AppKit text field | Both AppKit search fields that could be reached (`NSSearchField` in Finder and in Safari) publish nothing; whether some AppKit text field publishes a prompt was not found on this machine. |
| The publish lag on a second engine | Measured on WebKit (0.2 to 0.3 ms after the posting call returns). AppKit fields were all already focused and fast, so their lag was not measured, and the 200 ms bound of the read-back rests on one engine. |
| A focus write on any app but Safari and Finder | Two elements were tried: a WebKit text area (write works) and a Finder list row (write acknowledged and ignored). Notes, Mail, Xcode and the rest are not read. |
| The click fallback that *succeeds* | The click was only reached on the Finder row, where it selects the row and leaves the focus on the cell (measured above). No case was found where a click is what finally takes the focus. |
| An app whose names stand in a source I did not read | `AXHelp`, `AXRoleDescription`, tooltips: not fetched, so not measured. |
