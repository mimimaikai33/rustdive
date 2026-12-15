# Voice: what is measured and what is not

First measurement series, base M4, macOS 27.2.1. The purpose is not to have a
number but to find the places where a number is missing.

## What is on this machine

| | Finding |
|---|---|
| System voices | **191**, German among them (Anna, Petra, Markus) |
| `whisper-cli` | installed, **no model** on disk |
| `ffmpeg`, `espeak-ng` | installed |
| Speech.framework | present, `de-DE` supports on-device |
| Microphone, speakers | present |

A complete voice dialog would be possible today with `say` plus Apple Speech,
without any download. See the next section, though.

## Measured: `say` with a file as the target

Sentence „Sortiere meine Downloads nach Datum" (sort my downloads by date),
voice Anna, 16 kHz mono. The block is verbatim output of the probe:

```
min 1022 ms · median 1036 ms · max 1042 ms     (n=5, nach Vorwaermen)
Audio            2,393 s
Echtzeitfaktor   0,494
```

**What this is not:** the time to the first sound. `say -o file` waits until the
whole sentence has been written. For a dialog what counts is when the first
sound leaves the speaker, and synthesis runs at twice the rate, so the first
sound is well before 1036 ms. This number is an upper bound, not an answer.

**What follows from it:** speech has to be streamed, not written as a finished
file. A sentence that only starts after the last word is a dialog with a pause.

## Measured: Apple Speech, on-device, German

Setup: a real `.app` bundle (`dev.rustdive.stimmprobe`), signed with the
Developer ID, launched through LaunchServices (`open -a`), not as a binary out
of `Contents/MacOS`. Permission granted once. The input was synthetic speech
(`say -v Anna`), three sentences.

```
de-DE verfuegbar · on-device ja · Autorisierung 3 (erlaubt)

Datei            Audio    A) erstes Teil  A) final   Faktor
w1  2,39 s       0,08x        145 ms      202 ms
w2  1,22 s       0,04x         35 ms       44 ms
w3  2,93 s       0,03x         31 ms       77 ms
```

All three transcripts were **word-perfect**, including umlauts and compounds.
The three phrases were the ones actually spoken:

* „Sortiere meine Downloads nach Datum" (sort my downloads by date)
* „Öffne Notizen" (open Notes)
* „Mach das Fenster größer und speichere die Datei" (make the window larger and save the file)

**What that says:** recognition itself is practically free. A 2.93 s sentence is
recognized in 77 ms, which is 38 times faster than real time. On a live stream
the compute time is therefore not the limit; the limit is that audio arrives in
real time. The item that counts in a dialog is only the end: **22 to 36 ms**
after the last piece of audio the final transcript is there. The estimate was
150 to 400 ms. So it is roughly **five to ten times better** than assumed.

### A mistake in my own setup

The line "turn silence: 22-36 ms" is **not** the turn silence. The program calls
`endAudio()` right after the last piece of audio, which tells the recognizer
explicitly "stop, close". What is measured is therefore the *forced*
finalization, not natural end-pointing.

The actual silence deadline is still open. To measure it you have to **feed
silence instead of closing**: after the last word, push another 1 to 2 seconds
of digital silence into the stream, omit `endAudio()`, and measure when the
recognizer reports `isFinal` on its own. Only that number says how long the tool
waits after the last word before it starts acting.

That is the next step, not a repetition of the last one.

### What follows for the architecture

Apple Speech is therefore proven: on-device, German, word-perfect, no download,
and the compute cost in a dialog is negligible. The price is the bundle
requirement and a one-time grant by the user.

The `whisper-cli` route is settled for the dialog: it needs no bundle, but it is
not a streaming recognizer and always computes a 30-second window. It stays for
batch work and as a fallback on systems without Apple Speech.

## Not measured, because not measurable at this point

**Apple Speech cannot be used from a command-line tool.** Two findings, both
reproducible:

1. A pure CLI process with `SFSpeechRecognizer` **crashes**. The framework
   requires a usage description, and that only exists in an app bundle, not in
   an executable without one.
2. With an embedded `Info.plist`
   (`-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist`) and signatures
   with the Developer ID the program does start, but it needs a **TCC grant that
   only a human can give**. A dialog on screen that no script answers.

