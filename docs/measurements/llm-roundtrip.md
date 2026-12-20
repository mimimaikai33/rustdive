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
