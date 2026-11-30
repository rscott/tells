// Builds the zip uploaded to the Chrome Web Store from extensions/chrome:
//
//   node scripts/package-chrome-extension.mjs        -> dist/tells-chrome-<version>.zip
//
// The store build differs from the unpacked one in two ways: the manifest's
// "key" is dropped (the store refuses it and assigns its own id, which must
// be in EXT_IDS in crates/tells/src/setup.rs and scripts/bundle-macos.sh),
// and only the files the extension loads go in (no README). Fails if the
// shared files are out of sync, a file the manifest names is missing, or the
// version wasn't raised (the store refuses a version it already has: pass
// --last=<version> to check against the published one).
import { readFileSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { deflateRawSync } from "node:zlib";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const src = `${root}extensions/chrome/`;
const FILES = [
  "background.js", "content.js", "content.css", "robot.js", "theme.html", "theme.js",
  "popup.html", "popup.css", "popup.js",
  "icon-48.png", "icon-128.png", "toolbar-16.png", "toolbar-32.png",
];

function fail(msg) {
  console.error(`package-chrome-extension: ${msg}`);
  process.exit(1);
}

// The shared files must match extensions/shared (scripts/sync-extensions.mjs).
for (const f of ["content.js", "content.css", "popup.html", "popup.css", "popup.js", "robot.js"]) {
  if (!readFileSync(`${root}extensions/shared/${f}`).equals(readFileSync(src + f))) {
    fail(`${f} differs from extensions/shared: run node scripts/sync-extensions.mjs`);
  }
}

const manifest = JSON.parse(readFileSync(src + "manifest.json", "utf8"));
delete manifest.key;
const version = manifest.version;
if ((manifest.description || "").length > 132) fail("the store allows 132 characters in the manifest description");
const last = (process.argv.find((a) => a.startsWith("--last=")) || "").slice(7);
if (last) {
  const n = (v) => v.split(".").map(Number);
  const [a, b] = [n(version), n(last)];
  const i = [...Array(4).keys()].find((k) => (a[k] || 0) !== (b[k] || 0));
  if (i === undefined || (a[i] || 0) < (b[i] || 0)) fail(`version ${version} is not above the published ${last}: raise "version" in manifest.json`);
}

// Every file the manifest refers to must be packed.
const named = new Set([
  ...Object.values(manifest.icons || {}),
  ...Object.values((manifest.action || {}).default_icon || {}),
  manifest.action && manifest.action.default_popup,
  manifest.background && manifest.background.service_worker,
  ...(manifest.content_scripts || []).flatMap((c) => [...(c.js || []), ...(c.css || [])]),
].filter(Boolean));
for (const f of named) if (!FILES.includes(f)) fail(`manifest names ${f}, which isn't in FILES`);
for (const f of FILES) if (!existsSync(src + f)) fail(`missing ${f}`);

// A plain zip (deflate), written here so no zip tool is needed on Mac or Windows.
const CRC = new Uint32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc32 = (buf) => {
  let c = 0xffffffff;
  for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
const entries = [["manifest.json", Buffer.from(JSON.stringify(manifest, null, 2) + "\n")]]
  .concat(FILES.map((f) => [f, readFileSync(src + f)]));
const parts = [];
const central = [];
let offset = 0;
const DOS_TIME = 0, DOS_DATE = (2026 - 1980) << 9 | 1 << 5 | 1; // fixed, so builds are repeatable
for (const [name, data] of entries) {
  const packed = deflateRawSync(data, { level: 9 });
  const crc = crc32(data);
  const nameBuf = Buffer.from(name);
  const local = Buffer.alloc(30);
  local.writeUInt32LE(0x04034b50, 0);
  local.writeUInt16LE(20, 4);
  local.writeUInt16LE(0, 6);
  local.writeUInt16LE(8, 8);
  local.writeUInt16LE(DOS_TIME, 10);
  local.writeUInt16LE(DOS_DATE, 12);
  local.writeUInt32LE(crc, 14);
  local.writeUInt32LE(packed.length, 18);
  local.writeUInt32LE(data.length, 22);
  local.writeUInt16LE(nameBuf.length, 26);
  local.writeUInt16LE(0, 28);
  const head = Buffer.alloc(46);
  head.writeUInt32LE(0x02014b50, 0);
  head.writeUInt16LE(20, 4);
  head.writeUInt16LE(20, 6);
  head.writeUInt16LE(0, 8);
  head.writeUInt16LE(8, 10);
  head.writeUInt16LE(DOS_TIME, 12);
  head.writeUInt16LE(DOS_DATE, 14);
  head.writeUInt32LE(crc, 16);
  head.writeUInt32LE(packed.length, 20);
  head.writeUInt32LE(data.length, 24);
  head.writeUInt16LE(nameBuf.length, 28);
  head.writeUInt32LE(offset, 42);
  central.push(head, nameBuf);
  parts.push(local, nameBuf, packed);
  offset += local.length + nameBuf.length + packed.length;
}
const cdSize = central.reduce((n, b) => n + b.length, 0);
const end = Buffer.alloc(22);
end.writeUInt32LE(0x06054b50, 0);
end.writeUInt16LE(entries.length, 8);
end.writeUInt16LE(entries.length, 10);
end.writeUInt32LE(cdSize, 12);
end.writeUInt32LE(offset, 16);

mkdirSync(`${root}dist`, { recursive: true });
const out = `${root}dist/tells-chrome-${version}.zip`;
writeFileSync(out, Buffer.concat([...parts, ...central, end]));
console.log(`wrote ${out.slice(root.length)} (${entries.length} files, no "key")`);
