# Änderungen

Format nach [Keep a Changelog](https://keepachangelog.com/de/1.1.0/),
Versionierung nach [Semantic Versioning](https://semver.org/lang/de/).

Vor 1.0 heißt jede Minor-Version: es kann brechen. Was bricht, steht im Eintrag.

## [0.0.1] – 2026-12-15

Die erste Fassung, die sich auf einem fremden Rechner installieren lässt.

### Hinzugefügt

- **Handeln ohne Bildstrom.** Der Accessibility-Baum wird gelesen, das Ziel per
  Heuristik oder Embedding bestimmt und per `AXPress` oder Tastatureingabe
  ausgelöst. Ein Fenster sind rund 25 Knoten und 3,9 ms; ein Bildschirmframe
  wären rund 1200 Tokens und ein Videopfad.
- **Nachbedingung als Prädikat.** Nach jeder Handlung wird nachgesehen, ob sie
  gewirkt hat: Absicht erfüllt, Zielknoten weg oder Fokus gewechselt. Ein
  Hash-Vergleich allein zählt nicht — er meldete Grün auf Rauschen.
- **Gate mit vier Entscheidungen.** `Allow`, `AllowWithUndo`, `Ask`, `Preview`.
  Ein Gefahrwort schlägt jede andere Regel; im Zweifel wird gefragt, nicht
  gehandelt.
- **Ketten bis zwölf Schritte** mit hartem Halt beim ersten Fehlschlag.
- **Tippen und Sprache über den Dienst.** Aus einer Shell heraus kommen beide
  nicht an: TCC fragt das Terminal, und Swift beendet den Prozess ohne Dialog.
- **Menüleiste mit sieben Zuständen**, Tooltip und Bedienungshilfen-Beschriftung
  je Zustand.
- **Notbremse und Eingabe-Arbitrierung.** Zweimal Escape innerhalb einer Sekunde
  hält an; jedes synthetische Ereignis trägt eine Markierung, damit
  Menschen-Eingabe von Agenten-Eingabe unterscheidbar ist.
- **Sechs Uhren je Aktion** als JSONL: Beobachtung, Transport, Inferenz,
  Absenden, App-Reaktion, Rückmeldung.
- **Handshake** (`hello`) mit Protokollfassung und Op-Liste, damit ein alter
  Dienst nicht als Tippfehler erscheint.
- **`scripts/install.sh`** — prüft Prüfsumme, Signatur und Team, bevor es
  installiert; kein `sudo`, kein `xattr -d`.
- 221 Tests, `cargo fmt` und `cargo clippy -D warnings` sauber.

### Bekannte Grenzen

- **Nicht notarisiert.** Die Apple-Developer-Mitgliedschaft ist abgelaufen. Das
  betrifft genau einen Moment: den ersten Start nach einem Browser-Download.
  Wer per `install.sh` holt, hat das Problem nicht.
- **Kein Planer.** RustDive zerlegt keine Aufgaben; die Schritte kommen vom
  Aufrufer. Ein generatives Modell als Router wurde gemessen und verworfen.
- **Eine App je Kette.** Ein App-Wechsel ist ein zweiter Aufruf.
- **Kein Bildpfad.** Wo es keinen Baum gibt — Spiele, Canvas, entfernte
  Rechner — kann RustDive nichts tun.
- **Linux ist ein Gerüst.** `rustdive-linux` baut und wird geprüft, hat aber
  kein Backend.

[0.0.1]: https://github.com/bemlerlabs/rustdive/releases/tag/v0.0.1
