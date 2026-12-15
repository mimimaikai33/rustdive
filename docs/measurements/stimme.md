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

## Gemessen: Apple Speech, on-device, deutsch

Aufbau: ein echtes `.app`-Bundle (`dev.rustdive.stimmprobe`), signiert mit der
Developer ID, gestartet ueber LaunchServices (`open -a`), nicht als Binary aus
`Contents/MacOS`. Freigabe einmalig erteilt. Erkannt wurde synthetische
Sprache (`say -v Anna`), drei Saetze.

```
de-DE verfuegbar · on-device ja · Autorisierung 3 (erlaubt)

Datei            Audio    A) erstes Teil  A) final   Faktor
w1  2,39 s       0,08x        145 ms      202 ms
w2  1,22 s       0,04x         35 ms       44 ms
w3  2,93 s       0,03x         31 ms       77 ms
```

Alle drei Transkripte waren **wortgenau richtig**, inklusive Umlauten und
Komposita:

* „Sortiere meine Downloads nach Datum"
* „Öffne Notizen"
* „Mach das Fenster größer und speichere die Datei"

**Was das sagt:** die Erkennung selbst ist praktisch kostenlos. Ein 2,93-s-Satz
ist in 77 ms erkannt, das sind 38-fach schneller als Echtzeit. Auf einem
Live-Strom ist die Rechenzeit also nicht die Grenze — die Grenze ist, dass das
Audio in Echtzeit ankommt. Der Posten, der im Dialog zaehlt, ist nur das Ende:
**22 bis 36 ms** nach dem letzten Audiostueck liegt das finale Transkript vor.
Geschaetzt waren 150 bis 400 ms. Es ist also rund **fuenf- bis zehnfach
besser** als angenommen.

### Ein Fehler in meinem eigenen Aufbau

Die Zeile „Turn-Stille: 22-36 ms" ist **nicht** die Turn-Stille. Das Programm
ruft direkt nach dem letzten Audiostueck `endAudio()` auf — das heisst dem
Erkenner ausdruecklich „hör auf, schliess ab". Gemessen ist damit die
*erzwungene* Finalisierung, nicht die natuerliche Endpunkterkennung.

Die tatsaechliche Stille-Frist ist weiterhin offen. Um sie zu messen, muss man
**Stille einspeisen statt abzuschliessen**: nach dem letzten Wortende noch
1 bis 2 Sekunden digitale Stille in den Strom geben, `endAudio()` weglassen,
und messen, wann der Erkenner von selbst `isFinal` meldet. Erst diese Zahl
sagt, wie lange das Werkzeug nach dem letzten Wort wartet, bevor es zu handeln
beginnt.

Das ist der naechste Schritt, nicht eine Wiederholung des letzten.

### Was fuer die Architektur folgt

Apple Speech ist damit belegt: on-device, deutsch, wortgenau, ohne Download,
und der Rechenaufwand ist im Dialog vernachlaessigbar. Der Preis ist der
Bundle-Zwang und eine einmalige Freigabe durch den Benutzer.

Der Weg ueber `whisper-cli` ist damit fuer den Dialog erledigt: er braucht
kein Bundle, ist aber kein Streaming-Erkenner und rechnet immer ein
30-Sekunden-Fenster. Er bleibt fuer das Nachtraegliche und als Rueckfall auf
Systemen ohne Apple Speech.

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
