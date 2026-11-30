//! Where the "Check my drafts" chip sits on its text box. Shared by every
//! surface (the Chrome extension's content.js mirrors these numbers and
//! rules), so the chip lands and moves the same everywhere.
//!
//! All rects are top-left-origin (AX global or CSS viewport). A spot is a
//! corner of the box plus an inward offset from that corner, so it carries
//! over to a box of another size (a compose box that grows, the same app's
//! box on another day). Spots are remembered per app or site, never per
//! box: text boxes have no identity that lasts between visits.

use crate::Rect;

/// Chip height, and the gap kept from the box's edges.
pub const CHIP_H: f64 = 20.0;
pub const INSET: f64 = 6.0;
/// Boxes shorter than this get the chip just below them, not inside.
pub const INSIDE_MIN_H: f64 = 44.0;
/// A drop this close to the default spot (or to an edge's inset) snaps to it.
pub const SNAP: f64 = 10.0;
/// How far a caret's rect is padded before it counts as under the chip.
const CARET_PAD: f64 = 4.0;

/// A corner of the text box and the chip's offset in from it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChipSpot {
    /// Measured from the box's right edge (else its left).
    pub right: bool,
    /// Measured from the box's bottom edge (else its top).
    pub bottom: bool,
    /// From that side edge to the chip's near side, inward positive.
    pub dx: f64,
    /// From that top or bottom edge to the chip's near side, inward positive.
    pub dy: f64,
}

/// The spot a chip takes when none was chosen: the bottom-right corner,
/// inside the box, or just below a box too short to hold it.
pub fn default_spot(bx: Rect) -> ChipSpot {
    if bx.h >= INSIDE_MIN_H {
        ChipSpot { right: true, bottom: true, dx: INSET, dy: INSET }
    } else {
        ChipSpot { right: true, bottom: true, dx: 0.0, dy: -(CHIP_H + 4.0) }
    }
}

fn origin(bx: Rect, w: f64, s: ChipSpot) -> (f64, f64) {
    let x = if s.right { bx.max_x() - s.dx - w } else { bx.x + s.dx };
    let y = if s.bottom { bx.max_y() - s.dy - CHIP_H } else { bx.y + s.dy };
    // A spot chosen on a bigger box stays on or beside this one.
    let x = x.clamp(bx.x - w - INSET, (bx.max_x() + INSET).max(bx.x - w - INSET));
    let y = y.clamp(bx.y - CHIP_H - INSET, (bx.max_y() + INSET).max(bx.y - CHIP_H - INSET));
    (x, y)
}

fn covers(x: f64, y: f64, w: f64, caret: Rect) -> bool {
    let c = Rect::new(
        caret.x - CARET_PAD,
        caret.y - CARET_PAD,
        caret.w.max(1.0) + 2.0 * CARET_PAD,
        caret.h.max(1.0) + 2.0 * CARET_PAD,
    );
    Rect::new(x, y, w, CHIP_H).intersects(&c)
}

/// Top-left of a `w`-wide chip on box `bx`: at `spot` (or the default),
/// moved to the other corner of the same side when the caret is under it,
/// so the chip never sits on the words being typed.
pub fn place(bx: Rect, w: f64, spot: Option<ChipSpot>, caret: Option<Rect>) -> (f64, f64) {
    let s = spot.unwrap_or_else(|| default_spot(bx));
    let at = origin(bx, w, s);
    let Some(c) = caret else { return at };
    if !covers(at.0, at.1, w, c) {
        return at;
    }
    // Top and bottom swap first (the caret sits on a line; the other end of
    // the box is the far side of the text), then left and right.
    for alt in [
        ChipSpot { bottom: !s.bottom, ..s },
        ChipSpot { right: !s.right, ..s },
        ChipSpot { right: !s.right, bottom: !s.bottom, ..s },
    ] {
        let p = origin(bx, w, alt);
        if !covers(p.0, p.1, w, c) {
            return p;
        }
    }
    at
}

