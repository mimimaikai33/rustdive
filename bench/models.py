#!/usr/bin/env python3
"""What the local models cost, and what they get right.

Four probes, one file, so that a claim in docs/measurements/models.md can be
re-run instead of believed:

  inventory   what Ollama has, how big it is, which capabilities it reports
  latency     p50/p90 over n calls: text, one image, and a cold start
  rank        the same goals against the same candidate labels for each model
  pixel       OCR of one screen against per-crop image embeddings, on a live
              window, with the accessibility tree as ground truth

Every number printed here was produced by running it. No value is a constant
in this file.

Usage:
  python3 bench/models.py inventory
  python3 bench/models.py latency --model embeddinggemma:300m --n 25
  python3 bench/models.py rank --models embeddinggemma:300m,nomic-embed-text:latest
  python3 bench/models.py pixel --pid 679 --shot /tmp/shot.png
"""

import argparse
import base64
import json
import os
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request

OLLAMA = os.environ.get("RUSTDIVE_OLLAMA", "http://127.0.0.1:11434")
SPARK = os.environ.get("RUSTDIVE_SPARK", "http://100.105.13.60:8000")
HERE = os.path.dirname(os.path.abspath(__file__))
CASES = os.path.join(HERE, "models_cases.json")


# --- HTTP ------------------------------------------------------------------
def post(url, body, timeout=240):
    req = urllib.request.Request(
        url, data=json.dumps(body).encode(), headers={"Content-Type": "application/json"}
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=timeout) as r:
        raw = r.read()
    return json.loads(raw), (time.perf_counter() - t0) * 1000.0


def embed(model, inputs, dimensions=None, keep_alive=None, base=OLLAMA):
    body = {"model": model, "input": inputs}
    if dimensions:
        body["dimensions"] = dimensions
    if keep_alive is not None:
        body["keep_alive"] = keep_alive
    d, ms = post(f"{base}/api/embed", body)
    return d.get("embeddings", []), ms, d


def cosine(a, b):
    num = sum(x * y for x, y in zip(a, b))
    na = sum(x * x for x in a) ** 0.5
    nb = sum(y * y for y in b) ** 0.5
    return num / (na * nb) if na and nb else 0.0


def pct(xs, p):
    xs = sorted(xs)
    if not xs:
        return 0.0
    k = min(len(xs) - 1, max(0, int(round((p / 100.0) * len(xs) + 0.5)) - 1))
    return xs[k]


# --- inventory -------------------------------------------------------------
def cmd_inventory(_args):
    tags, _ = get(f"{OLLAMA}/api/tags")
    ps, _ = get(f"{OLLAMA}/api/ps")
    loaded = {m["name"]: m for m in ps.get("models", [])}
    print(f"{'model':38s} {'disk MB':>8s} {'params':>9s} {'dim':>5s} {'ctx':>7s}  capabilities")
    for m in sorted(tags.get("models", []), key=lambda x: x["name"]):
        d = m.get("details", {})
        print(
            f"{m['name']:38s} {m['size']/1e6:8.1f} {d.get('parameter_size',''):>9s} "
            f"{str(d.get('embedding_length','')):>5s} {str(d.get('context_length','')):>7s}  "
            f"{','.join(m.get('capabilities', []))}"
        )
    if loaded:
        print("\nresident (from /api/ps, Ollama's own accounting):")
        for name, m in loaded.items():
            print(f"  {name:36s} {m.get('size',0)/1e6:8.1f} MB  {m.get('size_vram',0)/1e6:8.1f} MB in VRAM")


def get(url, timeout=30):
    t0 = time.perf_counter()
    with urllib.request.urlopen(url, timeout=timeout) as r:
        return json.loads(r.read()), (time.perf_counter() - t0) * 1000.0


