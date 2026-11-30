#!/usr/bin/env python3
"""Score Tells against a corpus made by scripts/corpus/build.py.

    cargo build --release -p slop-cli
    python3 scripts/eval/eval.py ~/Dev/tells-corpus/text [--slop target/release/slop] [--rules FILE] [--out report.md]

A unit is one file: a Slack message, an email, a memo, a chat answer, or one
slide. For each kind (slack, email, slides, memo, chat) and each sensitivity
it reports the share of human units and of Claude units that show any mark
(an underline or a style bar). It also ranks units by a continuous score
(phrase points plus the best paragraph's style score) and reports how many
Claude units are caught when only 1% (or 5%) of human units are flagged,
and the area under the ROC curve. Last, per rule: how often it fires on
human and on Claude text, so noisy rules stand out.

Standard library only.
"""
import argparse, collections, os, subprocess, sys
from pathlib import Path

LEVELS = ("low", "normal", "high")


def run_hits(slop, rules, files):
    rows = []
    for i in range(0, len(files), 400):
        cmd = [slop, "hits"] + (["--rules", rules] if rules else []) + [str(f) for f in files[i:i + 400]]
        out = subprocess.run(cmd, capture_output=True, text=True, check=True).stdout
        lines = out.splitlines()
        head = lines[0].split("\t")
        rows += [dict(zip(head, l.split("\t"))) for l in lines[1:]]
    return rows


def auc(neg, pos):
    pairs = [(s, 0) for s in neg] + [(s, 1) for s in pos]
    pairs.sort()
    # Mann-Whitney with tie handling.
    rank, i, n = 0.0, 0, len(pairs)
    sum_pos = 0.0
    while i < n:
        j = i
        while j < n and pairs[j][0] == pairs[i][0]:
            j += 1
        r = (i + j + 1) / 2
        sum_pos += r * sum(1 for k in range(i, j) if pairs[k][1])
        i = j
    npos, nneg = len(pos), len(neg)
    if not npos or not nneg:
        return float("nan")
    return (sum_pos - npos * (npos + 1) / 2) / (npos * nneg)


def tpr_at(neg, pos, fpr):
    if not neg or not pos:
        return float("nan"), float("nan")
    s = sorted(neg, reverse=True)
    k = int(len(s) * fpr)
    thr = s[k] if k < len(s) else s[-1]
    # Strictly above the threshold so at most `fpr` of human units pass.
    return sum(1 for p in pos if p > thr) / len(pos), thr


