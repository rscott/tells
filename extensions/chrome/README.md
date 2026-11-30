# Tells for Chrome

Draws Tells' underlines inside web pages (CSS Custom Highlight API), so they
scroll, wrap and reflow with the text: the model's purple line under a whole
paragraph (solid: likely AI, dotted: possibly); hover either for the reasons
(style signals are listed there, with no mark of their own). The toolbar badge counts the flagged paragraphs, and clicking the robot opens the same popup as Safari's (what was flagged on the page, Tells on or off for the site, draft check, sensitivity, mark color and style; all but the site switch are the Tells app's own settings, changed there too). Detection stays in the Tells app: the
extension sends visible page text to `tells-host` (inside Tells.app) over
Chrome native messaging, a local pipe; nothing goes over the network and
nothing is stored. While the extension is active, Tells stops drawing its own
overlay over Chrome (Google Docs still uses Tells' OCR path).

Install (once):

1. Build the app: `scripts/bundle-macos.sh` (also registers the native host
   with Chrome). On Windows: `scripts\bundle-windows.ps1`, then run
   `target\Tells\tells.exe` once; it registers the host for Chrome and Edge
   under `HKCU\Software\...\NativeMessagingHosts\com.rscott.tells`.
2. Chrome → `chrome://extensions` → turn on **Developer mode** → **Load
   unpacked** → choose this folder (`extensions/chrome`).

The extension id is fixed by the `key` in `manifest.json`
(`mhpjpgeahlbanbkcjjcnicjajmldbeid`), which the host registration allows.

Chrome Web Store: `node scripts/package-chrome-extension.mjs` writes
`dist/tells-chrome-<version>.zip`, the file to upload. It drops the `key`
(the store refuses it and gives the extension its own id) and the README.
Raise `version` in `manifest.json` for every upload (`--last=<published
version>` checks it). The store id (`iidcoblamjmeodjaopjcfjgklbaoinoe`) is in `EXT_IDS` in
`crates/tells/src/setup.rs` and `scripts/bundle-macos.sh`, so a store
install can reach the app. Without the app, the popup links to
usetells.app.

Skips: password fields, credit-card and one-time-code fields, code blocks,
Google Docs/Slides and PowerPoint for the web (canvas or slide images; the
Tells app reads those by screenshot, and scores a Google Slides or
PowerPoint deck as a whole as you page through it). For PowerPoint only the
current slide's area is read, not the ribbon, thumbnails or notes.

The page script, its styles, the popup and the toolbar robot are shared with
Safari on the Mac and the iPhone: edit them in `extensions/shared`, then run
`node scripts/sync-extensions.mjs` to copy them here (`cargo test -p tells`
fails while the copies differ).
