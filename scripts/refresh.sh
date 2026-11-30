#!/usr/bin/env bash
# One-command refresh for a new Claude model release: generate a new corpus
# run, rebuild deck units, mine candidates, refit [deck] and [slide], and
# score everything. Stops before any rule file is changed: the fitted
# sections land in reports/<run>/ for review.
#
#   scripts/refresh.sh RUN PROFILE CAP [CORPUS]
#   scripts/refresh.sh r4 plain 15
#
# PROFILE is a build.py profile (default, plain, deckmirror); CAP is the
# dollar ceiling for this run (build.py refuses to pass it). The pilot runs
# first and the script waits for a "yes" before the batch is submitted.
# Corpus text stays in CORPUS (default ~/Dev/tells-corpus); only reports go
# in reports/.
set -euo pipefail
run=${1:?run name, e.g. r4}
profile=${2:?profile: default, plain or deckmirror}
cap=${3:?dollar cap for this run}
corpus=${4:-$HOME/Dev/tells-corpus}
here=$(cd "$(dirname "$0")/.." && pwd)
py=${PYTHON:-python3}
out="$here/reports/$run"
mkdir -p "$out"

echo "== build the slop CLI"
(cd "$here" && cargo build -q --release -p slop-cli)

echo "== seeds and pilot ($run, $profile, cap \$$cap)"
"$py" "$here/scripts/corpus/build.py" seeds --run "$run" --profile "$profile" --dir "$corpus"
"$py" "$here/scripts/corpus/build.py" pilot --run "$run" --cap "$cap" --dir "$corpus"
read -r -p "Submit the rest as batches? Type yes: " ok
[ "$ok" = yes ] || { echo "stopped after the pilot"; exit 0; }
"$py" "$here/scripts/corpus/build.py" run --run "$run" --cap "$cap" --dir "$corpus"
"$py" "$here/scripts/corpus/build.py" collect --run "$run" --dir "$corpus"

echo "== deck units"
"$py" "$here/scripts/corpus/decks.py" --dir "$corpus"

echo "== candidates (review by hand before writing rules)"
"$py" "$here/scripts/eval/mine.py" "$corpus/text" --kinds slides --top 300 > "$out/mine-slides.tsv"
"$py" "$here/scripts/eval/mine.py" "$corpus/text" --kinds chat,slack,email,memo --top 300 > "$out/mine-messages.tsv"

echo "== refit [deck] and [slide] (written to $out, not to rules/)"
"$py" "$here/scripts/eval/fit_rules.py" "$corpus/text" --kinds deck --section deck --reach 400 \
  --rules "$here/rules/default.toml" --no-target memo/human --emit "$out/deck.toml" > "$out/fit-deck.md"
"$py" "$here/scripts/eval/fit_rules.py" "$corpus/text" --kinds slides --section slide \
  --rules "$here/rules/default.toml" --no-target memo/human --emit "$out/slide.toml" > "$out/fit-slide.md"

echo "== scorecards with the bundled rules"
"$py" "$here/scripts/eval/eval.py" "$corpus/text" --marks deck > "$out/eval-deck.md"
"$py" "$here/scripts/eval/eval.py" "$corpus/text" --marks slide > "$out/eval-slide.md"
"$py" "$here/scripts/eval/eval.py" "$corpus/held-out" --marks deck > "$out/eval-heldout-deck.md"

echo "done: review $out, then copy the [deck]/[slide] sections into rules/default.toml"
