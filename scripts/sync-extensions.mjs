// Copies the files every Tells browser extension shares (extensions/shared:
// the page script, its styles, the toolbar popup and the toolbar robot)
// into the Chrome extension, which Chrome loads as a folder. Safari on the
// Mac (scripts/bundle-macos.sh) takes them
// straight from extensions/shared.
//
//   node scripts/sync-extensions.mjs
//
// Edit the files in extensions/shared, then run this. `cargo test -p tells`
// fails while the copies differ.
import { copyFileSync, readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));

// The page reader (extensions/shared/reader.js) goes between these lines in
// the extensions' content.js.
const BEGIN = "// BEGIN shared reader (extensions/shared/reader.js, copied by scripts/sync-extensions.mjs)";
const END = "// END shared reader";
const reader = readFileSync(`${root}extensions/shared/reader.js`, "utf8");
for (const f of ["extensions/shared/content.js"]) {
  const path = `${root}${f}`;
  const text = readFileSync(path, "utf8");
  const a = text.indexOf(BEGIN);
  const b = text.indexOf(END, a);
  if (a < 0 || b < 0) throw new Error(`${f}: no shared reader markers`);
  const at = text.lastIndexOf("\n", a) + 1;
  const indent = text.slice(at, a);
  const body = reader
    .split("\n")
    .map((l) => (l && !indent ? l.replace(/^  /, "") : l))
    .join("\n");
  const next = text.slice(0, a) + BEGIN + "\n" + body + indent + text.slice(b);
  if (next !== text) {
    writeFileSync(path, next);
    console.log(`put the reader in ${f}`);
  }
}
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
