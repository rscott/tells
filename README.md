# Tells

Tells marks text that reads as AI-written, in any app on your Mac or Windows
PC and in Chrome and Safari. It also checks your own drafts as you type.
Hover a mark to see why it was flagged.

Everything runs on your computer. Text is checked in memory and never sent,
logged or stored.

Website: [usetells.app](https://usetells.app)

## Install

Download the latest build from [Releases](../../releases).

- **Mac:** open the disk image, drag Tells to Applications and open it.
  Grant Accessibility when asked (and Screen Recording for Google Docs).
  Details in `packaging/README.md`.
- **Windows 10/11:** unzip it anywhere and run `tells.exe`. It's unsigned,
  so Windows SmartScreen may ask first (More info, then Run anyway). The
  first run sets itself up for your user only; no admin rights needed.
- **Chrome or Edge:** in Tells, choose Set Up Chrome Extension…, then load
  the folder it shows with Load unpacked on the browser's extensions page.
  Details in `extensions/chrome/README.md`.

## How it works

- **Model.** A small on-device classifier scores each paragraph (or slide)
  and marks it Likely or Possibly AI. The model is currently closed (see
  [Model](#model)).
- **Phrase rules.** `rules/default.toml` lists tell-tale wording ("it's worth
  noting", "a testament to") with a short explanation for each. Rules can be
  edited or switched off in Settings.
- **Style signals.** Counts such as even sentence lengths and lists of three
  add reasons to a flagged paragraph's card. They never flag text on their
  own.

## Accuracy

Tells isn't 100% accurate, and no AI-text detector is. It misses some
AI-written text, especially short or heavily edited passages, and it
sometimes flags text a person wrote, especially formal writing. A mark is a
hint, not proof. Don't use it as the only basis for decisions about a person, such
as grading, hiring or discipline.

In a University of Chicago benchmark, with every detector set to flag at most
0.5% of human text, Tells 0.2.0 caught 93% of AI text (Pangram's paid service
caught 99.8%). At its stricter Normal setting it flagged 0 of 1,983 human
passages and caught 74% of the AI ones. See
[docs/benchmarks.md](docs/benchmarks.md) for all six test sets, the ranges and
where Tells loses.

## Model

The trained model is currently closed. Its weights aren't in this repo.
They ship inside the release downloads under
[MODEL_LICENSE.md](MODEL_LICENSE.md). The code, including the training
scripts in `scripts/ml`, is MIT. A build from source has no model until you
add one.

### Use your own model

Tells runs any BERT classifier saved by Hugging Face Transformers
(`BertForSequenceClassification` with `num_labels=2`, label 0 = human,
label 1 = AI). Inputs are cut at 256 tokens.

1. Save the model and its fast tokenizer with `save_pretrained`, so the
   folder has `config.json`, `model.safetensors` and `tokenizer.json`.
2. Add a `tells.json` next to them:

   ```json
   {
     "name": "My Model",
     "kind": "message",
     "threshold_low": 0.999,
     "threshold_normal": 0.995,
     "threshold_high": 0.98
   }
   ```

   - `kind`: `"message"` (emails, chat, documents; also used on slides),
     `"slide"` (slide text; also used everywhere else) or `"multi"` (one
     encoder with a `head_message` and a `head_slide`; see
     `scripts/ml/train_multi.py`).
   - The thresholds are the AI probability at which a paragraph is marked
     at Low, Normal and High sensitivity. Pick them from scores on human
     text the model never saw. Without them the defaults are very strict
     (Normal is 0.9986).
   - Optional: `"dtype": "bf16"` if the weights are stored as bfloat16.
3. Copy the folder into the models folder under a name of your choice:
   - Mac: `~/Library/Application Support/Tells/models/<name>/`
   - Windows: `%LOCALAPPDATA%\Tells\models\<name>\`
4. Open Settings… in Tells and choose it under Model.

Tells never changes or deletes model folders, so a new version should go in
a new folder.

## What it reads

| Platform | How |
| --- | --- |
| macOS | Accessibility API; screenshot + on-device OCR for apps that don't expose text (e.g. Google Docs) |
| Windows 10/11 | UI Automation; screenshot + `Windows.Media.Ocr` as the fallback |
| Chrome / Edge | Extension in `extensions/chrome`, talking to the app through a native messaging host |
| Safari (Mac) | Web extension in `extensions/safari-mac` |

Password fields and secure input are never read. Tells doesn't watch key
presses.

## Build from source

Requires Rust stable (1.80+).

```sh
cargo test --workspace                     # engine and CLI build on any OS
echo "Let's dive in! It's a testament to synergy." | cargo run -q -p slop-cli
```

macOS (always run the signed bundle; macOS ties the Accessibility grant to
the signature):

```sh
scripts/bundle-macos.sh && open target/Tells.app
```

It signs with your first "Apple Development" identity, else "Developer ID
Application", else ad-hoc; set `TELLS_SIGN_ID` to choose. To sign the Mac
Safari extension under your own Apple team, replace the team ID
`8AW7TM7B82` in `packaging/entitlements.plist`,
`extensions/safari-mac/TellsSafari.entitlements`,
`extensions/safari-mac/SafariWebExtensionHandler.swift` and
`crates/tells/src/safari_host.rs`.

Windows (PowerShell; GNU or MSVC toolchain):

```powershell
scripts\bundle-windows.ps1 -Models <name> -ModelsRoot <folder> -Default <name>
target\Tells\tells.exe
```

## Layout

```
rules/              phrase rules and style weights
crates/slop-engine  rule engine, style signals, scoring
crates/slop-model   on-device classifier (candle)
crates/slop-platform  text capture and overlays (macOS, Windows)
crates/slop-cli     `slop` command: run the engine on a file or stdin
crates/tells        the app, Chrome native host and Safari host
extensions/         Chrome and Mac Safari extensions (shared code in shared/)
scripts/            build scripts; corpus, training and evaluation tools
```

The training and evaluation scripts are included for reference. The corpus
they train on isn't: it holds private text and API-generated samples, and
some scripts need paid API keys to rebuild it.

## Credits

Rule ids and groupings are adapted from FeedHive's AI Slop Detector (MIT).
See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## License

The code is MIT (see [LICENSE](LICENSE)). The trained model files ship with
releases under [MODEL_LICENSE.md](MODEL_LICENSE.md). The name and icon are
covered by [TRADEMARKS.md](TRADEMARKS.md).
