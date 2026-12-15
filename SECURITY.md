# Sicherheit

RustDive steuert einen Rechner. Ein Fehler hier ist kein Absturz, sondern eine
Aktion, die niemand wollte. Deshalb steht dieser Abschnitt oben und nicht im
Anhang.

## Melden

Noch gibt es keinen oeffentlichen Kanal. Sobald das Repository oeffentlich ist,
laeuft die Meldung ueber GitHub: Reiter *Security*, *Report a vulnerability*
(privater Advisory). Bis dahin gilt: **nicht als Issue posten**, sondern den
Eigentuemer direkt ansprechen.

Es gibt kein Bug-Bounty und kein SLA. Es gibt eine Zusage: eine Meldung wird
bestaetigt, und ein Fehler, der Aktionen ohne Freigabe erlaubt, wird vor allem
anderen behoben.

## Was als schwerwiegend gilt

- Eine Aktion wird ausgefuehrt, ohne dass der Mensch sie erteilt hat.
- Das Policy-Gate laesst sich umgehen, aushebeln oder im Zweifel auf "erlaubt"
  stellen. Es ist fail-closed gebaut; jede Abweichung davon ist ein Befund.
- Eine synthetische Eingabe traegt die Markierung des Nutzers nicht, oder eine
  Nutzereingabe wird als Agenteneingabe behandelt. Beides kehrt die Vorrangregel
  um.
- Das Journal laesst sich aendern, ohne dass die BLAKE3-Kette bricht.
- Irgendetwas verlaesst den Rechner. Das Werkzeug hat kein Netz und keine
  Telemetrie; ein ausgehender Datenstrom ist ein Einbruch, kein Feature.
- Ein Programm laesst sich ohne Nutzerdialog Bedienungshilfen oder
  Bildschirmaufnahme erteilen.

## Was kein Sicherheitsbefund ist

- Die Erkennung im Baum irrt sich, ein Knopf wird nicht gedrueckt, eine
  Nachbedingung meldet falsch. Das sind Fehler, dafuer gibt es Issues.
- Prompt-Injection ueber Bildschirminhalt. Bildschirminhalt ist Eingabe, nicht
  Vertrauen; das ist eine Eigenschaft des Entwurfs, kein Einbruch. Ein Bericht
  darueber ist trotzdem willkommen, weil er zeigt, wo das Gate zu grob ist.

## Unterstuetzte Staende

Nur der jeweils letzte Stand. Es gibt keine Wartungszweige, solange die Version
mit 0 beginnt.

## Was dieses Dokument nicht leistet

Es beschreibt keine Garantie. Es beschreibt, wonach gesucht wird.
