#!/usr/bin/env python3
"""Find the words, phrases and line shapes Claude overuses compared with
people, from a corpus made by scripts/corpus/build.py.

    python3 scripts/eval/mine.py ~/Dev/tells-corpus/text [--kinds slack,email] [--origin mirror] [--top 300] > candidates.tsv

Method: weighted log-odds ratio with an informative Dirichlet prior (Monroe,
Colaresi and Quinn 2008) on how many units contain each feature, so one long
reply can't make a phrase look common. Three corrections keep the list about
Claude rather than about the corpus:

  length    units are binned by word count within each kind, and each unit is
            weighted so Claude and human text have the same length mix
            (otherwise longer replies "contain" every common word)
  filler    n-grams made only of function words, digits or punctuation are
            skipped; digits are folded to # so "30 days" and "14 days" pool
  origin    --origin mirror keeps only Claude replies written from a paired
            human text (an Enron email, an HN comment, an essay prompt), the
            closest like-for-like comparison

Features: word 1- to 4-grams; sentence openers ("^ happy to"); and line
shapes ("<label:>" for "Timeline: ...", "<num-line>", "<short-line>").

Output columns: z, share of Claude units and of human units containing the
feature (after weighting), their ratio, the number of kinds where Claude's
share is at least twice the human share, and the feature. A candidate is a
starting point for a rule, not a rule: read examples before adding one.

Standard library only.
"""
import argparse, collections, math, re, sys
from pathlib import Path

WORD = re.compile(r"[a-z0-9#]+(?:['’][a-z]+)?|[—–:;?!()]")
STOP = set("""a an the and or but if then so as of to in on at by for from with into onto over under about above below
between through during before after up down out off again further once here there when where why how all any both each few
more most other some such no nor not only own same than too very can will just should now is are was were be been being have
has had having do does did doing i me my we our you your he him his she her it its they them their this that these those what
which who whom am would could may might must shall also it's i'm we're you're they're don't doesn't didn't isn't aren't can't
won't let's that's there's here's i'll we'll you'll i've we've i'd we'd""".split())
PUNCT = set("—–:;?!()")
LABEL = re.compile(r"^\s*[A-Z][\w&/' -]{1,32}:\s+\S")
NUMLINE = re.compile(r"^\s*(?:\d+[.)]|[-*•])\s+")


HEADER = re.compile(r"^\s*(?:subject|re|to|from|cc|bcc|date|sent|edit|update)\s*:", re.I)
CAPWORD = re.compile(r"(?<![.!?:\n]\s)(?<!^)\b([A-Z][a-z]+)\b", re.M)


def proper_nouns(texts):
    """Words written capitalized mid-sentence at least 90% of the time
    (invented names, products, places). They are folded to <name> so a
    favorite made-up name can't pass for a style tell."""
    cap, low = collections.Counter(), collections.Counter()
    for t in texts:
        for m in CAPWORD.finditer(t):
            cap[m.group(1).lower()] += 1
        for w in re.findall(r"\b[a-z]+\b", t):
            low[w] += 1
    return {w for w, n in cap.items() if n >= 5 and n >= 9 * low[w]}


def features(text, nmax, names=frozenset()):
    out = set()
    lines = [l for l in text.splitlines() if l.strip()]
    for line in lines:
        if LABEL.match(line) and not HEADER.match(line):
            out.add("<label:>")
        if NUMLINE.match(line):
            out.add("<num-line>")
        if len(line.split()) <= 4:
            out.add("<short-line>")
    t = re.sub(r"\d+", "#", text.lower().replace("’", "'"))
    for para in t.split("\n"):
        toks = ["<name>" if w in names else w for w in WORD.findall(para)]
        for n in range(1, nmax + 1):
            for i in range(len(toks) - n + 1):
                g = toks[i:i + n]
                if all(w in STOP or w in PUNCT or w in ("#", "<name>") for w in g):
                    continue
                out.add(" ".join(g))
        for s in re.split(r"(?<=[.!?])\s+", para):
            st = WORD.findall(s)[:2]
            if len(st) == 2 and st[0] not in PUNCT:
                out.add("^ " + " ".join(st))
    return out


BINS = (30, 60, 120, 250, 10 ** 9)


def lbin(n):
    return next(i for i, b in enumerate(BINS) if n < b)


