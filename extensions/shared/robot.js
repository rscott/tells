// The Tells robot for the toolbar: the menu bar icon's one-color silhouette
// (antenna, round head, visor band with ear caps, camera-lens eye) with the
// visor, ears and lens LED in the marks' color. Same shapes and 100-unit box
// as crates/tells/src/icon.rs, drawn with signed distances and 4x4
// supersampling. Also loaded by scripts/build-chrome-icons.mjs for the PNGs.

/* exported tellsRobot */
var tellsRobot = (() => {
  const BOX_X = 8, BOX_Y = 4, BOX_SIDE = 84;
  const LENS_R = 13.5, LENS_GAP = 3.5, PUPIL_R = 5;

  const circle = (x, y, cx, cy, r) => Math.hypot(x - cx, y - cy) - r;
  function rrect(x, y, x0, y0, x1, y1, r) {
    const qx = Math.abs(x - (x0 + x1) / 2) - ((x1 - x0) / 2 - r);
    const qy = Math.abs(y - (y0 + y1) / 2) - ((y1 - y0) / 2 - r);
    return Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - r;
  }
  const sub = (a, b) => Math.max(a, -b);

  /** Signed distances (negative inside) to the ink and to the colored band. */
  function robot(x, y) {
    const head = rrect(x, y, 18, 28, 82, 83, 18);
    const stem = rrect(x, y, 47, 15, 53, 30, 3);
    const ball = circle(x, y, 50, 12, 6.5);
    const ears = Math.min(rrect(x, y, 9, 45, 25, 63, 4), rrect(x, y, 75, 45, 91, 63, 4));
    const visor = rrect(x, y, 18, 46, 82, 62, 0);
    const aroundLens = circle(x, y, 50, 54, LENS_R + LENS_GAP);
    const lens = sub(circle(x, y, 50, 54, LENS_R), circle(x, y, 50, 54, PUPIL_R));
    const body = Math.min(head, stem, ball, ears);
    const ink = Math.min(sub(sub(body, visor), aroundLens), lens);
    const led = circle(x, y, 50, 54, PUPIL_R);
    const band = Math.min(sub(Math.min(visor, ears), aroundLens), led);
    return [ink, band];
  }

  const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  const cover = (d, pix) => Math.min(Math.max(0.5 - d / pix, 0), 1);

  /**
   * RGBA pixels (Uint8ClampedArray, px*px*4) of the robot in `ink` with the
   * visor in `visor` (both "#rrggbb"). With `tile` ("#rrggbb") the robot
   * sits inside a rounded-square tile of that color, inset by `pad` px.
   */
  return function tellsRobot(px, ink, visor, tile, pad = 0) {
    const SS = 4;
    const inkC = rgb(ink), visC = rgb(visor), tileC = tile ? rgb(tile) : null;
    const inner = px - 2 * pad;
    // The robot inside a tile is drawn a bit smaller so it clears the corners.
    const art = tile ? inner * 0.78 : inner;
    const off = (px - art) / 2;
    const step = BOX_SIDE / (art * SS);
    const pix = BOX_SIDE / art;
    const out = new Uint8ClampedArray(px * px * 4);
    for (let py = 0; py < px; py++) {
      for (let pxx = 0; pxx < px; pxx++) {
        let aSum = 0;
        const cSum = [0, 0, 0];
        for (let sy = 0; sy < SS; sy++) {
          for (let sx = 0; sx < SS; sx++) {
            const fx = pxx + (sx + 0.5) / SS, fy = py + (sy + 0.5) / SS;
            const x = BOX_X + (fx - off) * step * SS;
            const y = BOX_Y + (fy - off) * step * SS;
            const [dInk, dBand] = robot(x, y);
            const aInk = cover(dInk, pix), aBand = cover(dBand, pix);
            const aArt = Math.max(aInk, aBand);
            let a = aArt;
            let c = [0, 1, 2].map((k) => inkC[k] * (1 - aBand) + visC[k] * aBand);
            if (tileC) {
              // Tile: rounded square (corner radius 22% of its side).
              const s = inner, r = s * 0.22;
              const aTile = cover(rrect(fx, fy, pad, pad, pad + s, pad + s, r), 1);
              c = [0, 1, 2].map((k) => tileC[k] * (1 - aArt) + c[k] * aArt);
              a = aTile;
            }
            aSum += a;
            for (let k = 0; k < 3; k++) cSum[k] += c[k] * a;
          }
        }
        const i = (py * px + pxx) * 4;
        if (aSum > 0) for (let k = 0; k < 3; k++) out[i + k] = Math.round(cSum[k] / aSum);
        out[i + 3] = Math.round((aSum / (SS * SS)) * 255);
      }
    }
    return out;
  };
})();
