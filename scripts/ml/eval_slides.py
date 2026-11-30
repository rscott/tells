#!/usr/bin/env python3
"""Score the trained slide model on test/SEC/consult, plus local files (scores only).

    python scripts/ml/eval_slides.py ml/run2 [slide.txt ...]
"""
import collections
import json
import sys
import time
from pathlib import Path

import numpy as np
from sklearn.metrics import roc_auc_score

run = Path(sys.argv[1])
extra = sys.argv[2:]
S = [json.loads(line) for line in open(run / "scores.jsonl", encoding="utf-8")]
te = [s for s in S if s["split"] == "test"]
sec = [s for s in S if s["split"] == "sec"]
hum = [s["p"] for s in te if s["label"] == 0]
t1 = float(np.quantile(hum, 0.99))
t5 = float(np.quantile(hum, 0.95))
print(f"thresholds from test humans: 1% FPR p>={t1:.4f}  5% FPR p>={t5:.4f}")
bysrc = collections.defaultdict(list)
for s in te:
    bysrc[s["source"]].append(s["p"])
for src, ps in sorted(bysrc.items()):
    ps = np.array(ps)
    if not src.startswith("human"):
        auc = roc_auc_score([0] * len(hum) + [1] * len(ps), hum + list(ps))
        print(f"{src:16} n={len(ps):5} caught@1%={100*(ps>=t1).mean():5.1f} @5%={100*(ps>=t5).mean():5.1f} AUROC={auc:.4f}")
    else:
        print(f"{src:16} n={len(ps):5} flagged@1%thr={100*(ps>=t1).mean():5.2f} @5%thr={100*(ps>=t5).mean():5.2f}")
for name, part in (("human-sec (OOD)", sec), ("consult (OOD)", [s for s in S if s["split"] == "consult"])):
    sp = np.array([s["p"] for s in part])
    if len(sp):
        print(f"{name:16} n={len(sp):5} flagged@1%thr={100*(sp>=t1).mean():5.2f} @5%thr={100*(sp>=t5).mean():5.2f}")
if extra:
    import torch
    from transformers import AutoModelForSequenceClassification, AutoTokenizer

    tok = AutoTokenizer.from_pretrained(run / "model")
    m = AutoModelForSequenceClassification.from_pretrained(run / "model").eval()
    for f in extra:
        t = Path(f).read_text(encoding="utf-8", errors="ignore")
        st = time.time()
        with torch.no_grad():
            enc = tok(t, truncation=True, max_length=256, return_tensors="pt")
            p = torch.softmax(m(**enc).logits, -1)[0, 1].item()
        print(f"{Path(f).name}: p={p:.4f} {'FLAG@1%' if p >= t1 else ''} cpu {1000*(time.time()-st):.0f} ms")
