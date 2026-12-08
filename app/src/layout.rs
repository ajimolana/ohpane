//! Window geometry, in logical px from docs/design-reference/window_shape.py,
//! scaled to physical px.

pub const PIC_W: f32 = 360.0;
pub const ASPECT: f32 = 1170.0 / 2532.0; // iPhone 13
pub const BEZEL: f32 = 10.0;
pub const SIDE: f32 = 4.0;
pub const CAPSULE_ZONE: f32 = 48.0;
pub const NAV_ZONE: f32 = 48.0;
/// Six 30 px buttons, one divider, 8 px gaps and padding (same as the nav pill).
pub const CAPSULE_W: f32 = 245.0;
pub const NAV_W: f32 = 160.0;

/// x, y, w, h, corner radius (physical px).
pub type RRect = (f32, f32, f32, f32, f32);

#[derive(Clone, Copy)]
pub struct Layout {
    /// Physical px per logical px for the bars and the overlay (the DPI only).
    pub scale: f32,
    pub win_w: i32,
    pub win_h: i32,
    pub phone: RRect,
    pub pic: RRect,
}

pub fn pic_h() -> f32 {
    (PIC_W / ASPECT).round()
}

/// The phone (bezel included) in logical px at zoom 1: the part that grows
/// and shrinks. The capsule and nav pill strips keep their size.
pub fn phone_base() -> (f32, f32) {
    (PIC_W + 2.0 * BEZEL, pic_h() + 2.0 * BEZEL)
}

/// The fixed part of the window around the phone, in logical px.
pub fn chrome_size() -> (f32, f32) {
    (2.0 * SIDE, CAPSULE_ZONE + NAV_ZONE)
}

/// Geometry for a monitor scale `dpi` (physical px per logical px) and the
/// user's `zoom`. Only the phone follows the zoom; the capsule and the nav
/// pill stay at their actual size so they are always easy to hit. The
/// picture sits on whole pixels so the video is never resampled by the
/// compositor; every other edge follows from it.
pub fn layout(dpi: f32, zoom: f32) -> Layout {
    let z = |v: f32| (v * dpi * zoom).round();
    let d = |v: f32| (v * dpi).round();
    let (pw, ph) = (z(PIC_W), (z(PIC_W) / ASPECT).round());
    let bezel = z(BEZEL);
    let phone_w = pw + 2.0 * bezel;
    // Never narrower than the capsule.
    let win_w = (phone_w + 2.0 * d(SIDE)).max(d(CAPSULE_W) + 2.0 * d(SIDE));
    let side = ((win_w - phone_w) / 2.0).round();
    let r = pw * 0.1214;
    let (px0, py0) = (side + bezel, d(CAPSULE_ZONE) + bezel);
    Layout {
        scale: dpi,
        win_w: win_w as i32,
        win_h: (py0 + ph + bezel + d(NAV_ZONE)) as i32,
        phone: (side, py0 - bezel, phone_w, ph + 2.0 * bezel, r + bezel),
        pic: (px0, py0, pw, ph, r),
    }
}

/// Coverage of a rounded rectangle at pixel centre (px, py), antialiased over 1 px.
pub fn rrect_cov(px: f32, py: f32, r: RRect) -> f32 {
    let (x, y, w, h, rad) = r;
    let cx = (px - (x + w / 2.0)).abs() - (w / 2.0 - rad);
    let cy = (py - (y + h / 2.0)).abs() - (h / 2.0 - rad);
    let outside = (cx.max(0.0).powi(2) + cy.max(0.0).powi(2)).sqrt() + cx.max(cy).min(0.0) - rad;
    (0.5 - outside).clamp(0.0, 1.0)
}

/// Whether a physical point lies on the picture (inside its rounded corners).
pub fn on_picture(x: f32, y: f32, lay: &Layout) -> bool {
    rrect_cov(x, y, lay.pic) > 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_hit_respects_corners() {
        let lay = layout(1.0, 1.0);
        let (x, y, w, h, _) = lay.pic;
        assert!(on_picture(x + w / 2.0, y + h / 2.0, &lay));
        assert!(!on_picture(x + 1.0, y + 1.0, &lay), "the corner outside the curve is bezel");
        assert!(!on_picture(x - 3.0, y + h / 2.0, &lay));
    }
}
