//! Menu bar / tray icon: a one-color silhouette of the Tells robot (antenna,
//! round head, a visor band cut across it with ear caps, and the camera-lens
//! eye). With nothing flagged it is one color: a template image on the Mac,
//! so macOS tints it for light and dark menu bars. While something is
//! flagged, the visor, ears and lens LED take the verdict's color, as the
//! marks do: full purple for Likely AI, a softer purple for Possibly AI.
//!
//! The shapes are the app icon's (packaging/icon/Tells.icon), simplified,
//! in the same 100-unit box, drawn with signed distances and 4x4 supersampling.

/// Mac canvas: 18pt at 2x.
pub const SIZE: u32 = 36;

/// Verdict colors: the model marks' purple (#6D3FC0, #B990F0 on dark).
/// Likely AI is the mark's own purple; Possibly AI steps back from the
/// bar's background (paler on a light bar, dimmer on a dark one), so the
/// two read apart at 18pt and Likely always stands out more.
pub const LIKELY_ON_LIGHT: [u8; 3] = [0x6D, 0x3F, 0xC0];
pub const POSSIBLY_ON_LIGHT: [u8; 3] = [0xB0, 0x94, 0xE2];
pub const LIKELY_ON_DARK: [u8; 3] = [0xB9, 0x90, 0xF0];
pub const POSSIBLY_ON_DARK: [u8; 3] = [0x7C, 0x63, 0xA6];

/// The color the robot shows for a flagged window's verdict, on a light
/// or dark menu bar / taskbar.
pub fn verdict_color(v: slop_platform::Verdict, dark: bool) -> [u8; 3] {
    match (v == slop_platform::Verdict::Ai, dark) {
        (true, false) => LIKELY_ON_LIGHT,
        (false, false) => POSSIBLY_ON_LIGHT,
        (true, true) => LIKELY_ON_DARK,
        (false, true) => POSSIBLY_ON_DARK,
    }
}

/// The part of the 100-unit box the icon is drawn from (square).
const BOX_X: f64 = 8.0;
const BOX_Y: f64 = 4.0;
const BOX_SIDE: f64 = 84.0;

const LENS_R: f64 = 13.5;
const LENS_GAP: f64 = 3.5;
const PUPIL_R: f64 = 5.0;

/// Template image for the Mac menu bar: black shapes on transparent.
#[cfg_attr(windows, allow(dead_code))]
pub fn rgba() -> Vec<u8> {
    rgba_colored(SIZE, [0, 0, 0], None)
}

/// The icon at `px` x `px` pixels in `ink`, with the visor, ears and lens
/// LED in `visor` when given.
pub fn rgba_colored(px: u32, ink: [u8; 3], visor: Option<[u8; 3]>) -> Vec<u8> {
    const SS: usize = 4;
    let n = px as usize;
    let step = BOX_SIDE / (n * SS) as f64;
    // Distances are in box units; a pixel is BOX_SIDE / px of them.
    let pix = BOX_SIDE / px as f64;
    let mut out = vec![0u8; n * n * 4];
    for py in 0..n {
        for pxx in 0..n {
            let (mut a_sum, mut c_sum) = (0.0, [0.0f64; 3]);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = BOX_X + ((pxx * SS + sx) as f64 + 0.5) * step;
                    let y = BOX_Y + ((py * SS + sy) as f64 + 0.5) * step;
                    let (d, band) = robot(x, y);
                    let a_ink = cover(d, pix);
                    let a_band = if visor.is_some() {
                        cover(band, pix)
                    } else {
                        0.0
                    };
                    let a = a_ink.max(a_band);
                    let c = match visor {
                        Some(v) => mix(ink, v, a_band),
                        None => ink.map(f64::from),
                    };
                    a_sum += a;
                    for k in 0..3 {
                        c_sum[k] += c[k] * a;
                    }
                }
            }
            let i = (py * n + pxx) * 4;
            let a = a_sum / (SS * SS) as f64;
            if a_sum > 0.0 {
                for k in 0..3 {
                    out[i + k] = (c_sum[k] / a_sum).round().clamp(0.0, 255.0) as u8;
                }
            }
            out[i + 3] = (a * 255.0).round() as u8;
        }
    }
    out
}

/// How strongly the paused robot's body is drawn; the pause bars are solid.
const PAUSED_BODY: f64 = 0.4;

/// The paused robot at `px` x `px` pixels in `ink`: the body dimmed, and
/// two solid pause bars where the lens is.
pub fn rgba_paused(px: u32, ink: [u8; 3]) -> Vec<u8> {
    const SS: usize = 4;
    let n = px as usize;
    let step = BOX_SIDE / (n * SS) as f64;
    let pix = BOX_SIDE / px as f64;
    let mut out = vec![0u8; n * n * 4];
    for py in 0..n {
        for pxx in 0..n {
            let mut a_sum = 0.0;
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = BOX_X + ((pxx * SS + sx) as f64 + 0.5) * step;
                    let y = BOX_Y + ((py * SS + sy) as f64 + 0.5) * step;
                    let (body, bars) = paused_robot(x, y);
                    a_sum += (cover(body, pix) * PAUSED_BODY).max(cover(bars, pix));
                }
            }
            let i = (py * n + pxx) * 4;
            out[i..i + 3].copy_from_slice(&ink);
            out[i + 3] = (a_sum / (SS * SS) as f64 * 255.0).round() as u8;
        }
    }
    out
}

/// Template image of the paused robot for the Mac menu bar.
#[cfg_attr(windows, allow(dead_code))]
pub fn rgba_paused_template() -> Vec<u8> {
    rgba_paused(SIZE, [0, 0, 0])
}

