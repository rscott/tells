#!/bin/sh
# Download the calibration sample into DIR (default ./corpus): human and
# machine-written essays, short stories and news from the Ghostbuster
# dataset (Verma et al. 2023, github.com/vivek3141/ghostbuster-data).
# The text is used for measuring only and is not part of this repository.
set -eu
DIR="${1:-corpus}"
BASE=https://raw.githubusercontent.com/vivek3141/ghostbuster-data/master
{
  for d in essay wp; do
    for k in human gpt claude gpt_prompt1 gpt_writing; do
      i=1; while [ $i -le 300 ]; do echo "$d/$k/$i.txt"; i=$((i + 1)); done
    done
  done
  for a in AaronPressman AlanCrosby BenjaminKangLim JaneMacartney MarkBendeich SarahDavison ToddNissen WilliamKazer KarlPenhaul LynnleyBrowning; do
    for k in human gpt claude; do
      i=1; while [ $i -le 20 ]; do echo "reuter/$k/$a/$i.txt"; i=$((i + 1)); done
    done
  done
} | while read -r p; do
  [ -s "$DIR/$p" ] && continue
  mkdir -p "$DIR/$(dirname "$p")"
  curl -sSf -m 30 -o "$DIR/$p" "$BASE/$p" || echo "failed: $p" >&2
done
