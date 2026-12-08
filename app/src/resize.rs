//! Resizing by the bezel: which part of the bezel is under the pointer, the
//! zoom a drag asks for, and where the window goes so the opposite side stays
//! put. The phone keeps its shape, so a drag only ever changes one number,
//! the zoom; the whole window is that zoom times the base layout.

use crate::layout::{chrome_size, on_picture, phone_base, Layout};

/// Smallest zoom: the phone stays at least as wide as the capsule.
pub const MIN_ZOOM: f32 = 0.8;
/// Room kept free around the window when it fills the screen (physical px).
pub const SCREEN_MARGIN: f32 = 8.0;

/// A resize direction: -1 left/top, +1 right/bottom, 0 that axis stays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dir(pub i8, pub i8);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zone {
    Resize(Dir),
    /// The top of the bezel between its corners: drags the window.
    Move,
}

/// What a press at client point (x, y) on the bezel does. None off the
/// bezel (the picture, the capsule, the nav pill).
pub fn zone(x: f32, y: f32, lay: &Layout) -> Option<Zone> {
    let (px, py, pw, ph, r) = lay.phone;
    let inside = x >= px - 1.0 && x <= px + pw + 1.0 && y >= py - 1.0 && y <= py + ph + 1.0;
    if !inside || on_picture(x, y, lay) {
        return None;
    }
    // Corners take the whole rounded part, so they are easy to grab.
    let sx = if x < px + r { -1 } else if x > px + pw - r { 1 } else { 0 };
    let sy = if y < py + r { -1 } else if y > py + ph - r { 1 } else { 0 };
    Some(match (sx, sy) {
        (0, -1) => Zone::Move,
        (sx, sy) => Zone::Resize(Dir(sx, sy)),
    })
}

/// Largest zoom whose window fits a work area of w x h physical px.
pub fn max_zoom(dpi: f32, area_w: f32, area_h: f32) -> f32 {
    let ((bw, bh), (cw, ch)) = (phone_base(), chrome_size());
    let fit = ((area_w - 2.0 * SCREEN_MARGIN - cw * dpi) / (bw * dpi)).min((area_h - 2.0 * SCREEN_MARGIN - ch * dpi) / (bh * dpi));
    fit.max(MIN_ZOOM)
}

/// Zoom for a drag of (dx, dy) physical px from `start` zoom. The pointer
/// axis that moved further (relative to the window's size) wins.
pub fn zoom_for_drag(start: f32, dir: Dir, dx: f32, dy: f32, dpi: f32, max: f32) -> f32 {
    let (bw, bh) = phone_base();
    let zw = dx * dir.0 as f32 / (bw * dpi);
    let zh = dy * dir.1 as f32 / (bh * dpi);
    let dz = if zw.abs() >= zh.abs() { zw } else { zh };
    (start + dz).clamp(MIN_ZOOM, max)
}

/// Window origin for a new size: the side opposite the dragged one stays;
/// an axis that is not dragged stays centred.
pub fn anchored_origin(start: (i32, i32, i32, i32), w: i32, h: i32, dir: Dir) -> (i32, i32) {
    let (l, t, r, b) = start;
    let x = match dir.0 {
        1 => l,
        -1 => r - w,
        _ => l + (r - l - w) / 2,
    };
    let y = match dir.1 {
        1 => t,
        -1 => b - h,
        _ => t + (b - t - h) / 2,
    };
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::layout;

    #[test]
    fn zones_on_the_bezel() {
        let lay = layout(1.0, 1.0);
        let (px, py, pw, ph, _) = lay.phone;
        assert_eq!(zone(px + 3.0, py + ph / 2.0, &lay), Some(Zone::Resize(Dir(-1, 0))));
        assert_eq!(zone(px + pw - 3.0, py + ph / 2.0, &lay), Some(Zone::Resize(Dir(1, 0))));
        assert_eq!(zone(px + pw / 2.0, py + ph - 3.0, &lay), Some(Zone::Resize(Dir(0, 1))));
        assert_eq!(zone(px + pw / 2.0, py + 3.0, &lay), Some(Zone::Move));
        assert_eq!(zone(px + 6.0, py + 6.0, &lay), Some(Zone::Resize(Dir(-1, -1))));
        assert_eq!(zone(px + pw - 6.0, py + ph - 6.0, &lay), Some(Zone::Resize(Dir(1, 1))));
        assert_eq!(zone(px + pw / 2.0, py + ph / 2.0, &lay), None, "the picture is not bezel");
        assert_eq!(zone(px + pw / 2.0, py - 20.0, &lay), None, "the capsule is not bezel");
    }

    #[test]
    fn drag_keeps_shape_and_limits() {
        let (bw, _) = phone_base();
        // Dragging the right edge out by a quarter of the window width.
        let z = zoom_for_drag(1.0, Dir(1, 0), bw / 4.0, 0.0, 1.0, 3.0);
        assert!((z - 1.25).abs() < 1e-4);
        // Pulling the left edge right shrinks it, never below the minimum.
        assert_eq!(zoom_for_drag(1.0, Dir(-1, 0), 1000.0, 0.0, 1.0, 3.0), MIN_ZOOM);
        assert_eq!(zoom_for_drag(1.0, Dir(1, 1), 5000.0, 5000.0, 1.0, 1.5), 1.5);
        // Every zoom gives the phone's shape.
        for z in [0.8f32, 0.93, 1.0, 1.37, 2.0] {
            let l = layout(1.25, z);
            let (_, _, w, h, _) = l.pic;
            assert!((w / h - crate::layout::ASPECT).abs() < 0.004, "zoom {z}: {w}x{h}");
            // The bars do not shrink or grow with the phone.
            assert_eq!(l.win_h as f32 - l.phone.3, ((48.0f32 * 1.25).round() * 2.0), "zoom {z}");
            assert!(l.win_w as f32 >= (crate::layout::CAPSULE_W * 1.25).round());
        }
    }

    #[test]
    fn opposite_side_stays() {
        let start = (100, 50, 488, 945);
        assert_eq!(anchored_origin(start, 300, 700, Dir(-1, -1)), (188, 245));
        assert_eq!(anchored_origin(start, 300, 700, Dir(1, 1)), (100, 50));
        assert_eq!(anchored_origin(start, 300, 700, Dir(1, 0)), (100, 50 + (895 - 700) / 2));
    }
}
