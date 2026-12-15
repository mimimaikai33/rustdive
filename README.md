# RustDive

[![ci](https://github.com/bemlerlabs/rustdive/actions/workflows/ci.yml/badge.svg)](https://github.com/bemlerlabs/rustdive/actions/workflows/ci.yml)
[![lizenz](https://img.shields.io/badge/lizenz-Apache--2.0-blue.svg)](LICENSE)
[![macOS 13+](https://img.shields.io/badge/macOS-13%2B%20%C2%B7%20Apple%20Silicon-black.svg)](#installieren)
[![tests](https://img.shields.io/badge/tests-221-brightgreen.svg)](#stand)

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

**Was nicht läuft.** Es gibt noch keine Veröffentlichung: das Projekt hat kein
Remote, also auch keine Release-Artefakte und keine `SHA256SUMS`. `scripts/install.sh`
steht und ist gegen ein lokales Zip geprüft — sechs Proben, darunter falsches Team,
Quarantäne, kaputtes Zip und laufende App, alle mit Abbruch und ohne Rest im
Zielordner. Der Netzweg ist bis zur ersten Veröffentlichung ungetestet. Eine
Menüleiste gibt es nicht, also auch keinen Weg für Ungeduldige. Eine Kette fährt
eine App; ein App-Wechsel ist ein zweiter Aufruf. Und es gibt keinen Planer:
RustDive denkt nicht über Aufgaben nach, es führt aus, was ihm gesagt wird.

## Installieren

**A. Ein Befehl, kein Dialog.** Das Skript holt, prüft und legt ab. Zwei Zeilen,
weil die zweite erst nach dem Lesen kommt:

```
curl -fsSLO https://github.com/bemlerlabs/rustdive/releases/download/v0.0.1/install.sh
sh install.sh
```

Warum das ohne Gatekeeper-Dialog geht: macOS prüft nur Dateien, die ein
Quarantäne-Attribut tragen, und das setzt ein Browser, nicht `curl`. Das Skript
prüft dafür selbst, was prüfbar ist — `sha256` gegen die `SHA256SUMS` derselben
Veröffentlichung, `codesign --verify --deep --strict`, und den `TeamIdentifier`
`63X96LFZ6Z`. Findet es ein Quarantäne-Attribut auf seiner eigenen Datei, bricht
es ab und entfernt es nicht: das wäre kein Prüfen, sondern das Abschalten der
Prüfung.

**B. Aus dem Quelltext.** Kein Gatekeeper, weil lokal gebaute Programme kein
Quarantäne-Attribut tragen. Braucht Rust und die Xcode Command Line Tools.

```
git clone <repo> && cd rustdive
cargo build --release
./scripts/package.sh
open -a ~/Applications/RustDive.app
```

`package.sh` signiert mit Developer ID, wenn es eine gibt, sonst mit einem
selbstsignierten Zertifikat, das `dev-sign.sh` beim ersten Mal anlegt. Es bricht
nicht mehr ab, wenn kein Entwicklerkonto da ist — Ad-hoc-Signatur wird es
allerdings auch nicht, weil deren `cdhash` sich bei jedem Build ändert und die
Freigaben dann jedes Mal weg sind.

**C. Browser-Download.** Der Weg, den Firmen-Browser, Mail-Anhänge und
weitergeleitete Links trotzdem nehmen, deshalb hier statt im Fehlerfall. Seit
macOS 15 gibt es **kein** „Rechtsklick → Öffnen" mehr. Der Weg ist:

1. Doppelklick auf die App, Dialog schließen.
2. **Systemeinstellungen → Datenschutz & Sicherheit**, nach unten scrollen.
3. Dort steht, die App sei blockiert — **„Dennoch öffnen"**, Passwort, bestätigen.
4. Nochmal Doppelklick.

**Was das kostet — und was nicht.** Signiert mit `Developer ID Application:
Michael Bemler (63X96LFZ6Z)`, gehärtete Laufzeit, mit sicherem Zeitstempel.
Nicht notarisiert, weil dafür eine bezahlte Apple-Developer-Mitgliedschaft nötig
ist. `spctl -a -vv` sagt deshalb genau das:

```
rejected
source=Unnotarized Developer ID
```

Das ist kein Mangel der Signatur, sondern ihr fehlendes Siegel. Die Signatur
trägt etwas anderes, das mehr wert ist: Bedienungshilfen und
Bildschirmaufnahme hängen an ihr, also überleben die Freigaben Updates. An
einem Etikett hängt nichts.

**Selbst nachrechnen** — die drei Befehle, die jeder nachfahren kann:

```
codesign --verify --deep --strict ~/Applications/RustDive.app
codesign -dvvv ~/Applications/RustDive.app | grep TeamIdentifier
shasum -a 256 -c SHA256SUMS
```

**Was am 1. Februar 2027 passiert.** An dem Tag läuft das Zertifikat ab. Die
Signatur trägt einen Zeitstempel, und die Freigabe-Regel, die macOS für RustDive
festhält, enthält kein Datum — die Freigaben sollten also halten. Gemessen ist
das nicht; es lässt sich erst an dem Tag messen. Wer danach selbst baut,
signiert mit `rustdive-dev`, und das ist eine **andere Identität**: Bedienungshilfen
und Bildschirmaufnahme müssen dann einmal neu erteilt werden.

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
| Speicher des Dienstes | 3,6 MB (`vmmap`, physischer Footprint) |
| `rustdive-app` | 723.904 Byte |
| `rustdive` | 972.672 Byte |

Die 8,9 MB, die `ps` als RSS meldet, sind nicht der Bedarf — darin stecken
geteilte dyld- und `__TEXT`-Seiten, die es physisch einmal gibt. Die ehrliche
Zahl ist der Footprint aus `vmmap`. Ein generatives Modell als Router wurde
gemessen und verworfen: zu langsam für den Gewinn. Die Entscheidung fällt
heuristisch, semantisch nur bei Zweifel — und bei Zweifel wird nicht gehandelt.

## Neben Freefall

OpenAIs Skydive hat einen offenen Nachbau, [Freefall](https://github.com/walidboulanouar/freefall)
(MIT): Python-Gehirn, Swift-Oberfläche, Bildschirmstrom an ein Modell. Wir haben
seinen Quelltext gelesen und aufgeschrieben, was es besser macht und was wir
übernommen haben — und einen Fehler darin gefunden: eine Notbremse, die nie
auslöst. Die Einzelheiten stehen in [docs/vergleich-freefall.md](docs/vergleich-freefall.md).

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