/// The spot a chip dropped at `chip` (its rect after a drag) stands for on
/// box `bx`, measured from the box's nearest corner. `None` when it was
/// dropped back on the default spot, which forgets the app's choice.
pub fn spot_from_drop(bx: Rect, chip: Rect) -> Option<ChipSpot> {
    let cx = chip.x + chip.w / 2.0;
    let cy = chip.y + chip.h / 2.0;
    let right = cx > bx.x + bx.w / 2.0;
    let bottom = cy > bx.y + bx.h / 2.0;
    let mut dx = if right { bx.max_x() - chip.max_x() } else { chip.x - bx.x };
    let mut dy = if bottom { bx.max_y() - chip.max_y() } else { chip.y - bx.y };
    let d = default_spot(bx);
    if right == d.right
        && bottom == d.bottom
        && (dx - d.dx).abs() <= SNAP
        && (dy - d.dy).abs() <= SNAP
    {
        return None;
    }
    if (dx - INSET).abs() <= SNAP {
        dx = INSET;
    }
    if (dy - INSET).abs() <= SNAP {
        dy = INSET;
    }
    let r = |v: f64| (v * 10.0).round() / 10.0;
    Some(ChipSpot { right, bottom, dx: r(dx), dy: r(dy) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: Rect = Rect::new(100.0, 100.0, 400.0, 200.0);

    #[test]
    fn default_is_bottom_right_inside() {
        let (x, y) = place(BOX, 30.0, None, None);
        assert_eq!((x, y), (500.0 - 6.0 - 30.0, 300.0 - 6.0 - CHIP_H));
    }

    #[test]
    fn short_box_gets_the_chip_below() {
        let b = Rect::new(100.0, 100.0, 400.0, 30.0);
        let (x, y) = place(b, 30.0, None, None);
        assert_eq!((x, y), (470.0, 134.0));
    }

    #[test]
    fn caret_under_the_chip_moves_it_to_the_top() {
        let caret = Rect::new(480.0, 280.0, 1.0, 16.0);
        let (x, y) = place(BOX, 30.0, None, Some(caret));
        assert_eq!((x, y), (464.0, 106.0));
        // A caret elsewhere leaves it be.
        let (_, y) = place(BOX, 30.0, None, Some(Rect::new(120.0, 280.0, 1.0, 16.0)));
        assert_eq!(y, 274.0);
    }

    #[test]
    fn caret_in_both_right_corners_moves_it_left() {
        // A box one chip tall plus a bit: the caret's line covers both.
        let b = Rect::new(100.0, 100.0, 400.0, 46.0);
        let caret = Rect::new(480.0, 104.0, 1.0, 38.0);
        let (x, _) = place(b, 30.0, None, Some(caret));
        assert_eq!(x, 106.0);
    }

    #[test]
    fn drop_round_trips_and_snaps() {
        // Dropped top-left, 40 in from the left edge.
        let chip = Rect::new(140.0, 106.0, 30.0, CHIP_H);
        let s = spot_from_drop(BOX, chip).unwrap();
        assert_eq!(s, ChipSpot { right: false, bottom: false, dx: 40.0, dy: INSET });
        assert_eq!(place(BOX, 30.0, Some(s), None), (140.0, 106.0));
        // Carries over to a smaller box by its corner.
        let small = Rect::new(0.0, 0.0, 200.0, 60.0);
        assert_eq!(place(small, 30.0, Some(s), None), (40.0, 6.0));
        // Near the default: forgotten.
        let near = Rect::new(500.0 - 36.0 - 4.0, 300.0 - 26.0 + 3.0, 30.0, CHIP_H);
        assert_eq!(spot_from_drop(BOX, near), None);
    }

    #[test]
    fn far_spot_stays_beside_a_smaller_box() {
        let s = ChipSpot { right: false, bottom: false, dx: 900.0, dy: 600.0 };
        let (x, y) = place(BOX, 30.0, Some(s), None);
        assert_eq!((x, y), (506.0, 306.0));
    }
}
