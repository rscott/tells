#!/usr/bin/env python3
"""Learn how many points each rule (and the paragraph style score) is worth,
from a corpus made by scripts/corpus/build.py.

    python3 scripts/eval/combine.py rules/candidates/claude-r1.toml > /tmp/full.toml
    python3 scripts/eval/fit_rules.py ~/Dev/tells-corpus/text --rules /tmp/full.toml --skip human-sec [--out weights.tsv]

A unit (one file) is described by log(1 + hits) for each rule, plus its best
paragraph style score. A logistic regression with weights held at zero or
above (a rule can only add suspicion) and one baseline per kind separates
Claude from human units, with each kind's two classes weighted equally. One
unit in five, chosen by a hash of its pair key so a mirror reply and the
text it mirrors land on the same side, is held out; the report compares the
hand-set score (eval.py: phrase points + 1.5 x style) with the fitted one
on those units only.

With --emit FILE it also writes the --rules file plus a [block] section
holding the fitted weights, with thresholds set so that at most 0.5% (low),
1% (normal) or 5% (high) of the units of each human source get a
whole-message flag. Sources named in --no-target (default: memo/human, the
formal student essays) and sources with fewer than
--min-units units (default 100) are reported but don't set thresholds.

Standard library only.
"""
import argparse, collections, importlib, math, re, sys, zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
ev = importlib.import_module("eval")


def pair_key(f):
    stem = re.sub(r"-\d\d$", "", f.stem)  # slides: one file per slide
    parts = stem.split("-", 2)
    return parts[2] if len(parts) == 3 and parts[1] in ("mirror", "scenario") else stem


TARGETS = (("low", 0.005), ("normal", 0.01), ("high", 0.05))


def block_section(feats, w, reach, th, section="block"):
    weights = ", ".join(f'"{g}" = {w[i]:.3f}' for i, g in enumerate(feats) if g != "style" and w[i] > 0.0005)
    sw = w[feats.index("style")]
    lines = ["", f"# {dict(deck='Whole-deck', slide='One-slide').get(section, 'Whole-message')} score, fitted by scripts/eval/fit_rules.py.",
             f"[{section}]"] + ([f"reach = {reach}"] if section == "block" else []) + [f"style_weight = {sw:.3f}"]
    lines += [f"threshold_{lv} = {t}" for lv, t in th]
    lines += [f"weights = {{ {weights} }}", ""]
    return "\n".join(lines)


def strip_block(src, section="block"):
    # Drop an existing [block] (or [deck]) table, up to the next table header.
    return re.sub(rf"(?ms)^\[{section}\]\n.*?(?=^\[|\Z)", "", src)