/// Signed distances to the paused robot's body (lens taken out) and to
/// its pause bars.
fn paused_robot(x: f64, y: f64) -> (f64, f64) {
    let (ink, _) = robot(x, y);
    let around_lens = circle(x, y, 50.0, 54.0, LENS_R + LENS_GAP);
    let body = sub(ink, around_lens);
    let bars = rrect(x, y, 39.0, 42.0, 47.0, 66.0, 1.5).min(rrect(x, y, 53.0, 42.0, 61.0, 66.0, 1.5));
    (body, bars)
}

fn cover(d: f64, pix: f64) -> f64 {
    (0.5 - d / pix).clamp(0.0, 1.0)
}

fn mix(a: [u8; 3], b: [u8; 3], t: f64) -> [f64; 3] {
    [0, 1, 2].map(|k| a[k] as f64 * (1.0 - t) + b[k] as f64 * t)
}

/// Signed distances (negative inside) to the ink silhouette and to the
/// visor, ears and lens LED that take the verdict color.
fn robot(x: f64, y: f64) -> (f64, f64) {
    let head = rrect(x, y, 18.0, 28.0, 82.0, 83.0, 18.0);
    let stem = rrect(x, y, 47.0, 15.0, 53.0, 30.0, 3.0);
    let ball = circle(x, y, 50.0, 12.0, 6.5);
    let ears =
        rrect(x, y, 9.0, 45.0, 25.0, 63.0, 4.0).min(rrect(x, y, 75.0, 45.0, 91.0, 63.0, 4.0));
    let visor = rrect(x, y, 18.0, 46.0, 82.0, 62.0, 0.0);
    let around_lens = circle(x, y, 50.0, 54.0, LENS_R + LENS_GAP);
    let lens = sub(
        circle(x, y, 50.0, 54.0, LENS_R),
        circle(x, y, 50.0, 54.0, PUPIL_R),
    );

    let body = head.min(stem).min(ball).min(ears);
    let ink = sub(sub(body, visor), around_lens).min(lens);
    let led = circle(x, y, 50.0, 54.0, PUPIL_R);
    let band = sub(visor.min(ears), around_lens).min(led);
    (ink, band)
}

fn sub(a: f64, b: f64) -> f64 {
    a.max(-b)
}

fn circle(x: f64, y: f64, cx: f64, cy: f64, r: f64) -> f64 {
    ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r
}

fn rrect(x: f64, y: f64, x0: f64, y0: f64, x1: f64, y1: f64, r: f64) -> f64 {
    let qx = (x - (x0 + x1) / 2.0).abs() - ((x1 - x0) / 2.0 - r);
    let qy = (y - (y0 + y1) / 2.0).abs() - ((y1 - y0) / 2.0 - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(img: &[u8], px: u32, x: u32, y: u32) -> u8 {
        img[((y * px + x) * 4 + 3) as usize]
    }

    #[test]
    fn template_has_head_lens_and_cutouts() {
        let img = rgba();
        assert_eq!(img.len(), (SIZE * SIZE * 4) as usize);
        // Box unit u maps to pixel (u - BOX_X) * SIZE / BOX_SIDE.
        let p = |u: f64, o: f64| ((u - o) * SIZE as f64 / BOX_SIDE) as u32;
        assert_eq!(
            alpha(&img, SIZE, p(50.0, BOX_X), p(54.0, BOX_Y)),
            0,
            "pupil is a hole"
        );
        assert!(
            alpha(&img, SIZE, p(50.0, BOX_X), p(45.0, BOX_Y)) > 200,
            "lens ring"
        );
        assert_eq!(
            alpha(&img, SIZE, p(22.0, BOX_X), p(54.0, BOX_Y)),
            0,
            "visor is cut out"
        );
        assert!(
            alpha(&img, SIZE, p(12.0, BOX_X), p(54.0, BOX_Y)) > 200,
            "ear"
        );
        assert!(
            alpha(&img, SIZE, p(30.0, BOX_X), p(75.0, BOX_Y)) > 200,
            "head"
        );
        assert!(
            alpha(&img, SIZE, p(50.0, BOX_X), p(12.0, BOX_Y)) > 200,
            "antenna"
        );
        assert_eq!(alpha(&img, SIZE, 0, 0), 0);
    }

    #[test]
    fn paused_robot_is_dim_with_solid_bars() {
        let img = rgba_paused_template();
        let p = |u: f64, o: f64| ((u - o) * SIZE as f64 / BOX_SIDE) as u32;
        assert_eq!(alpha(&img, SIZE, p(43.5, BOX_X), p(54.0, BOX_Y)), 255, "left bar");
        assert_eq!(alpha(&img, SIZE, p(56.5, BOX_X), p(54.0, BOX_Y)), 255, "right bar");
        assert!(alpha(&img, SIZE, p(50.0, BOX_X), p(54.0, BOX_Y)) < 20, "gap between bars");
        let head = alpha(&img, SIZE, p(30.0, BOX_X), p(75.0, BOX_Y));
        assert!((90..115).contains(&head), "dimmed head {head}");
    }

    #[test]
    fn colored_visor_fills_the_cutout() {
        let px = 32;
        let c = LIKELY_ON_LIGHT;
        let img = rgba_colored(px, [24, 24, 24], Some(c));
        let p = |u: f64, o: f64| ((u - o) * px as f64 / BOX_SIDE) as u32;
        let i = ((p(54.0, BOX_Y) * px + p(22.0, BOX_X)) * 4) as usize;
        assert_eq!(&img[i..i + 4], &[c[0], c[1], c[2], 255]);
        let led = ((p(54.0, BOX_Y) * px + p(50.0, BOX_X)) * 4) as usize;
        assert_eq!(&img[led..led + 4], &[c[0], c[1], c[2], 255], "lens LED lit");
    }
}
