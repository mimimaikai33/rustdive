# The models: what exists, what it costs, and what it gets right

All numbers on the M4 (10-core, 16 GB), macOS 27.2.1, Ollama 0.40.22, on mains
power, on 2026-12-16. Every one of them came out of `bench/models.py` or
`bench/ocr_lines.swift`, both of which are in this repository and can be re-run.
Where a number is quoted from someone else, the source stands next to it.

The model roles, and what fills them (2026-12-18: `caption` is a separate
stream role, off by default; `vision` defaults to `ground`):

| Role | Question | Default today |
|---|---|---|
| `embed` | which candidate label matches the goal | `embeddinggemma:300m`, 768 dims |
| `vision` (`ground`, default) | where is the named element in these pixels | `ahmadwaqar/holo-3.1:4b-q4` on this Mac, measured §11 |
| `vision` (`embed`) | which crop matches the goal, without generating | none |
| `vision` (`caption`) | element-list caption, legacy opt-in | none |
| `caption` (stream) | what is visibly on this visual-only keyframe | none; local `qwen3.5:4b` measured in `pixels.md` §8.5 |

Path 2 costs a ranking decision in the low tens of milliseconds. That is the bar
every candidate below is held to. A ranking is not a caption: it has to be
cheap enough to run on every step, and its score has to be comparable to a
threshold.

## 1. EmbeddingGemma 2 is real, and the 270m tag cannot see

The newest Gemma embedding model exists and takes images. The model card:
740M parameters in total, a 270M text model (130M transformer plus a 140M
embedder) with a 170M vision encoder and a 300M audio encoder, one shared
768-dimensional space, 8K context, Matryoshka truncation to 512/256/128,
Apache 2.0, 280 tokens per image by default.
Sources: <https://huggingface.co/google/embeddinggemma-2>,
<https://arxiv.org/abs/2610.37364>,
<https://blog.google/innovation-and-ai/technology/developers-tools/embeddinggemma-2/>.

The same card gives the text numbers against its predecessor: MTEB
(multilingual v2) 61.36 for EmbeddingGemma 2 and 61.15 for EmbeddingGemma 1.
That is a 0.2 point difference on a benchmark with its own noise. Nothing in
this document depends on calling the newer model better; the ranking below
does not reproduce that gain either.

Ollama publishes four tags. Their layers decide what they can do, and the
difference is not a quantisation detail:

| Tag | Layers | Capability |
|---|---|---|
| `embeddinggemma-2:270m` | model 304.0 MB, **no projector** | text only |
| `embeddinggemma-2:440m` | model 304.0 MB + projector 367.1 MB | text + image |
| `embeddinggemma-2:570m` | model 304.0 MB + projector 613.8 MB | text + audio |
| `embeddinggemma-2:740m` | model 304.0 MB + projector 980.9 MB | text + image + audio |

Sizes are the layer sizes in the registry manifest, summed; the last segment of
`https://registry.ollama.ai/v2/library/embeddinggemma-2/manifests/440m` is the
tag, and `270m`, `570m`, `740m` answer the same way.

So the answer to "is 270m good enough" is: not for pixels. The 270m tag has no
vision tower at all. 440m is the smallest tag that can take an image, and it is
the one measured here.

## 2. How an image is sent, in all three interfaces

* **Ollama**, from `docs/api.md`: `/api/embed` takes `input` as a string, a list
  of strings, or a list in which each entry is an object with `text`, `image`
  (base64) or `audio`. `video` is refused. The same endpoint takes
  `dimensions` for Matryoshka truncation.
  Source: <https://github.com/ollama/ollama/blob/main/docs/api.md>.
* **llama.cpp**: the server side accepts media on `/embedding`, `/embeddings`
  and `/v1/embeddings` after PR 25093 was merged in July 2026, which inserts the
  media marker the mtmd context expects. The same repository ships the GGUFs
  including `mmproj-embeddinggemma-2-Q8_0.gguf` (554.8 MB).
  Sources: <https://github.com/ggml-org/llama.cpp/pull/25093>,
  <https://huggingface.co/ggml-org/embeddinggemma-2-GGUF>.
