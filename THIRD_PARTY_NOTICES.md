# Third-party notices

## FeedHive AI Slop Detector

Rule ids, names and groupings in `rules/default.toml` are adapted from
https://github.com/FeedHive/ai-slop-detector.

MIT License

Copyright (c) 2026 FeedHive

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Wikipedia: Signs of AI writing

Some word lists were informed by https://en.wikipedia.org/wiki/Wikipedia:Signs_of_AI_writing
(CC BY-SA 4.0). No text from that page is reproduced.

## Slide model (optional, local)

The optional slide classifier is fine-tuned from
sentence-transformers/all-MiniLM-L6-v2 (Apache-2.0,
https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2). It runs with
candle (MIT or Apache-2.0, https://github.com/huggingface/candle) and the
Hugging Face tokenizers crate (Apache-2.0,
https://github.com/huggingface/tokenizers). The fine-tuned weights are not in
this repository.

## Rust crates

The apps are built from about 290 crates from crates.io (see `Cargo.lock`).
All are under permissive licenses: most are MIT and/or Apache-2.0; the rest
are Zlib, ISC, BSD-2-Clause, BSL-1.0, Unicode-3.0, Unlicense, 0BSD or CC0-1.0
(several offer a choice). One, `option-ext`, is MPL-2.0; it is used
unmodified, and its source is at https://crates.io/crates/option-ext.
None is GPL. Each crate's license text ships with its source; to produce a
full list with texts, run `cargo about generate` with
[cargo-about](https://github.com/EmbarkStudios/cargo-about).