def emit(a, files, feats, w):
    sec = a.section
    base = strip_block(Path(a.rules).read_text() if a.rules else "", sec)
    probe = a.emit.with_suffix(".probe.toml")
    probe.write_text(base + block_section(feats, w, a.reach, [(lv, "inf") for lv, _ in TARGETS], sec))
    best = collections.defaultdict(float)
    for r in ev.run_hits(a.slop, str(probe), files):
        best[r["file"]] = max(best[r["file"]], float(r[f"{sec}_score"]))
    probe.unlink()
    skip = set(filter(None, a.no_target.split(",")))
    by = collections.defaultdict(list)
    for f in files:
        if f.parent.name.startswith("human"):
            by[f"{f.parent.parent.name}/{f.parent.name}"].append(best.get(str(f), 0.0))
    th = []
    for lv, rate in TARGETS:
        t = 0.0
        for src, xs in by.items():
            if src in skip or len(xs) < a.min_units:
                continue
            xs = sorted(xs, reverse=True)
            k = int(len(xs) * rate)  # at most k units may reach the threshold
            t = max(t, (xs[k] if k < len(xs) else xs[-1]) + 0.001)
        th.append((lv, round(t, 3)))
    a.emit.write_text(base + block_section(feats, w, a.reach, th, sec))
    out = ["", "## Emitted thresholds", "", f"Written to {a.emit}: " + ", ".join(f"{lv} {t}" for lv, t in th), "",
           "| Human source | Units | Flagged at low | normal | high |", "| --- | --- | --- | --- | --- |"]
    for src, xs in sorted(by.items()):
        cells = [ev.pct(sum(x >= t for x in xs) / len(xs)) for _, t in th]
        note = " (not a target)" if src in skip else " (too few to set a threshold)" if len(xs) < a.min_units else ""
        out.append(f"| {src}{note} | {len(xs)} | " + " | ".join(cells) + " |")
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("text", type=Path)
    ap.add_argument("--rules")
    ap.add_argument("--slop", default=str(Path(__file__).resolve().parents[2] / "target/release/slop"))
    ap.add_argument("--skip", default="")
    ap.add_argument("--kinds", default="")
    ap.add_argument("--l2", type=float, default=1e-3)
    ap.add_argument("--iters", type=int, default=600)
    ap.add_argument("--out", type=Path)
    ap.add_argument("--emit", type=Path, help="write the rules file with a fitted [block] section here")
    ap.add_argument("--no-target", default="memo/human", help="kind/source pairs that don't set thresholds")
    ap.add_argument("--min-units", type=int, default=100,
                    help="human sources with fewer units are reported but don't set thresholds: "
                         "a 1%% target means nothing for 7 decks, and the top one would set every level")
    ap.add_argument("--reach", type=int, default=5)
    ap.add_argument("--section", choices=["block", "deck", "slide"], default="block",
                    help="deck: emit a [deck] section, thresholds set on the whole-file deck score; "
                         "slide: the same for [slide], on single-slide units")
    a = ap.parse_args()

    files = sorted(a.text.glob("*/*/*.txt"))
    drop = set(filter(None, a.skip.split(",")))
    kinds = set(filter(None, a.kinds.split(",")))
    files = [f for f in files if f.parent.name not in drop and (not kinds or f.parent.parent.name in kinds)]
    rows = ev.run_hits(a.slop, a.rules, files)

    units = collections.defaultdict(lambda: {"rules": collections.Counter(), "style": 0.0, "points": 0, "words": 0})
    for r in rows:
        u = units[r["file"]]
        if r["rules"] != "-":
            u["rules"].update(r["rules"].split(","))
        if a.section in ("deck", "slide") and r.get("shapes", "-") not in ("-", None):
            u["rules"].update(r["shapes"].split(","))
        u["points"] += int(r["phrase_points"])
        u["words"] += int(r["words"])
        if r["judged"] == "1":
            u["style"] = max(u["style"], float(r["score"]))

    feats = sorted({g for u in units.values() for g in u["rules"]}) + ["style"]
    idx = {g: i for i, g in enumerate(feats)}
    kind_names = sorted({f.parent.parent.name for f in files})
    kix = {k: i for i, k in enumerate(kind_names)}
    data = []  # (sparse x, kind, y, weight, test?, hand score, kind, source)
    for f in files:
        u = units.get(str(f))
        if u is None:
            continue
        if a.section == "slide" and u["words"] < 15:
            continue  # the app never flags a slide this short (SLIDE_MIN_WORDS)
        x = [(idx[g], math.log1p(n)) for g, n in u["rules"].items()]
        if u["style"]:
            x.append((idx["style"], u["style"]))
        y = 0 if f.parent.name.startswith("human") else 1
        test = zlib.crc32(pair_key(f).encode()) % 5 == 0
        data.append([x, kix[f.parent.parent.name], y, 1.0, test, u["points"] + 1.5 * u["style"], f.parent.parent.name, f.parent.name])
    # Equal weight per (kind, class) in training.
    cnt = collections.Counter((d[1], d[2]) for d in data if not d[4])
    for d in data:
        d[3] = 1.0 / max(cnt[(d[1], d[2])], 1)
    train = [d for d in data if not d[4]]
    wsum = sum(d[3] for d in train)

    # Adam with projection onto w >= 0 (biases are free).
    nf, nk = len(feats), len(kind_names)
    w, b = [0.0] * nf, [0.0] * nk
    mw, vw, mb, vb = [0.0] * nf, [0.0] * nf, [0.0] * nk, [0.0] * nk
    lr, b1, b2, eps = 0.05, 0.9, 0.999, 1e-8
    for t in range(1, a.iters + 1):
        gw, gb, loss = [0.0] * nf, [0.0] * nk, 0.0
        for x, k, y, wt, *_ in train:
            z = b[k] + sum(w[i] * v for i, v in x)
            p = 1 / (1 + math.exp(-max(min(z, 30), -30)))
            loss -= wt * (math.log(p + 1e-12) if y else math.log(1 - p + 1e-12))
            g = wt * (p - y)
            gb[k] += g
            for i, v in x:
                gw[i] += g * v
        for i in range(nf):
            g = gw[i] / wsum + a.l2 * w[i]
            mw[i] = b1 * mw[i] + (1 - b1) * g
            vw[i] = b2 * vw[i] + (1 - b2) * g * g
            w[i] = max(0.0, w[i] - lr * (mw[i] / (1 - b1 ** t)) / (math.sqrt(vw[i] / (1 - b2 ** t)) + eps))
        for k in range(nk):
            g = gb[k] / wsum
            mb[k] = b1 * mb[k] + (1 - b1) * g
            vb[k] = b2 * vb[k] + (1 - b2) * g * g
            b[k] -= lr * (mb[k] / (1 - b1 ** t)) / (math.sqrt(vb[k] / (1 - b2 ** t)) + eps)
        if t % 100 == 0:
            print(f"# iter {t} loss {loss / wsum:.4f}", file=sys.stderr)

    score = lambda d: sum(w[i] * v for i, v in d[0])
    out = ["# Learned rule weights", "", f"Rules: {a.rules or 'bundled'}. Units: {len(data)} ({sum(d[4] for d in data)} held out).", "",
           "## Held-out ranking: hand-set score vs fitted", "",
           "| Kind | Human source | Hand: caught at 1% | at 5% | AUROC | Fitted: caught at 1% | at 5% | AUROC |",
           "| --- | --- | --- | --- | --- | --- | --- | --- |"]
    test = [d for d in data if d[4]]
    for k in kind_names:
        pos = [d for d in test if d[6] == k and d[2]]
        for hs in sorted({d[7] for d in test if d[6] == k and not d[2]}):
            neg = [d for d in test if d[6] == k and d[7] == hs]
            cells = []
            for fn in (lambda d: d[5], score):
                n, p = [fn(d) for d in neg], [fn(d) for d in pos]
                cells += [ev.pct(ev.tpr_at(n, p, 0.01)[0]), ev.pct(ev.tpr_at(n, p, 0.05)[0]), f"{ev.auc(n, p):.3f}"]
            out.append(f"| {k} | {hs} | " + " | ".join(cells) + " |")
    out += ["", "## Weights (per log(1 + hits); style per point of style score)", "", "| Feature | Weight |", "| --- | --- |"]
    for i in sorted(range(nf), key=lambda i: -w[i]):
        out.append(f"| {feats[i]} | {w[i]:.3f} |")
    out += ["", "Kind baselines: " + ", ".join(f"{k} {b[i]:.2f}" for k, i in kix.items())]
    if a.emit:
        out += emit(a, files, feats, w)
    text = "\n".join(out) + "\n"
    if a.out:
        a.out.write_text(text)
    print(text)


if __name__ == "__main__":
    main()
