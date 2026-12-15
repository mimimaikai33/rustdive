# RustDive

Computer-Use auf dem eigenen Rechner. Lokal, in Rust, ohne Konto, ohne Cloud, ohne API-Schlüssel.

RustDive liest den Accessibility-Baum der laufenden Programme, entscheidet, welches
Element gemeint ist, handelt per `AXPress` oder Tastatureingabe und prüft danach, ob
die Handlung gewirkt hat. Es schickt keine Bildschirmfotos an einen Dienst und fragt
niemanden um Erlaubnis.

## Stand

Ehrlich, weil es sonst niemand für dich ist:

**Was läuft.** Ein signiertes App-Bundle mit eigener Identität und eigenem Dienst.
Einzelne Handlungen mit Nachbedingung. Ketten von bis zu zwölf Schritten, die beim
ersten Fehlschlag anhalten. Texteingabe und einzelne Tasten. Spracherkennung lokal
über Apple Speech. Ein Journal, das jede Handlung als Kette belegt.

**Was nicht läuft.** Es gibt noch keinen Download: notarisiert ist nichts, dafür
fehlen Zugangsdaten und ein Lauf auf einem fremden Rechner. Eine Menüleiste gibt es
nicht, also auch keinen Weg für Ungeduldige. Eine Kette fährt eine App; ein
App-Wechsel ist ein zweiter Aufruf. Und es gibt keinen Planer: RustDive denkt nicht
über Aufgaben nach, es führt aus, was ihm gesagt wird.

## Bauen

Vorausgesetzt: macOS 13 oder neuer, Apple Silicon, Rust über Homebrew
(`brew install rust`), die Xcode Command Line Tools für `swiftc`.

```
cargo build --release
./target/release/rustdive doctor
```

Das App-Bundle, mit dem Berechtigungen, Sprache und Tastatureingabe funktionieren:

```
scripts/package.sh
open -a ~/Applications/RustDive.app
```

`package.sh` signiert mit einer Developer-ID aus dem Schlüsselbund. Ohne diese
Identität gibt es keine stabilen Berechtigungen — das Skript bricht dann ab, statt
eine Ad-hoc-Signatur zu setzen, die beim nächsten Build wieder weg ist.

## Berechtigungen

Drei, jede aus einem eigenen Grund, jede einmalig:

| Recht | Wofür | Ohne es |
|---|---|---|
| Bedienungshilfen | Baum lesen, drücken, tippen | nichts geht |
| Bildschirmaufnahme | prüfen, ob ein Klick gelandet ist | nur der Baum als Nachweis |
| Mikrofon und Spracherkennung | diktieren | keine Spracheingabe |

`rustdive trust` sagt, was fehlt. `rustdive trust --ask` löst die Systemdialoge aus.
Wichtig: die Rechte gelten für das **Bundle**, nicht für dein Terminal. Ein aus der
Shell gestartetes `rustdive` erbt die Rechte der Shell — deshalb laufen Tippen und
Sprache über den Dienst.

## Befehle

```
rustdive doctor [--fix]        Umgebung, Berechtigungen, Signatur
rustdive trust [--ask]         Was der Dienst darf, und was ihm fehlt
rustdive dump [--pid P]        Accessibility-Baum als JSONL
rustdive plan --pid P ZIEL     Kandidaten ranken
rustdive press --pid P ID      Eine Aktion vorsehen oder ausführen
rustdive run --pid P ZIEL      Sehen, ranken, handeln, prüfen
rustdive task --pid P Z1 Z2    Mehrere Akte, jeder mit eigener Nachbedingung
rustdive type --text TEXT      In das fokussierte Element tippen
rustdive type --key return     Eine Taste drücken
rustdive speech --file DATEI   Sprache zu Text, lokal
rustdive latency --pid P ID    Wie spät das System eine Änderung meldet
rustdive serve | status        Der Dienst
rustdive replay                Journal prüfen: Kette, Kopf, Einträge
```

Ohne `--confirm` wird nichts gedrückt. Das ist Absicht: ein Befehl, der versehentlich
klickt, ist schlimmer als einer, der zu viel fragt.

## Gemessen

Zahlen von diesem Rechner, nicht aus einem Prospekt. Wo eine Zahl fehlt, ist sie
nicht gemessen worden.

| | |
|---|---|
| Heuristik (Pfad 1) | 17–73 µs |
| Embeddings (Pfad 2), warm | 16–21 ms |
| Baum lesen, 25 Knoten | 3,9 ms |
| Aktion (`AXPress`) | 0,2 ms |
| Dienst über Socket | 3,7–7,9 ms |
| Tippen, 14 Zeichen | 33 ms |
| Spracherkennung, 4,05 s Audio | 330 ms (12× Echtzeit) |

Ein generatives Modell als Router wurde gemessen und verworfen: zu langsam für den
Gewinn. Die Entscheidung fällt heuristisch, semantisch nur bei Zweifel — und bei
Zweifel wird nicht gehandelt.

## Grenzen

- **Eine App je Kette.** Der Verbindungshandle hängt an einer PID.
- **Kein Planer.** RustDive zerlegt keine Aufgaben; die Schritte kommen von dir.
- **Kein Linux, kein Windows.** `rustdive-linux` ist ein Gerüst.
- **Keine Sandbox.** Das ist keine Auslassung: `AXUIElement*` und `CGEventPost` sind
  in der App-Sandbox gesperrt. Ein Programm, das den Rechner steuert, kann nicht
  eingesperrt sein — es muss signiert sein und dem Menschen gehören.
- **Kein stiller Erfolg.** Wo eine Aktion nicht angenommen wurde, sagt RustDive das.
  Ein grünes Ergebnis verlangt ein belastbares Signal: geänderte Absicht,
  verschwundener Zielknoten oder gewechselter Fokus. Ein sich bewegender Baum
  genügt nicht — der bewegt sich auch, wenn nichts passiert ist.

## Lizenz

Apache-2.0. Der vollständige Text liegt in [LICENSE](LICENSE).

Der Quelltext steht unter dieser Lizenz. Die Apple-Frameworks, die RustDive aufruft
— Speech, AVFoundation, ApplicationServices — stehen es nicht. Was das für die
Weitergabe bedeutet, steht in [NOTICE](NOTICE).
