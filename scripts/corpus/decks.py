#!/usr/bin/env python3
"""Build whole-deck units from per-slide files, so a deck can be scored as
one unit (text/deck/<source>/<deck>.txt).

    python3 scripts/corpus/decks.py [--dir ~/Dev/tells-corpus]

Per-slide files named <deck>-<NN>.txt (Zenodo, consulting and SEC decks,
Claude replies) are joined in slide order. SciDuet slides have hashed names,
so academic decks are rebuilt from src/sciduet.jsonl. Held-out sources
(held-out/slides/...) go to held-out/deck/.... Standard library only.
"""
import argparse, collections, hashlib, json, re
from pathlib import Path

SUFFIX = re.compile(r"^(.*)-(\d{2,3})$")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", type=Path, default=Path.home() / "Dev/tells-corpus")
    a = ap.parse_args()
    d = a.dir.expanduser()
    for root in (d / "text", d / "held-out"):
        for src in sorted((root / "slides").glob("*")) if (root / "slides").exists() else []:
            if src.name == "human-academic":
                continue
            groups = collections.defaultdict(list)
            for f in src.glob("*.txt"):
                m = SUFFIX.match(f.stem)
                if m:
                    groups[m.group(1)].append((int(m.group(2)), f))
            out = root / "deck" / src.name
            out.mkdir(parents=True, exist_ok=True)
            n = 0
            for deck, parts in groups.items():
                if len(parts) < 3:
                    continue
                text = "\n".join(f.read_text(errors="replace").strip() for _, f in sorted(parts))
                (out / f"{deck}.txt").write_text(text + "\n")
                n += 1
            print(f"{root.name}/deck/{src.name}: {n} decks from {sum(len(v) for v in groups.values())} slides")
    sci = d / "src/sciduet.jsonl"
    if sci.exists():
        talks = collections.defaultdict(list)
        for l in sci.read_text().splitlines():
            r = json.loads(l)
            body = "\n".join(x.strip() for x in r["text"].splitlines() if x.strip())
            if len(body.split()) >= 5:
                talks[r["paper"]].append(((r["title"] + "\n") if r["title"] else "") + body)
        out = d / "text/deck/human-academic"
        out.mkdir(parents=True, exist_ok=True)
        n = 0
        for paper, slides in talks.items():
            if len(slides) >= 3:
                key = hashlib.sha1(str(paper).encode()).hexdigest()[:10]
                (out / f"sd{key}.txt").write_text("\n".join(slides) + "\n")
                n += 1
        print(f"text/deck/human-academic: {n} decks")


if __name__ == "__main__":
    main()
