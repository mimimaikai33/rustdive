# Pfad 2: Messungen und die Entscheidung, die daraus folgt

Alle Zahlen auf dem M4 (10-Kern, 16 GB), macOS 27.2.1, Ollama 0.40.22,
`embeddinggemma:300m` (768 Dimensionen, Q4). Netzteil, sonst nichts.

## 1. Die Frage war falsch gestellt

Der Plan sagte: ein kleines Sprachmodell waehlt den Knoten, sechs Token,
GBNF-Grammatik, rund 86 ms. Gemessen stimmt die Latenz, die Qualitaet nicht.

| Ansatz | Treffer | Median |
|---|---|---|
| Generierung `qwen3:1.7b` lokal | 6-7/10 | 118 ms |
| Generierung `Qwen4-35B-A3B` auf der Spark ueber Tailscale | 9/10 | 328 ms |
| Embeddings `embeddinggemma:300m` lokal | 10/10 | 60 ms |

Die Generierung scheitert nicht an der Groesse, sondern an der Aufgabenart.
Es gibt nichts zu formulieren, nur zu vergleichen. Ein Modell, das erst ein
Token nach dem anderen erzeugt, zahlt fuer jede Antwort einen Dekodierschritt;
ein Embedding-Modell vergleicht alle Kandidaten in einem Vorwaertslauf.

Die Spark ist dabei kein Ersatz: 328 ms sind langsamer als Skydives
gemessene 176 ms Durchschnittsreaktion. Als Eskalation fuer schwere Aufgaben
bleibt sie wertvoll, als Router nicht.

Nebenbefund, der Zeit gekostet hat: `Qwen4-35B-A3B` ist ein denkendes Modell.
Ohne `chat_template_kwargs.enable_thinking = false` landet die Antwort in
`reasoning_content` und `content` bleibt leer — die Anfrage sieht dann wie ein
Fehlschlag aus, obwohl das Modell richtig geantwortet hat. Bei Ollama ist es
umgekehrt: ueber `/v1/chat/completions` frisst der Denkblock bei
`max_tokens: 1` das einzige Token. Nur der native Endpoint `/api/chat` mit
`think: false` liefert dort etwas.

## 2. Und dann war die 10/10 auch falsch

Die zehn Faelle oben hatten drei bis vier Kandidaten und stammten aus einem
Beispiel, das ich selbst geschrieben hatte. Auf einem echten Finder-Schirm mit
23 Kandidaten:

| Variante | Treffer |
|---|---|
| Roh | 4/8 |
| Rolle + bereinigte Beschriftung | 6/8 |

Beschriftungen wie `03_Finanzen, 2 Objekte` und `IMG_2857.PNG, Fehler` tragen
einen fuer alle Zeilen gleichen Zusatz. Der verwischt die Unterschiede
zwischen Kandidaten, die sich inhaltlich unterscheiden. Bereinigt wird in
`plan::clean_label`, die Rolle kommt als Praefix dazu.

Aufgaben-Praefixe nach EmbeddingGemma-Konvention (`task: search result |
query: ...`) haben **nicht** geholfen: 6/8, 6/8 und 4/8 gegen 6/8 ohne. Ein
negatives Ergebnis, das hier steht, damit es niemand zweimal probiert.

## 3. Der Aehnlichkeitswert sagt nicht, ob die Antwort stimmt

Richtige Treffer: 0,45 bis 0,66. Falsche: 0,40 und 0,45. Die Bereiche
ueberlappen. Ein Schwellenwert auf dem Score trennt also nicht Wahrheit von
Irrtum, sondern nur Naehe von Ferne.

Die Folge ist eine Entscheidung, keine Zahl: lieber nicht handeln als falsch
handeln. Mit `min_best = 0,50` und `min_margin = 0,10` bleiben von acht
Faellen vier sicher richtig und keiner falsch; ohne Schwelle waeren es sechs
richtig und einer falsch.

Beispiel aus einem echten Lauf:

```
$ fastdive run --pid 679 "where is my desktop"
Ziel nicht gefunden: "where is my desktop"
Pfad 2 fand "Macintosh HD, 494,4 GB, 81 GB frei" mit 0.512, aber Abstand nur
0.040 — zu knapp, ich handle nicht. Kandidaten: Macintosh HD=0.512,
Schreibtisch=0.473, dual-tui-demo.mp4=0.395
```

Die richtige Antwort war „Schreibtisch" auf Platz zwei. Ein Klick haette den
falschen Ordner geoeffnet. Das Gate hat es verhindert und gesagt, warum.

## 4. Latenz: der Cache ist der Unterschied

Ein Aufruf mit Ziel und 23 Kandidaten kostet rund 290 ms. Das ist zu viel fuer
jeden Schritt, und es ist unnoetig: die Beschriftungen eines Fensters aendern
sich zwischen zwei Schritten nicht, das Ziel schon. `cache::EmbedCache` legt
Vektoren nach Text ab, eine Datei je Modell unter
`~/Library/Caches/fastdive/`.

| Fall | Dauer |
|---|---|
| kalt, ganzer Schirm (24 Texte) | 291 ms |
| gleiches Ziel nochmal | 0,1 ms |
| neues Ziel, bekannter Schirm | 16-21 ms |

Der mittlere Fall ist der, der im Betrieb zaehlt: 20 ms pro Schritt, ohne
Netz, ohne Account. Skydive nennt 176 ms.

## 5. Was das fuer die Architektur heisst

Pfad 1 bleibt der erste Zugriff. Er kostet 17 bis 73 µs, also drei
Groessenordnungen weniger, und bei woertlichen Treffern irrt er nicht, weil er
nichts schaetzt. Pfad 2 kommt nur, wenn Pfad 1 nichts findet, und er
entscheidet nicht allein: sein Ergebnis geht durch dieselbe Nachbedingung wie
jedes andere, und ohne `--confirm` passiert nichts.

Was noch fehlt, um Pfad 2 autonomous zu machen: eine belastbare
Konfidenzschaetzung. Der Cosinus-Abstand ist keine — das steht jetzt in
`vector.rs` und nicht nur in diesem Dokument.

## Reproduzieren

```sh
fastdive models                                  # Latenz und Dimension
fastdive plan --pid <pid> "ziel" --semantic      # beide Pfade nebeneinander
FASTDIVE_NO_CACHE=1 fastdive models              # ohne Vorwaermung messen
FASTDIVE_EMBED_URL=100.x.y.z:11434 fastdive models   # anderer Dienst im Tailnet
```

`bench/` enthaelt die Rohskripte der Messungen aus Abschnitt 1 bis 3.
