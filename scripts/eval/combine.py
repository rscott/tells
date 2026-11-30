#!/usr/bin/env python3
"""Print the bundled rules plus a candidate file, as one rules file for
`slop --rules`. A top-level `drop = ["V-15", ...]` line in the candidate
leaves those bundled rules out.

    python3 scripts/eval/combine.py rules/candidates/claude-r1.toml > /tmp/full.toml
"""
import re, sys
from pathlib import Path

base = (Path(__file__).resolve().parents[2] / "rules/default.toml").read_text()
cand = Path(sys.argv[1]).read_text()
m = re.search(r"^drop\s*=\s*\[([^\]]*)\]", cand, re.M)
drop = set(re.findall(r'"([^"]+)"', m.group(1))) if m else set()
cand = cand[: m.start()] + cand[m.end():] if m else cand
# Split the bundled file into blocks at table headers; drop [[rule]] blocks by id.
blocks = re.split(r"(?m)^(?=\[)", base)
keep = [b for b in blocks if not (b.startswith("[[rule]]") and re.search(r'^id = "([^"]+)"', b, re.M).group(1) in drop)]
sys.stdout.write("".join(keep).rstrip() + "\n\n" + cand)
