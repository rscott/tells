#!/usr/bin/env python3
"""One shared encoder with a head per kind: slides and chat messages.

    python scripts/ml/train_multi.py --corpus ~/Dev/tells-corpus --out ml/multi1 \
        --holdout racket --own-test 2021-11,2022-05

Slides load as train_slides.py --sec-split --consult-split; messages as
train_messages.py --paragraphs (one community held out, the user's own
held-out months as "owntest"). Each step takes half a batch of slides and
half of messages, each class-balanced, and sums the two heads' losses.
Early stop on the mean of the two val AUROCs.

Writes <out>/model (torch checkpoint), <out>/scores.jsonl (with a "head"
field) and, with --export DIR, an app model folder: model.safetensors
("bert.*" encoder and pooler, head_slide.* and head_message.*), config.json,
tokenizer.json and tells.json {"kind": "multi", "heads": {...}}.
Corpus text and weights stay local.
"""
import argparse
import json
import random
import sys
import time
from pathlib import Path

import numpy as np
import torch
from sklearn.metrics import roc_auc_score
from transformers import AutoModel, AutoTokenizer

sys.path.insert(0, str(Path(__file__).parent))
import train_messages  # noqa: E402
import train_slides  # noqa: E402

HEADS = ("slide", "message")
QS = (0.5, 0.8, 0.9, 0.95, 0.97, 0.98, 0.99, 0.995, 0.998, 0.999)


class Multi(torch.nn.Module):
    def __init__(self, base):
        super().__init__()
        self.bert = AutoModel.from_pretrained(base)  # BertModel with its pooler
        h = self.bert.config.hidden_size
        self.drop = torch.nn.Dropout(self.bert.config.hidden_dropout_prob)
        self.heads = torch.nn.ModuleDict({k: torch.nn.Linear(h, 2) for k in HEADS})

    def forward(self, head, **enc):
        pooled = self.bert(**enc).pooler_output
        return self.heads[head](self.drop(pooled))


def encode(tok, rows, max_len, device):
    enc = tok([r["text"] for r in rows], truncation=True, max_length=max_len, padding=True, return_tensors="pt")
    return {k: v.to(device) for k, v in enc.items()}


@torch.no_grad()
def predict(model, head, rows, tok, max_len, device, bs=64):
    model.eval()
    out = []
    for i in range(0, len(rows), bs):
        logits = model(head, **encode(tok, rows[i:i + bs], max_len, device))
        out.extend(torch.softmax(logits, -1)[:, 1].float().cpu().tolist())
    return out


def balanced(tr):
    pos = [r for r in tr if r["label"] == 1]
    neg = [r for r in tr if r["label"] == 0]
    data = neg + random.choices(pos, k=len(neg))
    random.shuffle(data)
    return data


def head_meta(scores, label):
    hum = np.array([s["p"] for s in scores if s["split"] == "test" and s["label"] == 0])
    q = lambda x: float(np.quantile(hum, x))  # noqa: E731
    return {"threshold_low": q(0.995), "threshold_normal": q(0.99), "threshold_high": q(0.95),
            "human_percentiles": [[q(x), x] for x in QS], "label": label}


