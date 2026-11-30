#!/usr/bin/env python3
"""Fine-tune a small encoder to tell one Claude-written chat message from one human one.

    python scripts/ml/train_messages.py --corpus ~/Dev/tells-corpus --out ml/msg1 --holdout racket

Data: one text file per message under text/slack/<source>/. Sources ending in
_r1/_r2 are Claude; human-slack-<community> are public developer Slack
communities (2017-2019). Splits are by conversation (channel and
conversation id from the file name), 80/10/10. One whole community
(--holdout) is never trained on: it is the out-of-domain false-alarm test.
Humans are subsampled to --human-max per epoch pool to keep training short.

Writes <out>/model, <out>/scores.jsonl (test and held-out community scores).
Corpus text and weights stay local.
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

# Folder of the user's own messages (text/slack/<OWN>/): grouped per message,
# and --own-test windows of it are held out. Set with --own-source.
OWN = "human-slack-own"

HUMAN = ("human-academic", "human-zenodo", "human-consult")


def group_of(path: Path) -> str:
    stem = path.stem
    if path.parent.name == OWN:
        return path.parent.name + "/" + "-".join(stem.split("-")[:-1])  # one message (window-hash)
    if path.parent.name.startswith("human-slack-"):
        stem = "-".join(stem.split("-")[:-1])  # channel-conversation, without the hash
    return path.parent.name + "/" + stem


def split_of(group: str) -> str:
    h = int(hashlib.sha1(group.encode()).hexdigest()[:8], 16) % 10
    return "test" if h == 0 else "val" if h == 1 else "train"


def load(corpus: Path, holdout: str, human_max: int, paragraphs: bool = False, max_words: int = 10**9, own_test=()):
    rows, held = [], []
    rng = random.Random(1)
    for d in sorted((corpus / "text/slack").iterdir()):
        if not d.is_dir():
            continue
        if d.name.startswith("human-slack-"):
            label = 0
        elif re.search(r"_r\d+$", d.name):
            label = 1
        else:
            continue
        files = sorted(d.glob("*.txt"))
        if label == 0 and d.name != f"human-slack-{holdout}":
            rng.shuffle(files)
            files = files[:human_max]
        for f in files:
            t = f.read_text(encoding="utf-8", errors="ignore").strip()
            g = group_of(f)
            # The app scores one paragraph at a time, so train on paragraphs
            # too: it also keeps message length (Claude writes far longer
            # messages) from becoming the signal.
            parts = [p.strip() for p in re.split(r"\n\s*\n", t)] if paragraphs else [t]
            for i, part in enumerate(parts):
                n = len(part.split())
                if n < 15 or n > max_words:
                    continue
                rec = {"text": part, "label": label, "source": d.name, "deck": g, "split": split_of(g),
                       "id": f"{f.stem}-p{i}" if paragraphs else f.stem}
                if d.name == f"human-slack-{holdout}":
                    rec["split"] = "sec"  # reported as the out-of-domain set
                    held.append(rec)
                elif d.name == OWN and any(f.stem.startswith(w + "-") for w in own_test):
                    rec["split"] = "owntest"  # the user's own held-out months: never trained on
                    held.append(rec)
                else:
                    rows.append(rec)
    return rows, held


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
    global OWN
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", type=Path, default=Path("~/Dev/tells-corpus").expanduser())
    ap.add_argument("--out", type=Path, default=Path("ml/msg1"))
    ap.add_argument("--model", default="sentence-transformers/all-MiniLM-L6-v2")
    ap.add_argument("--epochs", type=int, default=3)
    ap.add_argument("--max-len", type=int, default=256)
    ap.add_argument("--bs", type=int, default=32)
    ap.add_argument("--lr", type=float, default=5e-5)
    ap.add_argument("--holdout", default="racket", help="community kept out of training (out-of-domain test)")
    ap.add_argument("--human-max", type=int, default=8000, help="human messages sampled per community")
    ap.add_argument("--own-test", default="", help="comma-separated --own-source windows kept out as a test (e.g. 2021-11,2022-05)")
    ap.add_argument("--paragraphs", action="store_true", help="one unit per paragraph (as the app scores), not per message")
    ap.add_argument("--max-words", type=int, default=120, help="with --paragraphs: drop paragraphs longer than this")
    ap.add_argument("--own-source", default=OWN, help="folder under text/slack/ holding your own messages")
    a = ap.parse_args()
    OWN = a.own_source
    random.seed(0)
    torch.manual_seed(0)
    a.out.mkdir(parents=True, exist_ok=True)
    rows, sec = load(a.corpus.expanduser(), a.holdout, a.human_max, a.paragraphs, a.max_words if a.paragraphs else 10**9, [w for w in a.own_test.split(",") if w])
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
