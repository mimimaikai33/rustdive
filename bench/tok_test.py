#!/usr/bin/env python3
"""Baseline measurement for rustdive: prefill and decode cost of a local model
on this machine, against a prompt meant to resemble an AX tree.

Why this is the most important number in the project:
The plan rests on two budgets: 800 prefill tokens per step and 6 decode tokens
per action. If the prefill of a cold 800-token input costs 1.5 s, path 2
(100-300 ms) only exists with a KV prefix cache, and the cache hit rate becomes
the actual metric.

Note on language: the prompt and the tree literals below are German on purpose.
They are the measured input, so their byte length is part of every number this
script prints. Translating them would invalidate the measurement.

Usage: python3 bench/tok_test.py [model]
"""

import json
import statistics
import sys
import time
import urllib.request

HOST = "http://127.0.0.1:11434"
MODEL = sys.argv[1] if len(sys.argv) > 1 else "qwen3:1.7b"
RUNS = 3


def ax_prompt(lines: int) -> str:
    """Synthetic AX tree in the format rustdive will produce later.

    The German instruction lines and the label pattern are the measured input;
    keep them verbatim.
    """
    roles = ["button", "textfield", "checkbox", "menuitem", "link", "statictext"]
    out = [
        "Du bist ein GUI-Agent. Waehle aus dem folgenden Accessibility-Tree",
        "genau einen Knoten als naechstes Ziel. Antworte nur mit der node_id.",
        "",
        "<tree>",
    ]
    for i in range(lines):
        r = roles[i % len(roles)]
        out.append(
            f'[id:n{i:04x}] role={r} label="Element {i}" '
            f'value="v{i}" bbox={40 + i * 3},{(i * 7) % 900},110,26 '
            f'states=focusable,enabled actions=AXPress AXShowMenu'
        )
    out += ["</tree>", ""]
    return "\n".join(out)


def call(prompt: str, num_predict: int) -> dict:
    body = {
        "model": MODEL,
        "prompt": prompt,
        "stream": False,
        "think": False,
        "options": {
            "temperature": 0,
            "seed": 42,
            "num_predict": num_predict,
            "num_ctx": 4096,
            "top_k": 1,
        },
    }
    req = urllib.request.Request(
        f"{HOST}/api/generate",
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=300) as r:
        return json.loads(r.read())


def ms(ns: float) -> float:
    return ns / 1_000_000.0


def report(label: str, r: dict) -> dict:
    pe_n, pe_d = r.get("prompt_eval_count", 0), r.get("prompt_eval_duration", 0)
    ev_n, ev_d = r.get("eval_count", 0), r.get("eval_duration", 0)
    prefill_ms = ms(pe_d) / max(pe_n, 1)
    decode_tok_s = (ev_n / (ev_d / 1e9)) if ev_d else 0.0
    print(
        f"{label:<22} prefill {pe_n:>4} tok in {ms(pe_d):>8.1f} ms "
        f"({prefill_ms:>6.2f} ms/tok) | decode {ev_n:>2} tok in {ms(ev_d):>7.1f} ms "
        f"({decode_tok_s:>5.1f} tok/s)"
    )
    return {
        "prefill_tokens": pe_n,
        "prefill_ms": ms(pe_d),
        "prefill_ms_per_tok": prefill_ms,
        "decode_tokens": ev_n,
        "decode_ms": ms(ev_d),
        "decode_tok_s": decode_tok_s,
    }


def main() -> None:
    print(f"Model: {MODEL}   host: {HOST}\n")

    print("== Warm-up (loads weights, not counted) ==")
    warm = call(ax_prompt(4), 1)
    print(f"   load_duration {ms(warm.get('load_duration', 0)):.0f} ms\n")

    print("== A: COLD PREFILL with a growing AX tree ==")
    cold = {}
    for lines in (4, 16, 32):
        p = ax_prompt(lines)
        r = call(p, 6)
        cold[lines] = report(f"  {lines:>2} rows", r)
        # Small gap so that an identical prefix cannot produce a cache effect.
        call("x", 1)

    print("\n== B: DECODE BUDGET, 6 tokens (what one click may cost) ==")
    dec = []
    for i in range(RUNS):
        # "Variante" is part of the prompt sent to the model, so it stays.
        r = call(ax_prompt(32) + f"\nVariante {i}", 6)
        d = report(f"  run {i + 1}", r)
        dec.append(d["decode_ms"])

    print("\n== C: PREFIX CACHE (identical prefix, 3 times in a row) ==")
    p = ax_prompt(32)
    cache = []
    for i in range(3):
        r = call(p, 6)
        d = report(f"  run {i + 1}", r)
        cache.append(d["prefill_ms"])

    print("\n" + "=" * 78)
    print("EVALUATION against the plan targets")
    print("=" * 78)
    hot = cold[32]
    print(f"Prefill 1024-token tree : {hot['prefill_ms']:8.1f} ms   (target: < 300)")
    print(f"Decode 6 tokens         : {statistics.median(dec):8.1f} ms   (target: 53-75 ms)")
    print(f"  -> per token          : {statistics.median(dec) / 6:8.2f} ms")
    if cache[0] > 0:
        speedup = cache[0] / max(cache[-1], 0.001)
        print(f"Prefix-cache gain       : {speedup:8.2f}x  ({cache[0]:.0f} -> {cache[-1]:.0f} ms)")
        print(f"Cache hit rate needed   : to keep an 800-token prefill under 300 ms")
    print()
    print("Path 2 (tiny LM) is viable if decode-6 + prefill(cached) < 300 ms.")


if __name__ == "__main__":
    main()