* **transformers**: `SentenceTransformer("google/embeddinggemma-2")` with
  interleaved input `{"text": "…<|image|>…", "image": [...]}`; load with
  `{"audio_config": None}` to keep 440M of the parameters. The card warns that
  `float16` silently produces NaN for this model and asks for `bfloat16`.

The working request, verbatim, one image and one text in one call:

```sh
curl -s http://127.0.0.1:11434/api/embed -d '{
  "model": "embeddinggemma-2:440m",
  "input": [{"text": "the trash"}, {"image": "<base64 png>"}],
  "dimensions": 256
}'
```

## 3. What was installed here, and one thing that failed

`ollama pull embeddinggemma-2:440m` **failed on this machine**: the registry
redirects to Cloudflare R2 and the client dialled the IPv6 address,
`dial tcp [2606:4700:113::1]:443: i/o timeout`. Two attempts stalled at 2 % and
8 %. The same two blobs arrived over IPv4 with `curl` at 2.0 MB/s, and
`ollama create` with two `FROM` lines registered them:

```
ollama create embeddinggemma-2:440m-local -f Modelfile   # FROM model.gguf, FROM mmproj.gguf
```

The result reports `capabilities: embedding, vision`, a `clip` projector with
167.76M parameters, and 768 dimensions out of `/api/embed`. It is the same two
blobs as the published `440m` tag, byte for byte; only the manifest name
differs. Every measurement below uses `embeddinggemma-2:440m-local`. On a
machine without the IPv6 problem, the canonical command is
`ollama pull embeddinggemma-2:440m` and no `ollama create` is needed.

## 4. Cost per model

Disk is the manifest sum. `ps` size is Ollama's own accounting from `/api/ps`.
RSS is the resident size of the `llama-server` process that serves that model,
read with `ps` after the model was loaded and the previous one unloaded.

| Model | Disk | `/api/ps` | Runner RSS | Cold first call | Warm text p50 | Dims |
|---|---|---|---|---|---|---|
| `embeddinggemma:300m` | 621.9 MB | 686.2 MB | 737 MB | 555 ms (539 load) | 10.7 ms | 768 |
| `nomic-embed-text:latest` | 274.3 MB | 336.2 MB | 371 MB | 289 ms (268 load) | 12.2 ms | 768 |
| `embeddinggemma-2:440m` | 671.0 MB | 388.6 MB | 924 MB | 1081 ms (1067 load) | 13.4 ms | 768 |

Cold is the first call after `keep_alive: 0`; the load duration is Ollama's own
`load_duration` field. Warm is p50 over 25 calls of one short string.

One correction to the reading of that table: for the multimodal model, `/api/ps`
under-reports. It says 388.6 MB while the process holds 924 MB, because the
projector is not in the model file it counts. For memory planning, the RSS
column is the honest one, and the multimodal model costs about 200 MB more than
the 300M text model it would replace — not less, despite the smaller `ps`
number.

### One image

| | p50 | p90 | tokens | notes |
|---|---|---|---|---|
| one image, `440m` | 534 ms | 552 ms | 268 | 1840×872 window |
| four images in one call | 2251 ms | — | — | 563 ms per image |
| one image, 64×64 px | 590 ms | — | 293 | |
| one image, 900×600 px | 642 ms | — | 298 | |

Two facts follow, and they decide the design. First, batching does not help:
four images in one request cost the same as four requests. Second, the cost does
not depend on the pixels: a 64×64 crop costs 590 ms and a 900×600 crop 642 ms,
because the image is always encoded into about 280 vision tokens (293 and 298
in the runs above). Shrinking a crop cannot make it cheaper. Only using fewer
crops can.

## 5. A ranking test, the same cases for every model

Nine goals against fifteen real candidate labels taken from Finder's own
chrome, in the language the system runs in, cleaned and prefixed exactly as
`plan::embed_text` does it. The goals were written by hand and the answers
assigned by hand before any model ran. Fixture: `bench/models_cases.json`.
Scored with `vector::assess` thresholds, `min_best = 0.50`, `min_margin = 0.10`.

