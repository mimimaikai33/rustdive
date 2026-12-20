# The LLM round trip: what one planner call costs on this machine, and why

All numbers measured on the M4 MacBook (10-core, 16 GB), macOS 27.2.1, Ollama
0.40.24, local `http://127.0.0.1:11434`, on 2026-12-20. Every number came out
of `curl` against `/api/chat` or `/v1/chat/completions` with the request shape
`crates/rustdive-cli/src/llm.rs` sends (`chat_template_kwargs.enable_thinking
= false`, `reasoning_effort = "none"`, `keep_alive`), or out of the browser
bench (`bench/browser_bench.py`). Ollama reports `prompt_eval_duration`,
`eval_duration` and `load_duration` per response; those are the prefill,
decode and load numbers below. Token counts are Ollama's own
`prompt_eval_count` / `usage.completion_tokens`.

## 1. The two phases, measured separately

`qwen3.5:4b` (nvfp4, safetensors, MLX runner — the installed planner default),
synthetic element-list prompts, 64-token answers, warm model:

| Prompt tokens | Prefill | Prefill rate | Decode (64 tok) | Decode rate |
|---|---|---|---|---|
| 820 | 1791 ms | 458 tok/s | 2381 ms | 26.9 tok/s |
| 1620 | 3659 ms | 443 tok/s | 2441 ms | 26.2 tok/s |
| 5220 | 10189 ms | 512 tok/s | 2563 ms | 25.0 tok/s |
| 10620 | 22472 ms | 473 tok/s | 2785 ms | 23.0 tok/s |

Cold prefill runs at **~440–510 tok/s**, decode at **~25 tok/s**. Both are
slow for an M4; decode is the per-step dominant because every planner answer
costs it in full while prefill can be cached (below).

## 2. The KV cache is real and large — and `keep_alive` is what keeps it

Identical prompt sent twice in a row, model held warm by `keep_alive: 30m`:

| Request | Prefill | Wall |
|---|---|---|
| first (cold) | 13264 ms | 15886 ms |
| identical repeat | **28 ms** | 2662 ms |

llama.cpp reuses the longest identical prompt **prefix** between requests.
A different prompt of the same size pays full prefill again (13535 ms), so
this is prefix caching, not response caching. `num_ctx` (2048/4096/default)
measured **no effect** on cold prefill — an earlier 151 ms outlier was a
cache hit, not a `num_ctx` win. Consequence for RustDive: the
`keep_alive` added in `86a0ab2` does not only avoid model reloads, it is what
keeps the prefix cache alive between planner steps.

## 3. Planner prompt geometry (measured on the real prompt builder)

`user_with_layout_and_memory` + `system()`, measured with a temporary test
since removed; realistic Safari menu bar, realistic OCR drift (two lines
change after one action):

| Quantity | Before `211de0d` | After `211de0d` |
|---|---|---|
| System prompt | 9398 chars (~2349 tok) | 9548 chars (~2387 tok) |
| User prompt, step 1 | 1392 chars (~348 tok) | 1547 chars (~386 tok) |
| Shared prefix between step 1 and 2 | 391 chars (28%) | 623 chars (40%) |
| Cold tail per step | ~359 tok | ~240 tok |

The OCR block used to sit in the middle of the user prompt and changes after
most actions, so everything behind it (menu bar, history) was re-prefilled
every step. `211de0d` moves every stable block (goal, elements, menus,
search hint) in front of the changing ones (OCR, history, observations).
The system prompt is identical every call and stands first, so it is cached
after the first step of a run; its ~2400 tokens are paid once per cold model,
not per step.

## 4. Model candidates, pulled, measured, rejected on this machine

Same protocol as §1–§2, each candidate pulled for the measurement and
removed again afterwards:

| Model | Cold prefill | Decode | Verdict |
|---|---|---|---|
| `qwen3.5:4b` nvfp4/MLX (installed) | ~440–510 tok/s | ~25 tok/s | **kept** — fastest of the candidates here |
| `qwen3.5:4b-q4_K_M` (GGUF) | ~276–318 tok/s | ~23–24 tok/s | slower at both phases |
| `qwen3.5:2b` | ~886–1027 tok/s | ~31 tok/s | prefill 2× faster, decode barely faster; answer JSON weaker (invented field names like `click_element_1`); also produced 128 thinking tokens when the request did not disable thinking |
| `qwen3.5:4b-mtp-q8_0` (MTP speculative decoding) | — | ~10 tok/s effective warm | net loss on Metal, matches ggml-org/llama.cpp#23752 |
| `qwen3-vl:2b-instruct` (installed) | ~239–319 tok/s | ~12–46 tok/s | weakest planner in the browser bench (click-instead-of-type, no done claim) |

Caveat on the candidate measurements: several models were loaded at once
during the comparison (16 GB RAM total), so individual walls include some
swap pressure; the rates above are the per-phase numbers Ollama reported,
and the ranking (nvfp4/MLX fastest here) was consistent across repetitions.

## 5. What one round trip costs end to end

With the request shape RustDive sends, a small prompt (432 tokens) and a
short answer, `qwen3.5:4b`:

| Situation | Wall |
|---|---|
| cold (model just loaded) | 2073 ms |
| warm, prefix cached, 22-token answer | **1083 ms** |
| warm, prefix cached, capped at 64 tokens | 1030 ms |