def pct(x):
    return "n/a" if x != x else f"{100 * x:.1f}%"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("text", type=Path)
    ap.add_argument("--slop", default=str(Path(__file__).resolve().parents[2] / "target/release/slop"))
    ap.add_argument("--rules")
    ap.add_argument("--out", type=Path)
    ap.add_argument("--kinds", default="")
    ap.add_argument("--skip", default="", help="comma-separated sources to leave out, e.g. human-sec")
    ap.add_argument("--origin", choices=["all", "mirror", "scenario"], default="all",
                    help="keep only Claude replies written from a paired human text (mirror) or from a scenario")
    ap.add_argument("--marks", choices=["any", "block", "deck", "slide"], default="any",
                    help="block: a unit counts as marked only when its whole-message score passes the rules "
                         "file's [block] threshold (for whole-deck units, where some underline is almost certain); "
                         "deck: only when the file's deck score passes the [deck] threshold, as the app judges a deck")
    ap.add_argument("--split-origin", action="store_true", help="report mirror and scenario replies as separate sources")
    a = ap.parse_args()

    files = sorted(a.text.glob("*/*/*.txt"))
    if a.kinds:
        keep = set(a.kinds.split(","))
        files = [f for f in files if f.parent.parent.name in keep]
    if a.skip:
        drop = set(a.skip.split(","))
        files = [f for f in files if f.parent.name not in drop]
    if a.origin != "all":
        files = [f for f in files if f.parent.name.startswith("human") or f"-{a.origin}-" in f.name]
    if not files:
        sys.exit(f"no files under {a.text}/<kind>/<source>/")
    rows = run_hits(a.slop, a.rules, files)

    th = None
    if a.marks in ("block", "deck", "slide"):
        import re as _re
        src = Path(a.rules).read_text() if a.rules else (Path(__file__).resolve().parents[2] / "rules/default.toml").read_text()
        blk = src[src.rindex(f"\n[{a.marks}]"):]
        th = [float(_re.search(rf"^threshold_{lv}\s*=\s*([\d.]+)", blk, _re.M).group(1)) for lv in LEVELS]
    units = {}
    for r in rows:
        u = units.setdefault(r["file"], {"marked": [0, 0, 0], "points": 0, "style": 0.0, "rules": collections.Counter(), "words": 0, "block": 0.0})
        for i, lv in enumerate(LEVELS):
            if th:
                u["marked"][i] |= int(float(r.get(f"{a.marks}_score") or 0) >= th[i])
            else:
                u["marked"][i] |= int(r[f"marked_{lv}"])
        u["points"] += int(r["phrase_points"])
        u["words"] += int(r["words"])
        if r["judged"] == "1":
            u["style"] = max(u["style"], float(r["score"]))
        col = f"{a.marks}_score" if a.marks in ("deck", "slide") else "block_score"
        u["block"] = max(u["block"], float(r.get(col) or 0))
        if r["rules"] != "-":
            u["rules"].update(r["rules"].split(","))

    by = collections.defaultdict(list)
    for f in files:
        u = units.get(str(f))
        if u:
            src = f.parent.name
            if a.split_origin and not src.startswith("human"):
                src += "/mirror" if "-mirror-" in f.name else "/scenario"
            by[(f.parent.parent.name, src)].append(u)

    kinds = sorted({k for k, _ in by})
    out = ["# Tells evaluation", "", f"Rules: {a.rules or 'bundled default'}. Units: {len(units)} files.", ""]
    out += ["## Marked at each sensitivity", "",
            "| Kind | Source | Units | Low | Normal | High |", "| --- | --- | --- | --- | --- | --- |"]
    for k in kinds:
        for src in sorted(s for kk, s in by if kk == k):
            us = by[(k, src)]
            cells = [pct(sum(u["marked"][i] for u in us) / len(us)) for i in range(3)]
            out.append(f"| {k} | {src} | {len(us)} | " + " | ".join(cells) + " |")
    # With a [block] section the whole-message score is what the app uses.
    has_block = any(u["block"] for u in units.values())
    score = (lambda u: u["block"]) if has_block else (lambda u: u["points"] + 1.5 * u["style"])
    out += ["", "## Ranking quality (score = " + ("best whole-message score" if has_block else "phrase points + 1.5 x best style score") + ")", "",
            "| Kind | Claude vs human source | Caught at 1% human FPR | at 5% | AUROC |", "| --- | --- | --- | --- | --- |"]
    for k in kinds:
        hsrcs = sorted(s for kk, s in by if kk == k and s.startswith("human"))
        srcs = sorted(s for kk, s in by if kk == k and not s.startswith("human"))
        allpos = [score(u) for s in srcs for u in by[(k, s)]]
        for hs in hsrcs:
            neg = [score(u) for u in by[(k, hs)]]
            for src in srcs + ["all Claude"]:
                pos = [score(u) for u in by[(k, src)]] if src != "all Claude" else allpos
                t1, _ = tpr_at(neg, pos, 0.01)
                t5, _ = tpr_at(neg, pos, 0.05)
                out.append(f"| {k} | {src} vs {hs} | {pct(t1)} | {pct(t5)} | {auc(neg, pos):.3f} |")
    out += ["", "## Rules: share of units each rule fires in", "",
            "| Rule | Human | Claude | Claude / human |", "| --- | --- | --- | --- |"]
    hum = [u for (k, s), us in by.items() if s.startswith("human") for u in us]
    cla = [u for (k, s), us in by.items() if not s.startswith("human") for u in us]
    hc, cc = collections.Counter(), collections.Counter()
    for u in hum:
        hc.update(set(u["rules"]))
    for u in cla:
        cc.update(set(u["rules"]))
    allr = sorted(set(hc) | set(cc), key=lambda r: -(cc[r] / max(len(cla), 1)))
    for r in allr:
        h, c = hc[r] / max(len(hum), 1), cc[r] / max(len(cla), 1)
        ratio = "inf" if h == 0 else f"{c / h:.1f}"
        out.append(f"| {r} | {pct(h)} | {pct(c)} | {ratio} |")
    text = "\n".join(out) + "\n"
    if a.out:
        a.out.write_text(text)
    print(text)


if __name__ == "__main__":
    main()