| Model | Top-1 | Would act | Right | Wrong | p50, goal + 15 labels |
|---|---|---|---|---|---|
| `embeddinggemma:300m` | 8/9 | 4 | 4 | 0 | 164 ms |
| `embeddinggemma-2:440m`, 768d | 7/9 | 2 | 2 | 0 | 202 ms |
| `embeddinggemma-2:440m`, 256d | 7/9 | 1 | 1 | 0 | 178 ms |
| `embeddinggemma-2:440m`, 128d | 7/9 | 0 | 0 | 0 | 157 ms |
| `nomic-embed-text:latest` | 3/9 | 2 | 2 | 0 | 172 ms |

What this says, and what it does not:

* **Top-1 is not the number to choose on.** Both Gemma models find the right
  label eight and seven times out of nine, and the difference is one case on
  nine cases. That is not a signal.
* **The margin is the number that matters**, because it is what the gate reads.
  EmbeddingGemma 1 clears it four times, EmbeddingGemma 2 twice, nomic twice,
  and none of them ever cleared it wrongly. The newer model is more cautious on
  this set, not more accurate, and being more cautious is the wrong direction
  for a tool that already refuses too much.
* **Truncation costs acts, not hits.** At 256d the top-1 is unchanged and one
  act is lost; at 128d nothing clears the margin any more. If a smaller cache is
  wanted, 256 dimensions is the floor for this role, and the vectors of
  EmbeddingGemma 1 and 2 are not comparable with each other — the cache is keyed
  per model and endpoint, so they never mix.
* **The fixture is small.** Nine goals, fifteen labels, one application. It is
  enough to reject nomic (3/9, and every miss is a r15 or r11) and enough to say
  the two Gemma models are within noise of each other. It is not enough to rank
  them.

Throughput on a real screen, 52 OCR lines in one call, p50 over 5 calls:
`300m` 432 ms (8.3 per line), `440m` 456 ms (8.8), nomic 382 ms (7.3). The
first call after a load is 1.7 to 2.1 s, for all three: weight and buffer
allocation for 52 sequences at once, gone on the second call. Quote the p50;
a single cold run of this probe reports the first call and not the model.

## 6. The pixel path: OCR, crops, or a captioning model

The question that decides the vision role: can a multimodal embedder replace a
captioning model, by putting the goal text and candidate crops into one space
and comparing, with no generation and therefore no invented rectangle?

The test is an A/B on identical regions. One Finder window, captured with
`screencapture -l`, OCR'd into 52 text lines with boxes. Those 52 boxes are the
candidate set. Each is then ranked twice: once by its OCR text, once by its
image crop. Same goals, same ground truth, one variable.

| | Cost for the whole window | Top-1 | Median margin | Failure mode |
|---|---|---|---|---|
| OCR (`VNRecognizeTextRequest`) | 113–147 ms (52 lines) | — | — | finds nothing on an icon without text |
| OCR text, ranked by `440m` text | +456 ms (first call 2.1 s) | 6/8 | 0.03 | a label that does not name the thing |
| Crop image, ranked by `440m` vision | +34,410 ms | 5/8 | 0.02 | a crop with no legible content wins |
| Captioning VLM (Spark, 56B) | 3.2–4.0 s per question | 1/2 inside the label box | — | an invented or misplaced rectangle |

Reading it:

* **The crop path costs 230 to 300 times what OCR costs for one window** — 34.4 s
  against 113 to 147 ms — and it is not more accurate. 5/8 against 6/8 on eight goals is one
  case, on eight cases.
* **Its margins almost never clear the gate.** One of the eight goals reached a
  margin of 0.10, the threshold; the median was 0.02. A ranking whose top and
  second place differ by 0.01 is not a decision, it is a tie with a winner printed.
  The text path is not much better on this window (median 0.03) — which is the
  honest finding: on 52 same-window regions neither representation separates
  the answer from its neighbours. That is a property of a candidate pool that
  holds many similar labels, not of the modality.
