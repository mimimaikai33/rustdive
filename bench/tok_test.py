#!/usr/bin/env python3
"""Nullpunkt-Messung fuer rustdive: Prefill- und Decode-Kosten eines lokalen
Modells auf dieser Maschine, gegen einen Prompt der einem AX-Tree aehneln soll.

Warum das die wichtigste Zahl des Projekts ist:
Der Plan haengt an zwei Budgets — 800 Token Prefill pro Schritt und 6 Token
Decode pro Aktion. Wenn der Prefill einer kalten 800-Token-Eingabe 1,5 s kostet,
existiert Pfad 2 (100-300 ms) nur mit KV-Prefix-Cache, und die Cache-Hit-Rate
wird zur eigentlichen Metrik.

Aufruf: python3 bench/tok_test.py [modell]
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
    """Synthetischer AX-Tree im Format, das rustdive spaeter erzeugt."""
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
    print(f"Modell: {MODEL}   Host: {HOST}\n")

    print("== Warmlauf (laedt Gewichte, zaehlt nicht) ==")
    warm = call(ax_prompt(4), 1)
    print(f"   load_duration {ms(warm.get('load_duration', 0)):.0f} ms\n")

    print("== A: KALTES PREFILL bei wachsendem AX-Tree ==")
    cold = {}
    for lines in (4, 16, 32):
        p = ax_prompt(lines)
        r = call(p, 6)
        cold[lines] = report(f"  {lines:>2} Zeilen", r)
        # kleiner Abstand, damit kein Cache-Effekt durch identischen Prefix
        call("x", 1)

    print("\n== B: DECODE-BUDGET, 6 Token (was ein Klick kosten darf) ==")
    dec = []
    for i in range(RUNS):
        r = call(ax_prompt(32) + f"\nVariante {i}", 6)
        d = report(f"  Lauf {i + 1}", r)
        dec.append(d["decode_ms"])

    print("\n== C: PREFIX-CACHE (identischer Prefix, 3x hintereinander) ==")
    p = ax_prompt(32)
    cache = []
    for i in range(3):
        r = call(p, 6)
        d = report(f"  Lauf {i + 1}", r)
        cache.append(d["prefill_ms"])

    print("\n" + "=" * 78)
    print("AUSWERTUNG gegen die Planziele")
    print("=" * 78)
    hot = cold[32]
    print(f"Prefill 1024-Token-Baum : {hot['prefill_ms']:8.1f} ms   (Ziel: < 300)")
    print(f"Decode 6 Token          : {statistics.median(dec):8.1f} ms   (Ziel: 53-75 ms)")
    print(f"  -> pro Token          : {statistics.median(dec) / 6:8.2f} ms")
    if cache[0] > 0:
        speedup = cache[0] / max(cache[-1], 0.001)
        print(f"Prefix-Cache Gewinn     : {speedup:8.2f}x  ({cache[0]:.0f} -> {cache[-1]:.0f} ms)")
        print(f"Cache-Hit-Rate noetig   : damit 800-Token-Prefill unter 300 ms bleibt")
    print()
    print("Pfad 2 (Tiny-LM) ist haltbar, wenn Decode-6 + Prefill(gecached) < 300 ms.")


if __name__ == "__main__":
    main()
