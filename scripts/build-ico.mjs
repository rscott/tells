// Packs PNGs into a Windows .ico (PNG-compressed entries, Windows Vista+).
//   node scripts/build-ico.mjs out.ico 16.png 24.png 32.png 48.png 64.png 256.png
// Each PNG must be square; its size is read from the PNG header.
import { readFileSync, writeFileSync } from "node:fs";

const [out, ...inputs] = process.argv.slice(2);
if (!out || !inputs.length) {
  console.error("usage: node scripts/build-ico.mjs out.ico a.png [b.png ...]");
  process.exit(1);
}
const pngs = inputs.map((p) => {
  const b = readFileSync(p);
  if (b.readUInt32BE(0) !== 0x89504e47) throw new Error(`${p} is not a PNG`);
  const w = b.readUInt32BE(16), h = b.readUInt32BE(20);
  if (w !== h || w > 256) throw new Error(`${p} is ${w}x${h}; need square, at most 256`);
  return { b, px: w };
}).sort((a, b) => a.px - b.px);

const head = Buffer.alloc(6 + 16 * pngs.length);
head.writeUInt16LE(0, 0); // reserved
head.writeUInt16LE(1, 2); // type: icon
head.writeUInt16LE(pngs.length, 4);
let offset = head.length;
pngs.forEach(({ b, px }, i) => {
  const e = 6 + 16 * i;
  head[e] = px % 256; // 0 means 256
  head[e + 1] = px % 256;
  head.writeUInt16LE(1, e + 4); // color planes
  head.writeUInt16LE(32, e + 6); // bits per pixel
  head.writeUInt32LE(b.length, e + 8);
  head.writeUInt32LE(offset, e + 12);
  offset += b.length;
});
writeFileSync(out, Buffer.concat([head, ...pngs.map((p) => p.b)]));
console.log(`wrote ${out} (${pngs.map((p) => p.px).join(", ")} px)`);
