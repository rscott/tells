#!/usr/bin/env python3
"""Fine-tune a small encoder to tell one Claude-written slide from one human slide.

    python scripts/ml/train_slides.py --corpus ~/Dev/tells-corpus --out ml/run4 --sec-split --consult-split

Data: one text file per slide under text/slides/<source>/. Sources ending in
_r1/_r2 are Claude; human-academic, human-zenodo and human-consult are human.
Splits are by deck (file name without the trailing slide number), 80/10/10,
so slides of one deck never straddle splits. held-out/slides/human-sec is
never trained on or used for thresholds: it is the out-of-domain test.
With --sec-split, SEC decks are split by deck hash 60/10/30 into train, val
and an out-of-domain test slice, so the model sees human business slides;
human-consult is then kept out of training as a second out-of-domain test.

Writes <out>/model (best checkpoint by val AUROC), <out>/scores.jsonl (test,
SEC and consult scores) and <out>/split.json. Corpus text and weights stay
local (ml/ is git-ignored).
"""
import argparse
import hashlib
import json
import random
import re
import time
from pathlib import Path

import torch
from sklearn.metrics import roc_auc_score
from torch.utils.data import DataLoader, Dataset
from transformers import AutoModelForSequenceClassification, AutoTokenizer

HUMAN = ("human-academic", "human-zenodo", "human-consult")


def deck_of(path: Path) -> str:
    return path.parent.name + "/" + re.sub(r"-\d+$", "", path.stem)


def bucket(deck: str) -> int:
    return int(hashlib.sha1(deck.encode()).hexdigest()[:8], 16) % 10


def split_of(deck: str) -> str:
    h = bucket(deck)
    return "test" if h == 0 else "val" if h == 1 else "train"


def load(corpus: Path, sec_split: bool = False, consult_split: bool = False):
    rows = []
    for d in sorted((corpus / "text/slides").iterdir()):
        if not d.is_dir():
            continue
        if d.name in HUMAN:
            label = 0
        elif re.search(r"_r\d+$", d.name):
            label = 1
        else:
            continue
        for f in d.glob("*.txt"):
            t = f.read_text(encoding="utf-8", errors="ignore").strip()
            if len(t.split()) < 3:
                continue
            deck = deck_of(f)
            sp = split_of(deck)
            if sec_split and d.name == "human-consult":
                # Half the consulting decks train, half stay out as an
                # out-of-domain false-alarm test (by deck hash).
                h = int(hashlib.sha1(deck.encode()).hexdigest()[:8], 16) % 2
                sp = "train" if (consult_split and h == 0) else "consult"
            rows.append({"text": t, "label": label, "source": d.name, "deck": deck, "split": sp, "id": f.stem})
    sec = []
    sd = corpus / "held-out/slides/human-sec"
    if sd.exists():
        for f in sd.glob("*.txt"):
            t = f.read_text(encoding="utf-8", errors="ignore").strip()
            if len(t.split()) < 3:
                continue
            deck = deck_of(f)
            sp = "sec"
            if sec_split:
                h = bucket(deck)
                sp = "train" if h < 6 else "val" if h == 6 else "sec"
            rec = {"text": t, "label": 0, "source": "human-sec", "deck": deck, "split": sp, "id": f.stem}
            (sec if sp == "sec" else rows).append(rec)
    return rows, sec


class DS(Dataset):
    def __init__(self, rows):
        self.rows = rows

    def __len__(self):
        return len(self.rows)

    def __getitem__(self, i):
        return self.rows[i]


def collate(tok, max_len):
    def f(batch):
        enc = tok([b["text"] for b in batch], truncation=True, max_length=max_len, padding=True, return_tensors="pt")
        enc["labels"] = torch.tensor([b["label"] for b in batch])
        return enc

    return f