* **The captioning model is slowest and least reliable.** Asked for every
  clickable element on the window, the Spark's 56B returned 11 s of broken JSON:
  unquoted keys, and in the first ten elements every label was `"button"` and
  every box 16×16. Asked for one element's centre, it answered in 3158 ms and 3995 ms; the first landed
  inside the label's box, the second 46 px to the left of it, outside. Two
  questions is not a rate, and it is enough to say the failure is not
  hypothetical.

The design that follows is not "embeddings instead of captions" but "OCR first,
and a model only where OCR is blind":

1. OCR the window. It is 113 to 147 ms, it uses no model, it downloads nothing, and it
   returns boxes it actually saw. There is no way for it to hallucinate a
   rectangle; its failure is silence.
2. Embed the OCR lines as text, through the same 768-dimensional embedder and
   the same `rustdive_core::vector` code path 2 already uses. One call, 456 ms
   cold, free when the labels are cached, ~11 ms for a new goal.
3. Where OCR returns nothing — an icon-only toolbar, a graph, a game — the crop
   embedder or a grounding model has to answer, and that is the only place they
   should be paid for. One crop at 534 ms is affordable; fifty-two are not.

What the OCR path does not cover, plainly: icons with no text (a lone gear, a
back arrow drawn as a glyph), canvas content, images, video, and games. Vision's
recogniser also needs the text to be rendered at a readable size; a 29×22 px
eject glyph in the measurement above produced no line. For those, a grounding
model is the only option, and it should be asked one element at a time.

## 7. The candidates, with sources

### Multimodal embedders

| Model | Params | Dims | Licence | Disk | Runtime | Source |
|---|---|---|---|---|---|---|
| EmbeddingGemma 2, `440m` | 271M + 168M projector | 768 (MRL 512/256/128) | Apache 2.0 | 671 MB | Ollama **measured** | [card][eg2] |
| EmbeddingGemma 2, `740m` | 271M + 168M + 300M audio | 768 | Apache 2.0 | 1.28 GB | Ollama tag | [card][eg2] |
| Qwen3-VL-Embedding-2B | 2.13B | 2048 (MRL 64–2048) | Apache 2.0 | ~4.3 GB bf16, ~2.3 GB Q8 | not in Ollama's library; GGUF only from third parties | [card][q3vle] |
| Qwen3-VL-Embedding-8B | 8B | 4096 | Apache 2.0 | ~16 GB | Spark territory | [card][q3vle] |
| jina-clip-v2 | 865M | 1024 (MRL 64) | **CC-BY-NC-4.0** | ~1.7 GB | transformers | [card][jina] |
| SigLIP 2 base | 375M | see card | Apache 2.0 | ~1.5 GB | transformers | [card][siglip2] |
| nomic-embed-vision-v1.5 | 92.9M | shares the nomic-embed-text space | Apache 2.0 | ~0.4 GB | transformers | [card][nev] |
| ColPali v1.3 | ~3B | multi-vector per patch | MIT | ~6 GB | transformers | [card][colpali] |
| MobileCLIP-S2 | small | 512 | Apple AMLR (research) | ~0.3 GB | Core ML | [card][mclip] |

"See card" and "shares the space" are not laziness: those two dimensions were not
read out of a config file in this session, so they are not quoted as numbers.
Every other dimension in this document was either measured through `/api/embed`
or read from a model card and cited.

Reported retrieval quality, and the caveat that belongs to it: on MMEB-V2 the
Qwen card lists Image Overall 75.0 and Image GD 88.5 for the 2B model; the
EmbeddingGemma 2 card lists 57.28 (Hit@1) for its image split. Different
harnesses re-evaluated on different splits, so the two numbers are not
subtractable. They are enough to say the 2B model is the stronger retriever and
the 440M model is the one that runs in 924 MB.

Of these, three are excluded on grounds other than quality: jina-clip-v2 is
non-commercial; MobileCLIP-S2 is under a research licence; ColPali scores a
whole page and returns a matrix per page, which does not answer "which of these
forty rows is the one".

### Small models that can ground a UI element