# --- latency ---------------------------------------------------------------
def cmd_latency(args):
    model = args.model
    # A cold start: unload, then time the first call. Ollama reports how much of
    # that call was loading, in nanoseconds.
    embed(model, "warm", keep_alive=0)
    time.sleep(1.0)
    _v, cold_ms, cold = embed(model, "search for invoices", keep_alive=args.keep_alive)

    texts = ["search for invoices"]
    ts = []
    for _ in range(args.n):
        _v, ms, meta = embed(model, texts)
        ts.append(ms)
    print(f"{model}")
    print(f"  text, cold first call      {cold_ms:8.1f} ms  (load {cold.get('load_duration',0)/1e6:.1f} ms)")
    print(f"  text, warm p50/p90         {statistics.median(ts):8.1f} / {pct(ts,90):.1f} ms  (n={len(ts)})")

    if args.image:
        b64 = base64.b64encode(open(args.image, "rb").read()).decode()
        for _ in range(3):
            embed(model, {"image": b64})
        ts = []
        for _ in range(min(args.n, 15)):
            v, ms, meta = embed(model, {"image": b64})
            ts.append(ms)
        print(f"  image, p50/p90             {statistics.median(ts):8.1f} / {pct(ts,90):.1f} ms  "
              f"dim={len(v[0])} tokens={meta.get('prompt_eval_count')}")
        # batching: does one call with k images cost less than k calls?
        k = 4
        batch = [{"image": b64}] * k
        embed(model, batch)
        tb = []
        for _ in range(3):
            _v, ms, _m = embed(model, batch)
            tb.append(ms)
        print(f"  image x{k} in one call       {statistics.median(tb):8.1f} ms "
              f"= {statistics.median(tb)/k:.1f} ms per image")


# --- ranking ---------------------------------------------------------------
def cmd_rank(args):
    cases = json.load(open(CASES))
    dims = args.dimensions
    models = [m.strip() for m in args.models.split(",") if m.strip()]
    print(f"{len(cases['goals'])} goals, {len(cases['candidates'])} candidates, "
          f"from {cases['source']}\n")
    # The gate the tool uses: vector::Thresholds::default().
    MIN_BEST, MIN_MARGIN = 0.50, 0.10
    tally = {m: {"top1": 0, "act": 0, "act_right": 0, "act_wrong": 0, "ms": []} for m in models}

    print(f"{'goal':34s} " + " ".join(f"{m.split(':')[0][:13]:>13s}" for m in models))
    for goal, want in cases["goals"]:
        row = f"{goal:34s} "
        for m in models:
            vecs, ms, _meta = embed(m, [goal] + cases["candidates"],
                                    dimensions=(dims if dims else None))
            tally[m]["ms"].append(ms)
            g, cands = vecs[0], vecs[1:]
            order = sorted(range(len(cands)), key=lambda i: cosine(g, cands[i]), reverse=True)
            best = cosine(g, cands[order[0]])
            margin = best - cosine(g, cands[order[1]])
            hit = order[0] == want
            acts = best >= MIN_BEST and margin >= MIN_MARGIN
            tally[m]["top1"] += 1 if hit else 0
            if acts:
                tally[m]["act"] += 1
                tally[m]["act_right" if hit else "act_wrong"] += 1
            cell = ("act" if acts else "---") + ("/ok" if hit else "/no")
            row += f" {cell:>6s} m{margin:.2f}"
        print(row)

    print()
    print(f"{'model':38s} {'top-1':>6s} {'acts':>5s} {'right':>6s} {'wrong':>6s} {'p50 call':>9s}")
    for m in models:
        t = tally[m]
        print(f"{m:38s} {t['top1']:>3d}/{len(cases['goals'])} {t['act']:>5d} "
              f"{t['act_right']:>6d} {t['act_wrong']:>6d} {statistics.median(t['ms']):7.1f} ms")


# --- OCR -------------------------------------------------------------------
def ocr(image, binary="/tmp/ocr_lines", fast=False):
    if not os.path.exists(binary):
        subprocess.run(
            ["swiftc", "-O", os.path.join(HERE, "ocr_lines.swift"), "-o", binary],
            check=True, capture_output=True,
        )
    cmd = [binary, image] + (["--fast"] if fast else [])
    t0 = time.perf_counter()
    out = subprocess.run(cmd, capture_output=True, check=True).stdout
    wall = (time.perf_counter() - t0) * 1000.0
    d = json.loads(out)
    d["wall_ms"] = wall
    return d


def cmd_ocr(args):
    d = ocr(args.image, fast=args.fast)
    print(f"{args.image}: {d['count']} lines, {d['px'][0]}x{d['px'][1]}, "
          f"request {d['ms']:.1f} ms, process wall {d['wall_ms']:.1f} ms")
    for l in d["lines"][: args.show]:
        print(f"  {l['conf']:.2f} {l['text'][:70]}")


