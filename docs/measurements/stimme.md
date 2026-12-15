# Stimme: was gemessen ist und was nicht

Erste Messreihe, M4 Basis, macOS 27.2.1. Der Zweck ist nicht, eine Zahl zu
haben, sondern die Stellen zu finden, an denen eine Zahl fehlt.

## Was auf dem Rechner da ist

| | Befund |
|---|---|
| Systemstimmen | **191**, deutsch dabei (Anna, Petra, Markus) |
| `whisper-cli` | installiert, **kein Modell** auf Platte |
| `ffmpeg`, `espeak-ng` | installiert |
| Speech.framework | vorhanden, `de-DE` unterstuetzt On-Device |
| Mikrofon, Lautsprecher | vorhanden |

Ein vollstaendiger Sprachdialog waere mit `say` plus Apple Speech heute
moeglich, ohne Download. Siehe aber den naechsten Abschnitt.

## Gemessen: `say` mit einer Datei als Ziel

Satz „Sortiere meine Downloads nach Datum", Stimme Anna, 16 kHz mono:

```
min 1022 ms · median 1036 ms · max 1042 ms     (n=5, nach Vorwaermen)
Audio            2,393 s
Echtzeitfaktor   0,494
```

**Was das nicht ist:** die Zeit bis zum ersten Laut. `say -o datei` wartet,
bis der ganze Satz geschrieben ist. Fuer einen Dialog zaehlt, wann der erste
Laut im Lautsprecher liegt — und die Synthese laeuft mit doppelter
Geschwindigkeit, also ist der erste Laut deutlich frueher als 1036 ms. Diese
Zahl ist eine Obergrenze, keine Antwort.

**Was daraus folgt:** Sprache muss gestreamt werden, nicht als fertige Datei.
Ein Satz, der erst nach dem letzten Wort beginnt, ist ein Dialog mit Pause.

## Nicht gemessen, weil nicht messbar an dieser Stelle

**Apple Speech laesst sich nicht von einem Kommandozeilenwerkzeug benutzen.**
Zwei Befunde, beide reproduzierbar:

1. Ein reiner CLI-Prozess mit `SFSpeechRecognizer` **stuerzt ab**. Das
   Framework verlangt eine Nutzungsbeschreibung, und die gibt es nur in einem
   App-Bundle, nicht in einem ausfuehrbaren Programm ohne Bundle.
2. Mit eingebetteter `Info.plist`
   (`-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist`) und
   Signaturen mit der Developer ID startet das Programm zwar, braucht aber
   eine **TCC-Freigabe, die nur ein Mensch erteilen kann**. Ein Dialog auf dem
   Bildschirm, den kein Skript beantwortet.

Daraus folgt keine Bequemlichkeit, sondern eine Reihenfolge: **die
Spracherkennung kann erst gemessen werden, wenn es das Menueleisten-Bundle
gibt.** Das Bundle ist nicht nur die Oberflaeche, es ist die Voraussetzung
fuer die Berechtigung — und damit fuer jede Zahl zur Erkennung.

## Was das fuer den Plan bedeutet

Die 300-ms-Turn-Stille, die ich als die entscheidende ungemessene Zahl
bezeichnet habe, ist weiter ungemessen. Sie wird messbar, wenn eines von
beidem da ist:

* ein App-Bundle mit `NSSpeechRecognitionUsageDescription` und einer
  einmaligen Freigabe durch den Benutzer, oder
* ein Whisper-Modell (`ggml-base.bin`, rund 142 MB) mit `whisper-cli`, das
  ohne jede Berechtigung laeuft.

Der zweite Weg ist heute billiger und portabler, hat aber einen Preis, den
`oss` schon benannt hat: Whisper rechnet immer ein 30-Sekunden-Fenster. Ein
6-Sekunden-Satz kostet also so viel wie ein 30-Sekunden-Satz, und echtes
Streaming mit Endpunkterkennung gibt es dort nicht — nur nachgelieferte
Teilergebnisse.

## Die naechste Messung

1. Whisper-Modell holen, `whisper-cli` gegen die erzeugten WAV-Dateien
   laufen lassen, Zeit bis zum ersten Teilergebnis und bis zum Ende messen.
   Das ist ohne Berechtigung reproduzierbar.
2. Erst wenn das Menueleisten-Bundle steht: Apple Speech mit
   `requiresOnDeviceRecognition` gegen dieselben Dateien messen, einmal mit
   Freigabe, und die beiden Zahlen nebeneinanderlegen.
3. Die Turn-Stille getrennt behandeln. Sie ist keine Eigenschaft des
   Erkenner-Modells, sondern der Endpunkt-Heuristik: wie lange nach dem
   letzten Laut gewartet wird, bevor der Satz als fertig gilt. Das laesst sich
   mit einem WAV messen, das eine echte Pause am Ende hat — und ist der
   einzige Weg, die 300 ms zu belegen oder zu widerlegen.

## Reproduzieren

```sh
say -v Anna -o in.wav --data-format=LEF32@16000 "Sortiere meine Downloads nach Datum"
afinfo in.wav | grep -i duration
time say -v Anna -o /dev/null "Sortiere meine Downloads nach Datum"
```

Die Rohskripte der ersten Messung lagen in `/tmp/sptest` und sind bewusst
nicht im Repo: sie brauchen eine interaktive Freigabe und laufen deshalb in
der CI nicht.
