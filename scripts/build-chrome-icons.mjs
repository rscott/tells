// Writes the Chrome extension's PNG icons from extensions/chrome/robot.js:
//   toolbar-16/32.png  the default toolbar robot (light toolbar; the
//                      background script redraws it for dark mode and for
//                      the mark color picked in Tells)
// icon-48/128.png (Extensions page, menus, popup header) are the app icon,
// written by scripts/build-icon-macos.sh from packaging/icon/Tells.icon.
// Run: node scripts/build-chrome-icons.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { deflateSync } from "node:zlib";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const dir = fileURLToPath(new URL("../extensions/chrome/", import.meta.url));
const ctx = {};
vm.runInNewContext(readFileSync(dir + "robot.js", "utf8") + ";this.tellsRobot = tellsRobot;", ctx);
const { tellsRobot } = ctx;

const INK_LIGHT = "#474747"; // Chrome's own toolbar icon gray
const PURPLE = "#6D3FC0";

function crc32(buf) {
  let c, crc = 0xffffffff;
  for (const b of buf) {
    c = (crc ^ b) & 0xff;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    crc = (crc >>> 8) ^ c;
  }
  return (crc ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}
function png(px, rgba) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(px, 0);
  ihdr.writeUInt32BE(px, 4);
  ihdr[8] = 8; ihdr[9] = 6; // 8-bit RGBA
  const raw = Buffer.alloc((px * 4 + 1) * px);
  for (let y = 0; y < px; y++) Buffer.from(rgba.buffer, y * px * 4, px * 4).copy(raw, y * (px * 4 + 1) + 1);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

for (const px of [16, 32]) writeFileSync(`${dir}toolbar-${px}.png`, png(px, tellsRobot(px, INK_LIGHT, PURPLE)));
console.log("wrote", dir);
