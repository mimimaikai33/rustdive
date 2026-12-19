#!/usr/bin/env python3
"""LoRA SFT / DPO trainer for RustDive planner traces, meant for the DGX Spark.

Python is used only for training here, never as a product runtime. Inputs come
from `bench/trace_flywheel.py`:

  train.jsonl        chat-format SFT pairs: {"messages":[{role,content},...]}
  eval.jsonl         held-out SFT pairs (never trained on)
  preferences.jsonl  {"prompt","chosen","rejected"} DPO pairs

Examples (on the Spark, inside a CUDA/PyTorch environment):
  python3 training/lora_dpo_spark.py --data bench/.build/flywheel --dry-run
  python3 training/lora_dpo_spark.py --data bench/.build/flywheel \
      --model Qwen/Qwen3.5-4B --mode sft --output runs/sft-lora --epochs 1
  python3 training/lora_dpo_spark.py --data bench/.build/flywheel \
      --model Qwen/Qwen3.5-4B --mode dpo --output runs/dpo-lora \
      --adapter runs/sft-lora --epochs 1
"""

import argparse
import json
import os
import sys


def read_jsonl(path):
    rows = []
    if not os.path.exists(path):
        return rows
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                rows.append(json.loads(line))
            except ValueError:
                continue
    return rows


def load_dataset_dir(data_dir, mode):
    sft_train = read_jsonl(os.path.join(data_dir, "train.jsonl"))
    sft_eval = read_jsonl(os.path.join(data_dir, "eval.jsonl"))
    prefs = read_jsonl(os.path.join(data_dir, "preferences.jsonl"))
    if mode == "sft":
        train = [r for r in sft_train if isinstance(r.get("messages"), list) and len(r["messages"]) >= 2]
        evals = [r for r in sft_eval if isinstance(r.get("messages"), list) and len(r["messages"]) >= 2]
    else:
        train = [r for r in prefs if r.get("prompt") and r.get("chosen") and r.get("rejected")]
        # Held-out DPO: use SFT eval goals if a matching preference exists, else none.
        evals = []
    return train, evals, sft_train, sft_eval, prefs


def validate(rows, mode):
    for i, row in enumerate(rows):
        if mode == "sft":
            msgs = row.get("messages") or []
            if not any(m.get("role") == "assistant" for m in msgs):
                raise ValueError(f"SFT row {i} has no assistant message")
        else:
            if not all(isinstance(row.get(k), str) and row[k].strip() for k in ("prompt", "chosen", "rejected")):
                raise ValueError(f"DPO row {i} lacks prompt/chosen/rejected text")


def dry_run(args, train, evals, all_counts):
    out = {
        "mode": args.mode,
        "model": args.model,
        "adapter": args.adapter,
        "data_dir": args.data,
        "output": args.output,
        "train_examples": len(train),
        "eval_examples": len(evals),
        "counts": all_counts,
        "planned": {
            "lora_r": args.lora_r,
            "lora_alpha": args.lora_alpha,
            "lora_dropout": args.lora_dropout,
            "epochs": args.epochs,
            "lr": args.lr,
            "batch_size": args.batch_size,
        },
        "note": "dry run only; no model loaded, no GPU used",
    }
    print(json.dumps(out, indent=2))


def build_sft_dataset(rows):
    from datasets import Dataset

    def to_text(row):
        msgs = row["messages"]
        parts = []
        for m in msgs:
            role = m.get("role", "user")
            content = str(m.get("content", ""))
            parts.append(f"<|im_start|>{role}\n{content}<|im_end|>")
        return {"text": "\n".join(parts)}

    return Dataset.from_list([to_text(r) for r in rows])


def run_sft(args, train, evals):
    import torch
    from datasets import Dataset
    from peft import LoraConfig
    from transformers import AutoModelForCausalLM, AutoTokenizer, Trainer, TrainingArguments

    tok = AutoTokenizer.from_pretrained(args.model, trust_remote_code=True)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token

    def tokenize(batch):
        return tok(batch["text"], truncation=True, max_length=args.max_len, padding=False)

    train_ds = build_sft_dataset(train).map(tokenize, batched=True, remove_columns=["text"])
    eval_ds = build_sft_dataset(evals).map(tokenize, batched=True, remove_columns=["text"]) if evals else None

    model = AutoModelForCausalLM.from_pretrained(
        args.model,
        torch_dtype=torch.bfloat16,
        device_map="auto",
        trust_remote_code=True,
    )
    config = LoraConfig(
        r=args.lora_r,
        lora_alpha=args.lora_alpha,
        lora_dropout=args.lora_dropout,
        task_type="CAUSAL_LM",
        target_modules=args.target_modules.split(",") if args.target_modules else None,
    )
    from peft import get_peft_model

    model = get_peft_model(model, config)
    training_args = TrainingArguments(
        output_dir=args.output,
        num_train_epochs=args.epochs,
        per_device_train_batch_size=args.batch_size,
        learning_rate=args.lr,
        logging_steps=5,
        save_strategy="epoch",
        eval_strategy="epoch" if eval_ds else "no",
        bf16=True,
        report_to=[],
        gradient_checkpointing=True,
    )
    trainer = Trainer(model=model, args=training_args, train_dataset=train_ds, eval_dataset=eval_ds)
    trainer.train()
    trainer.save_model(args.output)
    tok.save_pretrained(args.output)