# --- pixel path ------------------------------------------------------------
def candidates_of(pid, maxn=24):
    """The same pool `plan::semantic_pool` builds: enabled, has actions, area > 0,
    label or identifier or value, cleaned, one per text, 80 chars at most."""
    out = subprocess.run(
        ["target/debug/rustdive", "dump", "--pid", str(pid)],
        capture_output=True, text=True, check=True, cwd=os.path.dirname(HERE),
    ).stdout
    seen, pool = set(), []
    for line in out.splitlines():
        try:
            n = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not n.get("enabled") or not n.get("actions"):
            continue
        b = n["bounds"]
        if b["w"] * b["h"] <= 0:
            continue
        raw = (n.get("label") or n.get("identifier") or n.get("value") or "").strip()
        if not raw:
            continue
        text = f"{n['role'].removeprefix('AX')}: {clean_label(raw)}"
        if not text or len(text) > 80 or text in seen:
            continue
        seen.add(text)
        pool.append({"text": text, "x": b["x"], "y": b["y"], "w": b["w"], "h": b["h"]})
        if len(pool) >= maxn:
            break
    return pool


def clean_label(label):
    """`plan::clean_label`: drop ", 2 Objekte", ", Fehler", ", 494,4 GB" tails."""
    cur = label.strip()
    for _ in range(3):
        if ", " not in cur:
            break
        head, tail = cur.rsplit(", ", 1)
        t = tail.strip()
        status = (
            t == "Fehler"
            or "Objekt" in t
            or "Elemente" in t
            or "Eintr" in t
            or t.startswith("von ")
            or (t[:1].isdigit() and ("GB" in t or "MB" in t or "KB" in t))
        )
        if not status or not head.strip():
            break
        cur = head.strip()
    return cur


def crop(shot, box, out):
    """Crop in pixels. sips takes height before width, and the offset as y first."""
    x, y, w, h = (int(round(box[k])) for k in ("x", "y", "w", "h"))
    subprocess.run(
        ["sips", "-c", str(max(1, h)), str(max(1, w)), "--cropOffset", str(y), str(x),
         shot, "--out", out],
        capture_output=True, check=True,
    )
    return out


def cmd_pool(args):
    for i, c in enumerate(candidates_of(args.pid, args.max)):
        print(f"{i:3d}  {c['text'][:60]:62s} {int(c['x']):5d},{int(c['y']):5d} "
              f"{int(c['w']):4d}x{int(c['h']):3d}")


def cmd_pixel(args):
    """The same regions, ranked two ways.

    Regions are the OCR lines of one window. That is the only candidate set the
    pixel path needs: a line of text with a box. Each region is then ranked
    (a) by its text, through the text embedder the tool already uses, and
    (b) by its image crop, through a multimodal embedder. Same goals, same
    ground truth, one variable: text or pixels.
    """
    shot = args.shot
    size = subprocess.run(["sips", "-g", "pixelWidth", "-g", "pixelHeight", shot],
                          capture_output=True, text=True).stdout
    W = int(size.split("pixelWidth:")[1].split()[0])
    H = int(size.split("pixelHeight:")[1].split()[0])

    lines = []
    for _ in range(3):  # warm
        d = ocr(shot)
    d = ocr(shot)
    for l in d["lines"]:
        if len(l["text"].strip()) < 2:
            continue
        # Vision reports normalized boxes with the origin bottom left.
        lines.append({
            "text": l["text"].strip(),
            "x": l["x"] * W,
            "y": (1.0 - l["y"] - l["h"]) * H,
            "w": l["w"] * W,
            "h": l["h"] * H,
        })
    print(f"{shot}: {W}x{H} px, {len(lines)} text regions, "
          f"OCR {d['ms']:.1f} ms (request) / {d['wall_ms']:.1f} ms (process)")

    # (a) one text call for every region, as path 2 would do it.
    tv, t_ms, _m = embed(args.model, [l["text"] for l in lines])
    print(f"text embeddings for all {len(lines)} regions: {t_ms:.1f} ms in one call")

    # (b) one call per crop. There is no cheaper way: the media is per entry.
    iv, t_crop = [], []
    for i, l in enumerate(lines):
        f = crop(shot, l, f"/tmp/pixel_crop_{i}.png")
        b64 = base64.b64encode(open(f, "rb").read()).decode()
        v, ms, meta = embed(args.model, {"image": b64})
        t_crop.append(ms)
        iv.append(v[0])
    print(f"image embeddings for all {len(lines)} regions: {sum(t_crop):.0f} ms total, "
          f"p50 {statistics.median(t_crop):.1f} ms per crop, "
          f"{meta.get('prompt_eval_count')} tokens per crop")

    cases = json.load(open(CASES))
    print(f"\n{'goal':30s} {'text':>22s} {'image':>22s}")
    tx_hit = im_hit = 0
    for goal, want in cases["pixel_goals"]:
        g, _ms, _m = embed(args.model, goal)
        g = g[0]

        def top(vecs):
            order = sorted(range(len(vecs)), key=lambda i: cosine(g, vecs[i]), reverse=True)
            got = lines[order[0]]["text"]
            ok = want.lower() in got.lower()
            margin = cosine(g, vecs[order[0]]) - cosine(g, vecs[order[1]])
            return ok, got, margin

        ok_t, got_t, m_t = top(tv)
        ok_i, got_i, m_i = top(iv)
        tx_hit += ok_t
        im_hit += ok_i
        print(f"{goal:30s} {'hit ' if ok_t else 'MISS'} {got_t[:12]:12s} m{m_t:+.2f}  "
              f"{'hit ' if ok_i else 'MISS'} {got_i[:12]:12s} m{m_i:+.2f}")
    n = len(cases["pixel_goals"])
    print(f"\n  text  {tx_hit}/{n}   image {im_hit}/{n}")


