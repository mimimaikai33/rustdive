# Path 2: the measurements and the decision that follows from them

All numbers on the M4 (10-core, 16 GB), macOS 27.2.1, Ollama 0.40.22,
`embeddinggemma:300m` (768 dimensions, Q4). On mains power, nothing else running.

## 1. The question was posed wrongly

The plan said: a small language model picks the node, six tokens, GBNF grammar,
about 86 ms. Measured, the latency holds and the quality does not.

| Approach | Hits | Median |
|---|---|---|
| Generation `qwen3:1.7b` local | 6-7/10 | 118 ms |
| Generation `Qwen4-35B-A3B` on the Spark over Tailscale | 9/10 | 328 ms |
| Embeddings `embeddinggemma:300m` local | 10/10 | 60 ms |

Generation does not fail on size but on the kind of task. There is nothing to
phrase, only to compare. A model that emits one token after another pays a
decoding step for every answer; an embedding model compares all candidates in a
single forward pass.

The Spark is no substitute here: 328 ms against 20 ms is a different order of
magnitude. As an escalation for hard tasks it remains valuable, as a router it
does not.

Side finding that cost time: `Qwen4-35B-A3B` is a thinking model. Without
`chat_template_kwargs.enable_thinking = false` the answer lands in
`reasoning_content` and `content` stays empty, so the request looks like a
failure even though the model answered correctly. With Ollama it is the other
way round: over `/v1/chat/completions` the thinking block eats the single token
at `max_tokens: 1`. Only the native endpoint `/api/chat` with `think: false`
returns anything there.

## 2. And then the 10/10 was wrong as well

The ten cases above had three or four candidates and came from an example I had
written myself. On a real Finder screen with 23 candidates:

| Variant | Hits |
|---|---|
| Raw | 4/8 |
| Role + cleaned label | 6/8 |

Labels such as `03_Finanzen, 2 Objekte` and `IMG_2857.PNG, Fehler` carry a
suffix that is identical across all rows. It blurs the differences between
candidates that do differ in content. Cleaning happens in `plan::clean_label`,
and the role is added as a prefix.

Task prefixes following the EmbeddingGemma convention (`task: search result |
query: ...`) did **not** help: 6/8, 6/8 and 4/8 against 6/8 without. A negative
result, recorded here so that nobody tries it twice.

## 3. The similarity score does not say whether the answer is right

Correct hits: 0.45 to 0.66. Wrong ones: 0.40 and 0.45. The ranges overlap. A
threshold on the score therefore does not separate truth from error, only near
from far.

The consequence is a decision, not a number: better not to act than to act
wrongly. With `min_best = 0.50` and `min_margin = 0.10`, four of the eight cases
stay safely correct and none is wrong; without a threshold it would be six
correct and one wrong.

Example from a real run. The block is verbatim output of that build, including
the German strings it printed at the time:

```
$ rustdive run --pid 679 "where is my desktop"
Ziel nicht gefunden: "where is my desktop"
Pfad 2 fand "Macintosh HD, 494,4 GB, 81 GB frei" mit 0.512, aber Abstand nur
0.040 — zu knapp, ich handle nicht. Kandidaten: Macintosh HD=0.512,
Schreibtisch=0.473, dual-tui-demo.mp4=0.395
```

The right answer was „Schreibtisch" (Desktop) in second place. A click would
have opened the wrong folder. The gate prevented it and said why.

## 4. Latency: the cache is the difference

One call with a goal and 23 candidates costs around 290 ms. That is too much for
every step, and it is unnecessary: a window's labels do not change between two
steps, the goal does. `cache::EmbedCache` stores vectors by text, one file per
model under `~/Library/Caches/rustdive/`.

| Case | Duration |
|---|---|
| cold, whole screen (24 texts) | 291 ms |
| same goal again | 0.1 ms |
| new goal, known screen | 16-21 ms |

The middle case is the one that counts in operation: 20 ms per step, no network,
no account, and the second call for the same goal against the same screen is free
— 0.1 ms, because the answer is a pure function of what is on screen.

## 5. What this means for the architecture

Path 1 stays the first access. It costs 17 to 73 µs, three orders of magnitude
less, and on literal matches it does not err because it estimates nothing.
Path 2 only runs when Path 1 finds nothing, and it does not decide on its own:
its result goes through the same postcondition as everything else, and without
`--confirm` nothing happens.

What is still missing to make Path 2 autonomous: a reliable confidence estimate.
The cosine distance is not one, and that now lives in `vector.rs` rather than
only in this document.

## Reproducing

```sh
rustdive models                                  # latency and dimension
rustdive plan --pid <pid> "ziel" --semantic      # both paths side by side
RUSTDIVE_NO_CACHE=1 rustdive models              # measure without warm-up
RUSTDIVE_EMBED_URL=100.x.y.z:11434 rustdive models   # another service in the tailnet
```

`bench/` holds the raw scripts of the measurements from sections 1 to 3.