def export(model, tok, scores, dest: Path, label):
    from safetensors.torch import save_file
    dest.mkdir(parents=True, exist_ok=False)  # never overwrite a version
    sd = {"bert." + k: v.detach().cpu().contiguous() for k, v in model.bert.state_dict().items()}
    for k in HEADS:
        sd[f"head_{k}.weight"] = model.heads[k].weight.detach().cpu().contiguous()
        sd[f"head_{k}.bias"] = model.heads[k].bias.detach().cpu().contiguous()
    sd = {k: v for k, v in sd.items() if "position_ids" not in k}
    save_file(sd, str(dest / "model.safetensors"))
    model.bert.config.to_json_file(str(dest / "config.json"))
    tok.backend_tokenizer.save(str(dest / "tokenizer.json"))
    heads = {k: head_meta([s for s in scores if s["head"] == k], f"{label} · {k}") for k in HEADS}
    json.dump({"kind": "multi", "label": label, "heads": heads}, open(dest / "tells.json", "w", encoding="utf-8"), indent=1)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", type=Path, default=Path("~/Dev/tells-corpus").expanduser())
    ap.add_argument("--out", type=Path, default=Path("ml/multi1"))
    ap.add_argument("--model", default="sentence-transformers/all-MiniLM-L6-v2")
    ap.add_argument("--epochs", type=int, default=3)
    ap.add_argument("--max-len", type=int, default=256)
    ap.add_argument("--bs", type=int, default=32, help="per step: half slides, half messages")
    ap.add_argument("--lr", type=float, default=5e-5)
    ap.add_argument("--holdout", default="racket")
    ap.add_argument("--human-max", type=int, default=8000)
    ap.add_argument("--own-test", default="")
    ap.add_argument("--max-words", type=int, default=120)
    ap.add_argument("--export", type=Path, help="write an app model folder here (must not exist)")
    ap.add_argument("--label", default="multi1, slides + messages")
    a = ap.parse_args()
    random.seed(0)
    torch.manual_seed(0)
    a.out.mkdir(parents=True, exist_ok=True)
    corpus = a.corpus.expanduser()
    s_rows, s_sec = train_slides.load(corpus, True, True)
    m_rows, m_held = train_messages.load(corpus, a.holdout, a.human_max, True, a.max_words,
                                         [w for w in a.own_test.split(",") if w])
    data = {"slide": s_rows, "message": m_rows}
    extra = {"slide": s_sec + [r for r in s_rows if r["split"] == "consult"], "message": m_held}
    tr = {k: [r for r in v if r["split"] == "train"] for k, v in data.items()}
    va = {k: [r for r in v if r["split"] == "val"] for k, v in data.items()}
    te = {k: [r for r in v if r["split"] == "test"] for k, v in data.items()}
    for k in HEADS:
        for name, part in (("train", tr[k]), ("val", va[k]), ("test", te[k]), ("held", extra[k])):
            print(f"{k} {name}: {len(part)}, {sum(r['label'] for r in part)} Claude", flush=True)
    device = ("cuda" if torch.cuda.is_available()
              else "mps" if torch.backends.mps.is_available() else "cpu")
    tok = AutoTokenizer.from_pretrained(a.model)
    model = Multi(a.model).to(device)
    half = a.bs // 2
    per_epoch = max(2 * sum(1 for r in tr[k] if r["label"] == 0) for k in HEADS) // half
    opt = torch.optim.AdamW(model.parameters(), lr=a.lr, weight_decay=0.01)
    sched = torch.optim.lr_scheduler.OneCycleLR(opt, max_lr=a.lr, total_steps=max(a.epochs * per_epoch, 1), pct_start=0.1)
    lossf = torch.nn.CrossEntropyLoss()
    best, t0 = -1.0, time.time()
    for ep in range(a.epochs):
        model.train()
        pools = {k: balanced(tr[k]) for k in HEADS}
        for i in range(per_epoch):
            loss = 0.0
            for k in HEADS:
                p = pools[k]
                j = (i * half) % max(len(p) - half, 1)
                b = p[j:j + half]
                y = torch.tensor([r["label"] for r in b], device=device)
                loss = loss + lossf(model(k, **encode(tok, b, a.max_len, device)), y)
            loss.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            opt.step()
            opt.zero_grad()
            if sched.last_epoch < sched.total_steps - 1:
                sched.step()
            if i % 200 == 0:
                print(f"epoch {ep} step {i}/{per_epoch} loss {loss.item():.3f} {time.time()-t0:.0f}s", flush=True)
        aucs = {k: roc_auc_score([r["label"] for r in va[k]], predict(model, k, va[k], tok, a.max_len, device)) for k in HEADS}
        mean = float(np.mean(list(aucs.values())))
        print(f"epoch {ep} val AUROC slide {aucs['slide']:.4f} message {aucs['message']:.4f} mean {mean:.4f} {time.time()-t0:.0f}s", flush=True)
        if mean > best:
            best = mean
            torch.save(model.state_dict(), a.out / "model.pt")
        else:
            print("mean val AUROC fell; stopping", flush=True)
            break
    model.load_state_dict(torch.load(a.out / "model.pt", map_location=device))
    scores = []
    for k in HEADS:
        rows = te[k] + extra[k]
        for r, p in zip(rows, predict(model, k, rows, tok, a.max_len, device)):
            scores.append({"head": k, "id": r["id"], "source": r["source"], "label": r["label"], "split": r["split"], "p": p})
    with open(a.out / "scores.jsonl", "w", encoding="utf-8") as f:
        for s in scores:
            f.write(json.dumps(s) + "\n")
    tok.save_pretrained(a.out / "tokenizer")
    if a.export:
        model.eval()
        export(model, tok, scores, a.export.expanduser(), a.label)
        print(f"exported {a.export}", flush=True)
    print(f"done: best mean val AUROC {best:.4f}, {time.time()-t0:.0f}s", flush=True)


if __name__ == "__main__":
    main()