| Model | Params | Licence | Quantised disk | Grounding evidence | Source |
|---|---|---|---|---|---|
| Qwen3-VL-2B-Instruct | 2.13B | Apache 2.0 | 1.93 GB (Ollama `2b-instruct-q4_K_M`) | not in its card | [card][q3vl2] |
| Qwen3-VL-4B-Instruct | 4.44B | Apache 2.0 | 3.34 GB (Ollama `4b`) | 41.4 ScreenSpot-Pro, 90.0 ScreenSpot-v2 (Thinking variant, third-party eval) | [card][q3vl4], [holo2] |
| Holo2-4B | 4.44B | Apache 2.0 | Q4 GGUF, size not measured here | 57.2 ScreenSpot-Pro, 93.2 ScreenSpot-v2 | [card][holo2] |
| Holo3.1-0.8B | 1.11B | Apache 2.0 | not measured | table published as an image, no number extracted | [card][holo31] |
| FocusUI-Qwen3-VL-2B | 2.21B | **none stated** | not measured | method: FocusUI-7B +3.7 % over GUI-Actor-7B on ScreenSpot-Pro, 1.44× faster at 30 % tokens | [card][focusui], [paper][fuipaper] |
| MiniCPM-V 2.0 | 3.43B | MiniCPM Model License (not Apache) | ~2 GB at Q4 | none for ScreenSpot; captioning and OCR focus | [card][minicpm2] |
| MiniCPM-V 4.7-1B | 1.55B | Apache 2.0 | ~1 GB at Q4 | not verified | [card][minicpm47] |
| Molmo2-4B | 4.85B | Apache 2.0 | ~3 GB at Q4 | 62.8 average over 15 academic benchmarks, no ScreenSpot | [card][molmo2] |

Two notes that keep this table honest. The ScreenSpot numbers in the Qwen3-VL
rows come from H Company's evaluation in the Holo2 card, not from Qwen, and they
are for the Thinking variant. FocusUI is a *method* for dropping visual tokens,
not a model family, and the only 2B checkpoint on Hugging Face is a third-party
upload with no licence tag and 28 downloads — it is not something to put in a
default path, whatever its paper reports.

The pattern in the numbers is consistent: models trained for grounding beat
general VLMs of the same size by a wide margin on ScreenSpot-Pro (57.2 against
41.4 at 4B), and the general model is what this repository has on the Spark
today. That is the gap worth closing, and it is a model choice, not an
architecture.

## 8. Recommendation, one line per role

* **`embed` — keep `embeddinggemma:300m`.** 8/9 top-1 and four correct acts,
  none wrong, 10.7 ms warm, 622 MB on disk. `embeddinggemma-2:440m` is not
  better at text on this fixture (7/9, two acts) and costs 200 MB more resident.
  Revisit when the candidate pool grows past a few dozen labels.
* **`vision` (`ground`) — keep `ahmadwaqar/holo-3.1:4b-q4` as the default
  pixel-target model.** 15/15 hits on the fixture, 0.74–0.76 s warm; captioning
  is not the default and a grounding role never answers scene descriptions
  (2026-12-18).
* **`caption` (stream) — off by default; reuse a local vision-capable chat
  model when wanted.** On 2026-12-18 `qwen3.5:4b` (already the `llm` role)
  described a 640×480 test image in **1.32 s warm** (5.15 s cold) and answered
  an animated stream fixture in 0.67–3.25 s; `qwen3-vl:2b-instruct` took 20.03 s
  cold / 1.55 s warm and `holo-3.1:4b` 0.97 s warm. The separate `caption` role
  therefore costs no extra disk when it points at `qwen3.5:4b`, and never
  competes with `vision` grounding. Legacy `vision --kind caption` element-list
  mode stays available for compatibility but is not the default: a 20–50 s
  element-list round trip is not a live step.
* **`vision.embed` — install `embeddinggemma-2:440m`, use it for at most a
  handful of crops.** 671 MB on disk, 924 MB resident, 534 ms per crop and no
  cheaper per crop no matter the size or the batching. It cannot carry the pixel
  path at 50 regions; it can answer for three.