# --- the captioning alternative -------------------------------------------
def cmd_chat(args):
    """One grounding round trip to a vision-language server, timed."""
    b64 = base64.b64encode(open(args.image, "rb").read()).decode()
    prompt = ("Name the clickable elements in this screenshot. Answer as JSON: "
              '{"elements":[{"label":"...","x":0,"y":0,"w":0,"h":0}]} '
              "with pixel coordinates.")
    body = {
        "model": args.model,
        "temperature": 0,
        "max_tokens": args.max_tokens,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": prompt},
            {"type": "image_url", "image_url": {"url": f"data:image/png;base64,{b64}"}},
        ]}],
    }
    if args.no_think:
        body["chat_template_kwargs"] = {"enable_thinking": False}
    d, ms = post(f"{SPARK}/v1/chat/completions", body, timeout=300)
    msg = d["choices"][0]["message"]
    text = (msg.get("content") or "").strip()
    print(f"{args.model}: {ms:.0f} ms, {len(text)} chars, "
          f"usage {d.get('usage', {}).get('prompt_tokens')}/{d.get('usage', {}).get('completion_tokens')} tokens")
    print(text[:600])


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)

    sub.add_parser("inventory")

    p = sub.add_parser("latency")
    p.add_argument("--model", default="embeddinggemma:300m")
    p.add_argument("--n", type=int, default=25)
    p.add_argument("--image", default="")
    p.add_argument("--keep-alive", default="5m")

    p = sub.add_parser("rank")
    p.add_argument("--models", default="embeddinggemma:300m,nomic-embed-text:latest")
    p.add_argument("--dimensions", type=int, default=0)

    p = sub.add_parser("ocr")
    p.add_argument("--image", required=True)
    p.add_argument("--fast", action="store_true")
    p.add_argument("--show", type=int, default=10)

    p = sub.add_parser("pixel")
    p.add_argument("--shot", required=True)
    p.add_argument("--model", default="embeddinggemma-2:440m-local")

    p = sub.add_parser("pool")
    p.add_argument("--pid", type=int, required=True)
    p.add_argument("--max", type=int, default=24)

    p = sub.add_parser("chat")
    p.add_argument("--image", required=True)
    p.add_argument("--model", default="Qwen4-35B-A3B")
    p.add_argument("--max-tokens", type=int, default=512)
    p.add_argument("--no-think", action="store_true")

    a = ap.parse_args()
    {"inventory": cmd_inventory, "latency": cmd_latency, "rank": cmd_rank,
     "ocr": cmd_ocr, "pixel": cmd_pixel, "chat": cmd_chat, "pool": cmd_pool}[a.cmd](a)


if __name__ == "__main__":
    main()