@torch.no_grad()
def predict(model, rows, tok, max_len, device, bs=64):
    model.eval()
    out = []
    dl = DataLoader(DS(rows), batch_size=bs, collate_fn=collate(tok, max_len))
    for b in dl:
        b = {k: v.to(device) for k, v in b.items() if k != "labels"}
        logits = model(**b).logits
        out.extend(torch.softmax(logits, -1)[:, 1].float().cpu().tolist())
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", type=Path, default=Path("~/Dev/tells-corpus").expanduser())
    ap.add_argument("--out", type=Path, default=Path("ml/run1"))
    ap.add_argument("--model", default="sentence-transformers/all-MiniLM-L6-v2")
    ap.add_argument("--epochs", type=int, default=3)
    ap.add_argument("--max-len", type=int, default=256)
    ap.add_argument("--bs", type=int, default=32)
    ap.add_argument("--lr", type=float, default=5e-5)
    ap.add_argument("--consult-split", action="store_true",
                    help="with --sec-split: train on half the consulting decks (by deck hash), test on the other half")
    ap.add_argument("--sec-split", action="store_true",
                    help="train on 60%% of SEC decks (10%% val, 30%% out-of-domain test); consult stays out")
    a = ap.parse_args()
    random.seed(0)
    torch.manual_seed(0)
    a.out.mkdir(parents=True, exist_ok=True)
    rows, sec = load(a.corpus.expanduser(), a.sec_split, a.consult_split)
    tr = [r for r in rows if r["split"] == "train"]
    va = [r for r in rows if r["split"] == "val"]
    te = [r for r in rows if r["split"] == "test"]
    for name, part in (("train", tr), ("val", va), ("test", te), ("sec", sec)):
        print(f"{name}: {len(part)} slides, {sum(r['label'] for r in part)} Claude", flush=True)
    json.dump({"train": sorted({r["deck"] for r in tr}), "val": sorted({r["deck"] for r in va}),
               "test": sorted({r["deck"] for r in te})}, open(a.out / "split.json", "w", encoding="utf-8"))
    device = ("cuda" if torch.cuda.is_available()
              else "mps" if torch.backends.mps.is_available() else "cpu")
    tok = AutoTokenizer.from_pretrained(a.model)
    model = AutoModelForSequenceClassification.from_pretrained(a.model, num_labels=2).to(device)
    # Class balance: oversample Claude slides to match humans in each epoch.
    pos = [r for r in tr if r["label"] == 1]
    neg = [r for r in tr if r["label"] == 0]
    opt = torch.optim.AdamW(model.parameters(), lr=a.lr, weight_decay=0.01)
    steps = a.epochs * (2 * len(neg)) // a.bs
    sched = torch.optim.lr_scheduler.OneCycleLR(opt, max_lr=a.lr, total_steps=max(steps, 1), pct_start=0.1)
    best, t0 = -1.0, time.time()
    for ep in range(a.epochs):
        model.train()
        data = neg + random.choices(pos, k=len(neg))
        random.shuffle(data)
        dl = DataLoader(DS(data), batch_size=a.bs, collate_fn=collate(tok, a.max_len))
        for i, b in enumerate(dl):
            b = {k: v.to(device) for k, v in b.items()}
            loss = model(**b).loss
            loss.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            opt.step()
            opt.zero_grad()
            if sched.last_epoch < sched.total_steps - 1:
                sched.step()
            if i % 200 == 0:
                print(f"epoch {ep} step {i}/{len(dl)} loss {loss.item():.3f} {time.time()-t0:.0f}s", flush=True)
        pv = predict(model, va, tok, a.max_len, device)
        auc = roc_auc_score([r["label"] for r in va], pv)
        print(f"epoch {ep} val AUROC {auc:.4f} {time.time()-t0:.0f}s", flush=True)
        if auc > best:
            best = auc
            model.save_pretrained(a.out / "model")
            tok.save_pretrained(a.out / "model")
        else:
            print("val AUROC fell; stopping", flush=True)
            break
    model = AutoModelForSequenceClassification.from_pretrained(a.out / "model").to(device)
    co = [r for r in rows if r["split"] == "consult"]
    pc = predict(model, co, tok, a.max_len, device)
    pt = predict(model, te, tok, a.max_len, device)
    ps = predict(model, sec, tok, a.max_len, device)
    with open(a.out / "scores.jsonl", "w", encoding="utf-8") as f:
        for r, p in list(zip(te, pt)) + list(zip(sec, ps)) + list(zip(co, pc)):
            f.write(json.dumps({"id": r["id"], "source": r["source"], "label": r["label"], "split": r["split"], "p": p}) + "\n")
    print(f"done: best val AUROC {best:.4f}, {time.time()-t0:.0f}s", flush=True)


if __name__ == "__main__":
    main()