* **Reranker — none. Do not add one yet.** The binding constraint is the margin,
  not the recall: on the 52-region window the top-1 was right 6 times out of 8
  and the median margin was 0.03. A reranker would need its own threshold
  calibration on real screens before it could change a decision, and
  `Qwen3-VL-Reranker-2B` costs another 2.13B parameters to do it.
* **On the Spark — the big multimodal model for the hard tail, and the 8B
  embedder only if crop retrieval ever earns its place.** The Spark already
  serves a 56.4B Q8_0 multimodal model over llama.cpp (62.3 GB, 3.2–4.0 s per
  image question measured). Bigger vision work belongs there, not on the laptop;
  nothing else was measured there for this document.

What that means in commands, and what each one costs:

| What | Command | Disk | Resident |
|---|---|---|---|
| path 2, unchanged | `ollama pull embeddinggemma:300m` | 622 MB | 737 MB |
| crops, when needed | `ollama pull embeddinggemma-2:440m` | 671 MB | 924 MB |
| stream caption, local | reuse `qwen3.5:4b` as `--role caption` | 0 extra (already `llm`) | measured in `pixels.md` §8.5 |
| legacy element-list caption, opt-in | `ollama pull qwen3-vl:2b-instruct` | 1.93 GB | 1.55 s warm on a test image |

Nothing else is needed. The initial state of this repository already has the
first row installed, so the recommendation for today is: change nothing, and
add 671 MB only when a screen has an icon that OCR cannot read.

## 9. Negative results, recorded so nobody repeats them

* `embeddinggemma-2:270m` has no projector layer. It cannot take an image. The
  first claim to check about "a Gemma embedding that takes images" is which tag.
* `ollama pull embeddinggemma-2:440m` failed twice on this machine on an IPv6
  dial to Cloudflare R2. `curl -L` over IPv4 fetched the same blobs at 2.0 MB/s.
  If a pull stalls at a low percentage, check the address family before the
  registry.
* Batching images does not amortise: four images in one call cost 2251 ms, the
  same 563 ms per image as four calls.
* Crop size does not change the price: 64×64 and 900×600 both cost about 590 ms,
  because the encoder always produces ~280 vision tokens.
* `dimensions: 128` on EmbeddingGemma 2 keeps the top-1 and removes every act.
  256 is the floor.
* nomic-embed-text scored 3/9 on the ranking fixture, with the right answer at
  rank 11 and rank 15 in some cases. It is the smallest model measured and it is
  not a candidate for this role.
* The captioning model's JSON mode is not a parser problem that a stricter
  prompt fixes: all ten elements came back labelled `"button"` with identical
  16×16 boxes. The model was not grounding; it was filling a schema.
* `rustdive models` prints `p50 0.0 ms` when the labels are already in the
  cache. Measure with `RUSTDIVE_NO_CACHE=1`, or the number will be the cache's.

## 10. What could not be tested here

* **`qwen3-vl:2b` / `4b` on this Mac.** Not pulled when this section was
  written: 1.93 GB and 3.34 GB at 2.0 MB/s, beyond the download budget for this
  document. Their disk sizes come from the Ollama registry, their grounding
  numbers from the sources above. Update 2026-12-18: `qwen3-vl:2b-instruct` was
  later installed and measured as a description model (`pixels.md` §8.5); `4b`
  remains unmeasured here.
* **Qwen3-VL-Embedding-2B.** Not in Ollama's library and there is no first-party
  GGUF, so it would need transformers or a third-party conversion. Not run.
  Its reported MMEB numbers are quoted, not reproduced.
* **Holo2-4B, Holo3.1-0.8B, MiniCPM-V, Molmo2-4B.** No Ollama tags (Holo,
  Molmo2) or not pulled (MiniCPM). Licences and parameter counts are from their
  cards; no latency, no accuracy on our screens.
* **Anything on the Spark except the one model it serves.** Only
  `Qwen4-35B-A3B` was reachable; the other candidates would need their own
  llama.cpp builds and downloads there.
* **A second application.** Every ranking number is from Finder. Whether OCR sat
  covers a browser or a terminal as well is unmeasured, and terminal text is the
  obvious risk.

## 11. Grounding on the fixture (2026-12-17)