def is_human(f):
    return f.parent.name.startswith("human")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("text", type=Path)
    ap.add_argument("--kinds", default="")
    ap.add_argument("--skip", default="", help="comma-separated sources to leave out")
    ap.add_argument("--origin", choices=["all", "mirror", "scenario"], default="all")
    ap.add_argument("--n", type=int, default=4)
    ap.add_argument("--top", type=int, default=300)
    ap.add_argument("--min-units", type=int, default=15, help="Claude units that must contain a feature")
    ap.add_argument("--prior", type=float, default=0.01, help="prior strength as a share of the pooled counts")
    a = ap.parse_args()

    kinds = set(filter(None, a.kinds.split(",")))
    drop = set(filter(None, a.skip.split(",")))
    files = []
    for f in sorted(a.text.glob("*/*/*.txt")):
        if (kinds and f.parent.parent.name not in kinds) or f.parent.name in drop:
            continue
        if not is_human(f) and a.origin != "all" and f"-{a.origin}-" not in f.name:
            continue
        files.append(f)

    texts = [f.read_text(errors="replace") for f in files]
    names = proper_nouns(texts)
    print(f"# folded {len(names)} proper nouns to <name>", file=sys.stderr)
    units = []  # (kind, human?, bin, features)
    for f, text in zip(files, texts):
        units.append((f.parent.parent.name, is_human(f), lbin(len(text.split())), features(text, a.n, names)))

    # Length weighting: within each kind, give each (class, bin) cell the
    # weight that makes Claude's length mix match the human one, and give
    # each kind the same total weight per class.
    cell = collections.Counter((k, h, b) for k, h, b, _ in units)
    per_kind_h = collections.Counter(k for k, h, b, _ in units if h)
    weight = {}
    for (k, h, b), n in cell.items():
        nh, nc = cell.get((k, True, b), 0), cell.get((k, False, b), 0)
        if not nh or not nc:
            weight[(k, h, b)] = 0.0
            continue
        share = nh / per_kind_h[k]  # human length mix
        weight[(k, h, b)] = 1000.0 * share / n

    cnt = {True: collections.Counter(), False: collections.Counter()}
    by_kind = collections.defaultdict(lambda: {True: collections.Counter(), False: collections.Counter()})
    tot = {True: 0.0, False: 0.0}
    tot_kind = collections.defaultdict(lambda: {True: 0.0, False: 0.0})
    raw = collections.Counter()
    for k, h, b, feats in units:
        w = weight[(k, h, b)]
        if not w:
            continue
        tot[h] += w
        tot_kind[k][h] += w
        for g in feats:
            cnt[h][g] += w
            by_kind[k][h][g] += w
            if not h:
                raw[g] += 1

    n_c, n_h = tot[False], tot[True]
    if not n_c or not n_h:
        sys.exit("need both Claude and human units in the same kinds and length ranges")
    rows = []
    for g in set(cnt[False]) | set(cnt[True]):
        if raw[g] < a.min_units:
            continue
        y_c, y_h = cnt[False][g], cnt[True][g]
        prior = a.prior * (y_c + y_h)
        a_tot = a.prior * (n_c + n_h)
        lc = math.log((y_c + prior) / (n_c - y_c + a_tot - prior))
        lh = math.log((y_h + prior) / (n_h - y_h + a_tot - prior))
        z = (lc - lh) / math.sqrt(1 / (y_c + prior) + 1 / (y_h + prior))
        spread = sum(1 for k in by_kind if tot_kind[k][False] and tot_kind[k][True]
                     and by_kind[k][False][g] / tot_kind[k][False] >= 2 * max(by_kind[k][True][g] / tot_kind[k][True], 1e-9))
        rows.append((z, y_c / n_c, y_h / n_h, spread, g))
    rows.sort(reverse=True)
    print("z\tclaude_share\thuman_share\tratio\tkinds\tfeature")
    for z, c, h, sp, g in rows[: a.top]:
        ratio = "inf" if h == 0 else f"{c / h:.1f}"
        print(f"{z:.1f}\t{100 * c:.2f}%\t{100 * h:.2f}%\t{ratio}\t{sp}\t{g}")
    used = sum(1 for k, h, b, _ in units if weight[(k, h, b)])
    print(f"# {used} of {len(units)} units used after length matching; kinds {sorted(tot_kind)}", file=sys.stderr)


if __name__ == "__main__":
    main()