def run_dpo(args, train, evals):
    import torch
    from datasets import Dataset
    from peft import LoraConfig, PeftModel
    from transformers import AutoModelForCausalLM, AutoTokenizer
    from trl import DPOConfig, DPOTrainer

    tok = AutoTokenizer.from_pretrained(args.model, trust_remote_code=True)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    model = AutoModelForCausalLM.from_pretrained(
        args.model,
        torch_dtype=torch.bfloat16,
        device_map="auto",
        trust_remote_code=True,
    )
    if args.adapter:
        model = PeftModel.from_pretrained(model, args.adapter, is_trainable=True)
    else:
        config = LoraConfig(
            r=args.lora_r,
            lora_alpha=args.lora_alpha,
            lora_dropout=args.lora_dropout,
            task_type="CAUSAL_LM",
            target_modules=args.target_modules.split(",") if args.target_modules else None,
        )
        from peft import get_peft_model

        model = get_peft_model(model, config)
    ds = Dataset.from_list(
        [{"prompt": r["prompt"], "chosen": r["chosen"], "rejected": r["rejected"]} for r in train]
    )
    cfg = DPOConfig(
        output_dir=args.output,
        num_train_epochs=args.epochs,
        per_device_train_batch_size=args.batch_size,
        learning_rate=args.lr,
        bf16=True,
        report_to=[],
        beta=args.beta,
        max_length=args.max_len,
    )
    trainer = DPOTrainer(model=model, args=cfg, train_dataset=ds, processing_class=tok)
    trainer.train()
    trainer.save_model(args.output)
    tok.save_pretrained(args.output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", default="bench/.build/flywheel")
    parser.add_argument("--model", default="Qwen/Qwen3.5-4B")
    parser.add_argument("--mode", choices=["sft", "dpo"], default="sft")
    parser.add_argument("--adapter", default="", help="optional SFT LoRA adapter to continue from (DPO)")
    parser.add_argument("--output", default="runs/rustdive-lora")
    parser.add_argument("--epochs", type=float, default=1.0)
    parser.add_argument("--lr", type=float, default=2e-4)
    parser.add_argument("--batch-size", type=int, default=1)
    parser.add_argument("--max-len", type=int, default=4096)
    parser.add_argument("--lora-r", type=int, default=16)
    parser.add_argument("--lora-alpha", type=int, default=32)
    parser.add_argument("--lora-dropout", type=float, default=0.05)
    parser.add_argument("--target-modules", default="q_proj,k_proj,v_proj,o_proj")
    parser.add_argument("--beta", type=float, default=0.1, help="DPO beta")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    train, evals, sft_train, sft_eval, prefs = load_dataset_dir(args.data, args.mode)
    if not train:
        sys.exit(f"no {args.mode} examples in {args.data}")
    validate(train, args.mode)
    if evals:
        validate(evals, args.mode)
    counts = {
        "sft_train": len(sft_train),
        "sft_eval": len(sft_eval),
        "preferences": len(prefs),
    }
    if args.dry_run:
        dry_run(args, train, evals, counts)
        return
    # Refuse to train with an empty held-out set: the eval split protects
    # against adopting a model that only memorised the traces.
    if args.mode == "sft" and not evals:
        sys.exit("refusing to run SFT without a non-empty held-out eval split")
    if args.mode == "sft":
        run_sft(args, train, evals)
    else:
        run_dpo(args, train, evals)
    with open(os.path.join(args.output, "training-meta.json"), "w", encoding="utf-8") as f:
        json.dump(
            {
                "mode": args.mode,
                "model": args.model,
                "adapter": args.adapter or None,
                "data_dir": args.data,
                "train_examples": len(train),
                "eval_examples": len(evals),
                "counts": counts,
                "hyperparameters": {
                    "epochs": args.epochs,
                    "lr": args.lr,
                    "batch_size": args.batch_size,
                    "lora_r": args.lora_r,
                    "lora_alpha": args.lora_alpha,
                    "beta": args.beta,
                },
            },
            f,
            indent=2,
        )
    print(json.dumps({"ok": True, "output": args.output, "mode": args.mode}))


if __name__ == "__main__":
    main()
