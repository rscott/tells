# Tells for Safari (Mac)

The same marks, hover cards, draft chip and toolbar popup as the Chrome
extension, inside Safari. It ships inside Tells.app
(`Contents/PlugIns/TellsSafari.appex`, built by `scripts/bundle-macos.sh`), so
the app and the extension never drift apart.

- `extensions/shared`: the page script, styles, popup and toolbar robot, the
  same files Chrome and the iPhone use.
- `manifest.json`, `background.js`: Safari's manifest, and the relay to the
  native handler (badge, toolbar robot, per-site off list).
- `SafariWebExtensionHandler.swift`: the native handler. Safari runs it
  sandboxed, so it passes each message to the Tells app over a socket in the
  app group's container (`~/Library/Group Containers/8AW7TM7B82.com.rscott.tells/tells.sock`);
  the app answers with the same rules, model and settings as Chrome's
  tells-host (`crates/tells/src/safari_host.rs`).

Turn it on: Tells Settings > General > Safari extension > Set Up…, or Safari > Settings >
Extensions > Tells, and allow it on all websites. While it's talking to the
app, Tells stops drawing its own marks over Safari (Google Docs and Slides
are still read by screenshot). Tells has to be running; the popup offers to
open it.