That is not a matter of convenience but an ordering: **speech recognition can
only be measured once the menu-bar bundle exists.** The bundle is not just the
interface, it is the precondition for the permission, and therefore for every
number about recognition.

## What that means for the plan

The 300 ms turn silence, which I called the decisive unmeasured number, is still
unmeasured. It becomes measurable once one of these exists:

* an app bundle with `NSSpeechRecognitionUsageDescription` and a one-time grant
  by the user, or
* a Whisper model (`ggml-base.bin`, around 142 MB) with `whisper-cli`, which runs
  without any permission.

The second route is cheaper and more portable today, but it has a price that
`oss` already named: Whisper always computes a 30-second window. A 6-second
sentence therefore costs as much as a 30-second one, and real streaming with
end-pointing does not exist there, only partial results delivered afterwards.

## The next measurement

1. Fetch the Whisper model, run `whisper-cli` against the generated WAV files,
   measure the time to the first partial result and to the end. Reproducible
   without any permission.
2. Only once the menu-bar bundle exists: measure Apple Speech with
   `requiresOnDeviceRecognition` against the same files, once with permission,
   and put the two numbers side by side.
3. Treat turn silence separately. It is not a property of the recognizer model
   but of the end-point heuristic: how long after the last sound is waited
   before the sentence counts as finished. That can be measured with a WAV that
   has a real pause at the end, and is the only way to prove or disprove the
   300 ms.

## Reproducing

```sh
say -v Anna -o in.wav --data-format=LEF32@16000 "Sortiere meine Downloads nach Datum"
afinfo in.wav | grep -i duration
time say -v Anna -o /dev/null "Sortiere meine Downloads nach Datum"
```

The raw scripts of the first measurement lived in `/tmp/sptest` and are
deliberately not in the repo: they need an interactive grant and therefore do
not run in CI.

---

# Notification latency: failed twice, and what that says

## Attempt 1 — a process observes itself

A dedicated test app (button plus text field) registers an `AXObserver` on
itself, presses the button 40 times and measures the time from the return of
`AXPress` to the arrival of the notification. The block is verbatim output.

```
Registriert: 4 Benachrichtigungen
AXPress ausgeloest: 40
Benachrichtigungen empfangen: 0
```

The press arrives (the counter climbs to 40), registration succeeds for all four
notifications, and not a single one arrives. A process observing its own app is
not a measurement setup. The service is always a different process from the
observed app, and precisely that difference the first attempt left out.

## Attempt 2 — two processes, and the permission is missing

Target app in one process, observer in the other, as in reality. The observer
does not find the target app's elements:

```
Ziel-Elemente nicht gefunden (pid 3685)
```

That is not a question of code. `AXUIElementCopyAttributeValue` on a foreign
process requires the accessibility right; without it the call returns an error
and the search finds nothing. And the right hangs on the signature: an ad-hoc
signed program in `/tmp`, started from the terminal, is a different TCC subject
than the terminal.

## The common denominator

Two independent measurements failed at the same wall:

| Measurement | blocked by |
|---|---|
| Apple Speech (earlier) | bundle identity plus a one-time grant |
| Notification latency | accessibility right for an own, stable bundle |

Neither is a question of compute time or code but of identity and permission.
From that follows the order, and it is now proven instead of assumed: **the
bundle comes before the measurements, not after them.**

A side finding that supports the order of magnitude: the existing
0.06-0.07 ms rank times and 4.7 ms presses were measured in the terminal with an
inherited right. Whether they succeed the same way for an own bundle is
therefore not proven; it is the next number that falls after the bundle.

## What follows for the setup

The observer has to be its own signed bundle with a stable path and has to hold
the accessibility right. For the measurement that means:

1. Bundle at a stable location (not `/tmp`, not changing).
2. Sign with the Developer ID so that the designated requirement is bound to the
   certificate and the grant survives rebuilds.
3. Have it granted once.
4. Then 40 to 200 presses against the target app, timestamp of the notification
   minus the return of the press, p50 and p95.

Only after that is it decided whether the adaptive postcondition runs over an
`AXObserver` or over polling with an early exit. Both are buildable; only one is
fast.