`ahmadwaqar/holo-3.1:4b-q4` (3.7 GB, Q4_K_M, CLIP projector) behind Ollama
0.40.23 on the M4, asked for one JSON object `{"action":"left_click","x":…,
"y":…}` in the `[0,1000]` image space, on the 880×904 fixture window of
`bench/fixture.swift` (window origin 240,330 pt at 2×):

| Goal | hits | warm |
|---|---|---|
| `Add` | 3/3 | 0.74–0.75 s |
| `Clear` | 3/3 | 0.74–0.75 s |
| `Save` | 3/3 | 0.74–0.75 s |
| `Delete all` | 3/3 | 0.75–0.76 s |
| `Name` | 3/3 | 0.74–0.75 s |

15 of 15 points fell inside the element's accessibility rectangle, and the
three repetitions of a goal returned the same coordinate. The first call over
a new image cost 4.2–4.4 s (image prefix cold), then 0.74–0.76 s while the
same screenshot was reused. Through the OpenAI `tools` schema the same model
answered in `content` with a malformed pair (`"coordinate":106, 825`) and no
tool call; the plain JSON request is the shape the `ground` kind sends, and
the parser also accepts `{"coordinate": [x,y]}` and `{"coordinate": 104,
"y": 828}`.

Wiring: `rustdive config set --role vision --kind ground --url HOST:PORT
--model NAME` (or `RUSTDIVE_VISION_KIND=ground`). `see --pid P --goal NAME`
returns one 24×24 px box centred on the point; `run --pixels` asks a `ground`
model even when OCR read other text, while `caption` and `embed` stay limited
to windows where OCR read nothing.

## Reproducing

```sh
python3 bench/models.py inventory
python3 bench/models.py latency --model embeddinggemma:300m --n 25
python3 bench/models.py latency --model embeddinggemma-2:440m-local --n 25 --image win.png
python3 bench/models.py rank --models embeddinggemma:300m,nomic-embed-text:latest,embeddinggemma-2:440m-local
python3 bench/models.py rank --models embeddinggemma-2:440m-local --dimensions 256
python3 bench/models.py ocr --image win.png
python3 bench/models.py pixel --shot win.png
python3 bench/models.py chat --image win16.png --no-think      # the Spark endpoint
```

`bench/ocr_lines.swift` compiles on first use into `/tmp/ocr_lines`. The window
screenshot is not in the repository — it is a picture of a desktop — so the
`pixel` and `ocr` probes need one taken on the machine they run on:

```sh
screencapture -x -o win.png          # the whole screen
screencapture -x -o -l <window-id> win.png   # one window, id from CGWindowListCopyWindowInfo
```

The first OCR call in a fresh process cost 29.4 s on this machine (framework
load); the numbers in this document are warm, and the script warms up before it
measures. The Spark probe wants a smaller image than the retina screenshot:

```sh
sips -Z 1600 win.png --out win16.png
```

[eg2]: https://huggingface.co/google/embeddinggemma-2
[q3vle]: https://huggingface.co/Qwen/Qwen3-VL-Embedding-2B
[jina]: https://huggingface.co/jinaai/jina-clip-v2
[siglip2]: https://huggingface.co/google/siglip2-base-patch16-224
[nev]: https://huggingface.co/nomic-ai/nomic-embed-vision-v1.5
[colpali]: https://huggingface.co/vidore/colpali-v1.3
[mclip]: https://huggingface.co/apple/MobileCLIP-S2
[q3vl2]: https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct
[q3vl4]: https://huggingface.co/Qwen/Qwen3-VL-4B-Instruct
[holo2]: https://huggingface.co/Hcompany/Holo2-4B
[holo31]: https://huggingface.co/Hcompany/Holo-3.1-0.8B
[focusui]: https://huggingface.co/yyyang/FocusUI-Qwen3-VL-2B
[fuipaper]: https://arxiv.org/abs/2601.03928
[minicpm2]: https://huggingface.co/openbmb/MiniCPM-V-2
[minicpm47]: https://huggingface.co/openbmb/MiniCPM-V-4.7-1B
[molmo2]: https://huggingface.co/allenai/Molmo2-4B
