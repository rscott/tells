#!/usr/bin/env python3
"""Fit the [style] weights and thresholds.

    scripts/calibrate/fetch.sh corpus
    (cd corpus && find . -name '*.txt' | sort | xargs slop stats --rules unit.toml) > stats.tsv
    python3 scripts/calibrate/fit.py stats.tsv

`unit.toml` is rules/default.toml with every style weight set to 1.0,
phrase_weight = 1.0, phrase_cap = 6.0 and neighbor_weight = 0, so each
`sig_*` column is that signal's strength from 0 to 1 (phrases: 0 to 6).

The file column must look like ./<genre>/<source>/...; source `human` is
the negative class. Weights are a logistic regression constrained to be
non-negative (a signal can only add suspicion), with one baseline per genre
so a weight reflects how well the signal separates human from machine text
of the same kind. Thresholds are set on held-out documents so that the
hardest human genre (formal student essays) has at most 5% (low), 10%
(normal) or 20% (high) of its paragraphs flagged; the other human genres
then sit near zero.

An optional second file of the same format is scored with the fitted
weights and reported per directory: text that was not fitted on (for
example Wikipedia paragraphs, which should stay near 1% at normal).
OFF=a,b in the environment forces those signals' weights to zero.

Needs numpy and scipy.
"""
import csv, sys, zlib
import numpy as np
from scipy.optimize import minimize

FIXED = {"em_dashes": 0.8}  # barely present in 2023 samples; set by hand
# Off: these mark formal writing more than machine writing. Connectors are
# as common in human essays; long words and abstract nouns score real
# encyclopedia prose above plain-worded generated text.
OFF = {"connectors", "long_words", "abstract_nouns"}

import os
OFF |= set(filter(None, os.environ.get("OFF", "").split(",")))
rows = list(csv.DictReader(open(sys.argv[1]), delimiter="\t"))
parts = [r["file"].strip("./").split("/") for r in rows]
genre = np.array([p[0] for p in parts])
y = np.array([p[1] != "human" for p in parts], dtype=float)
# Split by document so paragraphs of one text never straddle the split.
test = np.array([zlib.crc32("/".join(p[-2:]).encode()) % 10 < 3 for p in parts])
genres = sorted(set(genre))

names = [c[4:] for c in rows[0] if c.startswith("sig_")]
X = np.array([[float(r["sig_" + n]) for n in names] for r in rows])
X[:, names.index("phrases")] /= 6.0
free = [i for i, n in enumerate(names) if n not in FIXED and n not in OFF]
base = sum(FIXED[n] * X[:, names.index(n)] for n in FIXED)

G = np.stack([genre == g for g in genres], 1).astype(float)
sw = np.zeros(len(y))
for g in genres:
    for label in (0, 1):
        m = (genre == g) & (y == label)
        sw[m] = 1.0 / m.sum()

def loss(theta, m):
    k = len(free)
    z = X[m][:, free] @ theta[:k] + base[m] + G[m] @ theta[k:]
    return np.sum(sw[m] * (np.logaddexp(0, z) - y[m] * z)) / sw[m].sum() + 1e-3 * np.sum(theta[:k] ** 2)

k = len(free)
res = minimize(loss, np.zeros(k + len(genres)), args=(~test,), method="L-BFGS-B",
               bounds=[(0, None)] * k + [(None, None)] * len(genres))
w = np.zeros(len(names))
w[free] = res.x[:k]
for n, v in FIXED.items():
    w[names.index(n)] = v
w = np.round(w, 1)
score = X @ w

human = test & (y == 0)
thr = {}
for name, fpr in (("low", 0.05), ("normal", 0.10), ("high", 0.20)):
    thr[name] = round(max(float(np.quantile(score[human & (genre == g)], 1 - fpr)) for g in genres) + 0.05, 1)

print("[style]")
for name in ("low", "normal", "high"):
    print(f"threshold_{name} = {thr[name]}")
pw = w[names.index("phrases")]
print(f"phrase_weight = {pw / 6:.2f}\nphrase_cap = {pw}\n\n[style.weights]")
for n, v in zip(names, w):
    if n != "phrases":
        print(f"{n} = {v}")

print("\nheld-out paragraphs flagged (human / machine):", file=sys.stderr)
for name in ("low", "normal", "high"):
    cells = [f"{g} {100 * np.mean(score[human & (genre == g)] >= thr[name]):.1f}% / "
             f"{100 * np.mean(score[test & (y == 1) & (genre == g)] >= thr[name]):.1f}%" for g in genres]
    print(f"  {name:6s} >= {thr[name]}: " + "   ".join(cells), file=sys.stderr)

if len(sys.argv) > 2:
    extra = list(csv.DictReader(open(sys.argv[2]), delimiter="\t"))
    EX = np.array([[float(r["sig_" + n]) for n in names] for r in extra])
    EX[:, names.index("phrases")] /= 6.0
    es = EX @ w
    group = np.array([os.path.dirname(r["file"]) or r["file"] for r in extra])
    print("\nother text flagged (low / normal / high):", file=sys.stderr)
    for g in sorted(set(group)):
        v = es[group == g]
        print(f"  {g:28s} n={len(v):5d}  " + " / ".join(f"{100 * np.mean(v >= thr[k]):.1f}%" for k in ("low", "normal", "high")), file=sys.stderr)
