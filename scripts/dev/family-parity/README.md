# Family model parity

Training-code numbers (PyTorch, CPU fp32, textnorm-v1, max 256 tokens,
T = 5.3634) for `student12-fresh2-family-export`, 2026-11-30. Check the
Rust side with:

    cargo run --release -p slop-model --bin family-score -- <family-dir> scripts/dev/family-parity/*.txt

Every probability should match `expected.tsv` to about 1e-3. D is casual
human-style text: the family model is never run on unflagged text in the
app, so its weak "Other" answer only checks the numbers.
