# Mitmachen

RustDive ist ein Werkzeug, das auf einem fremden Rechner Klicks auslöst. Das
setzt voraus, dass Änderungen nachvollziehbar sind — nicht, dass sie groß sind.
Ein Einzeiler mit einem Test ist willkommen; ein Umbau ohne Begründung nicht.

## Bevor du anfängst

Für Größeres bitte erst ein Issue aufmachen. Nicht, weil ich dich bremsen will,
sondern weil dieses Projekt eine Regel hat, die vieles ausschließt: **Zahlen
nur, wenn sie gemessen sind.** Wer eine Änderung vorschlägt, die schneller sein
soll, braucht eine Zahl von vorher. Das lässt sich vorher klären und spart dir
einen verworfenen Pull Request.

## Einrichten

```
git clone https://github.com/bemlerlabs/rustdive
cd rustdive
cargo test --workspace
bash scripts/package.sh
```

`cargo build` allein reicht nicht: die Bedienungshilfen-Freigabe hängt an der
Signatur des Programms. Ein ad-hoc signiertes Binary hat bei jedem Build eine
andere Identität, und die Freigabe ist danach weg. `package.sh` signiert mit
Developer ID, wenn eine da ist, sonst mit einem lokalen Zertifikat, das
`dev-sign.sh` beim ersten Mal anlegt.

## Was vor jedem Pull Request grün sein muss

```
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```

Dieselben drei Befehle laufen in der CI. Wenn sie lokal grün sind und in der CI
rot, ist das ein Fehler in der CI und keine Ausrede.

## Wie hier entschieden wird

- **Fail-closed.** Wenn unklar ist, ob eine Handlung wirkt, wird nicht gehandelt,
  sondern gefragt. Ein stiller Erfolg ist schlimmer als ein sichtbarer Fehler.
- **Kein stiller Rückfall.** Wenn eine Zusicherung nicht geprüft werden kann,
  bricht der Lauf ab. Wer eine Prüfung abschaltet, sagt es im Commit.
- **Kommentare erklären, warum.** Der Code sagt, was passiert.
- **Deutsche Kommentare ohne Umlaute im Code** (die Werkzeuge sind da
  empfindlich), deutsche Prosa in der Dokumentation.
- **Keine neuen Abhängigkeiten ohne Not.** Der Kern hat 26 Crates im Lock und
  das ist Absicht. Eine Abhängigkeit, die man in 40 Zeilen ersetzen kann, ist
  eine Abhängigkeit zu viel.

## Sicherheit

Wenn du eine Sicherheitslücke findest, schreib sie nicht ins Issue. Der Weg
steht in [SECURITY.md](SECURITY.md).

## Lizenz

Mit deinem Beitrag stimmst du zu, dass er unter Apache-2.0 steht.
