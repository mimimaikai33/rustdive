# Release

Eine Liste, die man von oben nach unten abarbeitet. Kein Marketing.

## Einmalig, mit Developer-Konto

- [ ] Apple Developer Program, Developer-ID-Application-Zertifikat im
      Schluesselbund. Ohne Zertifikat gibt es keine stabile Identitaet, ohne
      Identitaet keine Freigaben, die ein Update ueberleben.
- [ ] Notarisierungs-Profil im Schluesselbund anlegen. Zugangsdaten nie ins
      Repo, auch nicht in eine `.env`:

      xcrun notarytool store-credentials rustdive-notary \
        --apple-id "du@example.com" --team-id "ABCDE12345" \
        --password "app-spezifisches-passwort"

- [x] `LICENSE` liegt bei (Apache-2.0, vollstaendiger Text). `Cargo.toml` und
      `NOTICE` nennen dieselbe Lizenz.
- [ ] Werkzeuge: Xcode mit `swiftc`, `hdiutil`, `ditto`, `shasum`.

## Vor dem Schnitt

- [ ] `version` in `Cargo.toml` (`[workspace.package]`) erhoehen.
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `cargo test --release`
- [ ] Tag setzen. Das macht ein Mensch, nicht das Skript.

## Der Schnitt

    ./scripts/release.sh

Baut ueber `package.sh`, signiert innen nach aussen, erzeugt das `.dmg`,
signiert es, notarisiert Bundle und Image, stempelt beide, legt das Zip neu und
schreibt `dist/SHA256SUMS`. `~/Applications` bleibt dabei unberuehrt.

Das Skript laedt nichts hoch und veroeffentlicht nichts.

## Nach dem Schnitt, von Hand

- [ ] `dist/RustDive-<version>.dmg`, `dist/RustDive-<version>.zip` und
      `dist/SHA256SUMS` an das Release haengen.
- [ ] Das `.dmg` auf einem **fremden Konto** herunterladen, nicht aus dem
      eigenen Verzeichnis oeffnen. Nur der Download traegt das
      Quarantaene-Attribut, und nur dann fragt Gatekeeper wirklich.
- [ ] `doctor` laufen lassen, eine echte Aufgabe ausfuehren.
- [ ] Die vier Dialoge durchspielen: Bedienungshilfen, Bildschirmaufnahme,
      Mikrofon, Spracherkennung. Jeder davon ist ein Punkt, an dem ein Fremder
      aufhoert.

## Was die Notarisierung nicht kann

Sie erlaubt das Starten. Sie erteilt keine Freigabe. Bedienungshilfen und
Bildschirmaufnahme erteilt ausschliesslich der Mensch im Systemdialog, und
kein Skript kann das vorwegnehmen. Wer das umgeht, hat kein Release, sondern
einen Befund.

## Was man nie aendert

`CFBundleIdentifier` und die Developer-ID. An beiden haengen die Freigaben des
Systems. Ein Wechsel bedeutet: alle Nutzer erteilen alles neu. Steht auch als
Kommentar in `packaging/Info.plist.in`.

## Was in der Info.plist steht und was nicht

Vier Bereiche, drei Schluessel, einer davon bewusst nicht:

| Bereich | Schluessel | Stand |
|---|---|---|
| Mikrofon | `NSMicrophoneUsageDescription` | vorhanden |
| Spracherkennung | `NSSpeechRecognitionUsageDescription` | vorhanden |
| Bildschirmaufnahme | keiner | es gibt keinen; der Dialog kommt vom System |
| Automatisierung | `NSAppleEventsUsageDescription` | fehlt bewusst, es werden keine Apple Events gesendet |

Wer `NSScreenCaptureUsageDescription` ergaenzt, ergaenzt einen Schluessel, den
es nicht gibt. Er wirkt nicht, sieht in einer Pruefung aber wie eine Zusage aus.

## Rollback

Release zurueckziehen, nicht ueberschreiben: ein zweites Artefakt unter
gleichem Namen ist fuer niemanden pruefbar. Ein neues Patch-Release mit
erhoehter Version ist der einzige saubere Weg zurueck.
