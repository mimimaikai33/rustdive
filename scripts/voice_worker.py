#!/usr/bin/env python3
"""Persistent local TTS worker for RustDive.

Reads one JSON request per line on stdin and answers with one JSON line on
stdout. The engine is loaded once per process, so the model load cost is paid
before the first sentence and every later one is warm.

    {"id": 1, "engine": "supertonic", "lang": "de", "voice": "F1", "text": "..."}
    {"id": 1, "ok": true, "wav": "/tmp/...", "synth_ms": 1040.0}

Engines:
  supertonic  Supertonic 3 (ONNX), 31 languages incl. de/en, styles F1-F5/M1-M5
  kokoro      Kokoro-82M (PyTorch), English, voices af_heart/af_bella/...
"""

import argparse
import json
import os
import sys
import time
import uuid

import numpy as np
import soundfile as sf


def load_supertonic():
    from supertonic import TTS

    model_dir = os.environ.get(
        "RUSTDIVE_SUPERTONIC_DIR", os.path.expanduser("~/.cache/supertonic3")
    )
    engine = TTS(model="supertonic-3", model_dir=model_dir, auto_download=False)
    styles = {}

    def synth(req, path):
        voice = req.get("voice") or "F1"
        if voice not in styles:
            styles[voice] = engine.get_voice_style(voice)
        wav, _ = engine.synthesize(
            req["text"],
            voice_style=styles[voice],
            total_steps=int(req.get("steps") or 8),
            speed=float(req.get("speed") or 1.05),
            lang=req.get("lang") or "de",
        )
        engine.save_audio(wav, path)
        return 44100

    return synth


def load_kokoro():
    from kokoro import KPipeline

    pipe = KPipeline(lang_code="a", repo_id="hexgrad/Kokoro-82M")

    def synth(req, path):
        voice = req.get("voice") or "af_heart"
        speed = float(req.get("speed") or 1.05)
        chunks = []
        for result in pipe(req["text"], voice=voice, speed=speed):
            audio = getattr(result, "audio", None)
            if audio is None:
                audio = result[2]
            if hasattr(audio, "numpy"):
                audio = audio.numpy()
            chunks.append(np.asarray(audio, dtype=np.float32))
        if not chunks:
            raise RuntimeError("kokoro returned no audio")
        audio = np.concatenate(chunks)
        if audio.ndim > 1:
            audio = audio.reshape(-1)
        sf.write(path, audio, 24000)
        return 24000

    return synth


LOADERS = {"supertonic": load_supertonic, "kokoro": load_kokoro}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--engine", required=True, choices=sorted(LOADERS))
    args = parser.parse_args()

    t0 = time.time()
    synth = LOADERS[args.engine]()
    load_ms = (time.time() - t0) * 1000.0
    # Ready line: the host waits for it before trusting the worker with text.
    print(json.dumps({"ready": True, "engine": args.engine, "load_ms": load_ms}), flush=True)

    out_dir = os.environ.get("RUSTDIVE_TTS_TMP", "/tmp")
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except Exception as exc:
            print(json.dumps({"id": None, "ok": False, "error": f"bad request: {exc}"}), flush=True)
            continue
        rid = req.get("id")
        try:
            if not req.get("text", "").strip():
                raise RuntimeError("empty text")
            t = time.time()
            path = os.path.join(out_dir, f"rustdive-voice-{os.getpid()}-{uuid.uuid4().hex[:8]}.wav")
            rate = synth(req, path)
            print(
                json.dumps(
                    {
                        "id": rid,
                        "ok": True,
                        "wav": path,
                        "synth_ms": round((time.time() - t) * 1000.0, 1),
                        "rate": rate,
                    }
                ),
                flush=True,
            )
        except Exception as exc:
            print(json.dumps({"id": rid, "ok": False, "error": str(exc)[:300]}), flush=True)


if __name__ == "__main__":
    main()