So sub-2-second planner round trips are reachable on this machine when three
things hold together: the model stays warm (`keep_alive`), the prompt prefix
stays stable (block order, §3), and the answer stays short (§6). The browser
bench before those levers measured 3.5–4.5 s of model time per round trip;
the dominant avoidable cost was answer length (60–120 tokens of `why` prose
at 25 tok/s = 2.4–4.8 s of decode alone).

## 6. Levers, in order of measured impact

1. **Short answers.** `211de0d` caps `why` at 8 words in the system prompt.
   At ~25 tok/s every saved answer token is ~40 ms of wall time.
2. **Stable prompt prefix.** `211de0d` block order (§3); `86a0ab2`
   `keep_alive` keeps the cache alive between steps.
3. **Fewer round trips.** One walk per command (`a9dca00`) and doing
   focus→type→save as the model plans them; every avoided round trip saves
   its full cost.
4. Model choice: measured and rejected (§4). The installed nvfp4/MLX
   `qwen3.5:4b` is the fastest planner candidate on this machine today.

Not measured here: other inference servers (bare llama.cpp, mlx-lm) behind
the same `/v1/chat/completions` surface — the client already speaks that
protocol, so a faster server is a config change, not a code change.

## 7. Engine comparison on this machine (2026-12-20, same evening)

Same protocol as §1 (`/v1/chat/completions`, thinking off, 64-token answers),
`qwen3.5:4b` in each engine's own format. llama.cpp numbers are the server's
own `timings` fields; Ollama numbers are its `prompt_eval_duration` /
`eval_duration`.

| Engine | Model format | Cold prefill | Decode | Cache repeat prefill |
|---|---|---|---|---|
| Ollama 0.40.24 (MLX runner) | nvfp4 safetensors | ~440–510 tok/s | ~25 tok/s | 28 ms |
| Ollama 0.40.24 (llama runner) | GGUF q4_K_M | ~276–318 tok/s | ~23–24 tok/s | 82–84 ms |
| **bare llama-server (brew llama.cpp, Metal)** | GGUF q4_K_M | ~352–363 tok/s | **29–32 tok/s** | 50–53 ms |
| mlx-lm 0.29.1 / 0.31.3 | MLX | — | — | **not measurable: `Model type qwen3_5 not supported`** |

**Bare llama.cpp wins the decode phase by ~25% over Ollama's MLX runner**
(29–32 vs 25 tok/s) and keeps a working prefix cache (50 ms repeat). Ollama's
GGUF runner is the slowest of the three. mlx-lm could not be measured: both
the installed 0.29.1 and the latest 0.31.3 refuse the qwen3.5 architecture
(`ValueError: Model type qwen3_5 not supported`), so there is no MLX-engine
number for this model family on this machine today. Apple's `fm` CLI exists
(`/usr/bin/fm`) but is an interactive TUI, not scriptable for measurement.

Practical consequence: RustDive already speaks `/v1/chat/completions`, so
pointing the planner role at a bare `llama-server` is a **config change, not
a code change** — the measured decode gain is ~25%, at the cost of giving up
Ollama's model management.

## 8. Decider role: measured and rejected small models

`classify_intent` (every user sentence) and `classify_output` (before every
shown/spoken answer) fall back to the `llm` role when no `decider` is
configured — on this machine that is the planner's `qwen3.5:4b`. Tested as
separate decider models, same 7-sentence set (ACTION/QUESTION/SMALLTALK),
thinking off, warm:

| Decider candidate | Correct | Warm latency | Verdict |
|---|---|---|---|
| `qwen3.5:0.8b` | 5/7 | 71–352 ms | too weak for a safety-relevant check |
| `qwen3.5:2b` | 4/7 | 123–339 ms | worse, truncated words ("SMAL") |
| `qwen3-vl:2b-instruct` | 0/7 | — | `llama-server completion error: Compute error` on this Ollama |

Decision: **decider stays on the `llm` fallback (qwen3.5:4b)**; the config
entry was removed again after measurement. Two mitigating facts measured
along the way: the classifiers fire **before/after** a planner run, not
between its steps, so the planner's prefix cache stays intact *within* a run;
and `caption` was disabled in the config (it shared the planner model and
would evict its cache during video work). All candidate models were removed
again after measuring.

## 9. Final bench under the end configuration (2026-12-20, late)

`bench/browser_bench.py`, 3 tasks × 2 reps, `qwen3.5:4b` only, after all
prompt fixes (`211de0d`) with `caption` disabled. **6/6 runs `done`, every
oracle green.** Model time per round trip, cold first rep vs warm second rep
of the same task:

| Task | rep 1 (cold goal) | rep 2 (warm) |
|---|---|---|
| single_click | 8643 ms/rt | 3406 ms/rt |
| form_fill | 4680 ms/rt | **964 ms/rt** |
| multi_step | 3176 ms/rt | **1671 ms/rt** |

The pattern is stable across every bench round measured today: the first rep
of a task pays a cold prompt (new goal, new page), the second rep reuses the
prefix cache and lands at **~1.0–1.7 s per round trip** on multi-step runs.
Sub-second round trips (964 ms) appear when goal, page and prefix all match.
The remaining cold-start cost is the full prompt prefill of a new goal —
addressed by §6 levers 1–3, not by a different model (§4) or engine (§7).
