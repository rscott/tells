// Copies the files every Tells browser extension shares (extensions/shared:
// the page script, its styles, the toolbar popup and the toolbar robot)
// into the Chrome extension, which Chrome loads as a folder. Safari on the
// Mac (scripts/bundle-macos.sh) takes them straight from extensions/shared.
//
//   node scripts/sync-extensions.mjs
//
// Edit the files in extensions/shared, then run this. `cargo test -p tells`
// fails while the copies differ.
import { copyFileSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
export const SHARED = ["content.js", "content.css", "popup.html", "popup.css", "popup.js", "robot.js"];
for (const f of SHARED) {
  const from = `${root}extensions/shared/${f}`;
  const to = `${root}extensions/chrome/${f}`;
  let same = false;
  try {
    same = readFileSync(from).equals(readFileSync(to));
  } catch (_) {}
  if (!same) {
    copyFileSync(from, to);
    console.log(`copied ${f}`);
  }
}
