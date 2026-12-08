//! The notch or Dynamic Island per iPhone model, ported from
//! docs/design-reference/device_profiles.py (sizes in points).

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CutoutKind {
    /// Flush with the top edge, rounded bottom corners.
    Notch,
    /// A floating pill.
    Island,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cutout {
    pub kind: CutoutKind,
    pub w_pt: f32,
    pub h_pt: f32,
    /// Gap above the cut-out (the island floats; the notch has none).
    pub top_pt: f32,
}

const NOTCH_12: Cutout = Cutout { kind: CutoutKind::Notch, w_pt: 210.0, h_pt: 30.0, top_pt: 0.0 };
const NOTCH_13: Cutout = Cutout { kind: CutoutKind::Notch, w_pt: 162.0, h_pt: 32.0, top_pt: 0.0 };
const ISLAND: Cutout = Cutout { kind: CutoutKind::Island, w_pt: 126.0, h_pt: 37.0, top_pt: 11.0 };
const ISLAND_16: Cutout = Cutout { kind: CutoutKind::Island, w_pt: 126.0, h_pt: 37.0, top_pt: 14.0 };

/// (product types, screen width in points, cut-out). Models without one
/// (SE) are simply absent.
const PROFILES: &[(&[&str], f32, Cutout)] = &[
    (&["iPhone13,1"], 375.0, NOTCH_12),
    (&["iPhone14,4"], 375.0, NOTCH_13),
    (&["iPhone13,2", "iPhone13,3"], 390.0, NOTCH_12),
    (&["iPhone14,5", "iPhone14,2", "iPhone14,7", "iPhone17,5"], 390.0, NOTCH_13),
    (&["iPhone13,4"], 428.0, NOTCH_12),
    (&["iPhone14,3", "iPhone14,8"], 428.0, NOTCH_13),
    (&["iPhone15,2", "iPhone15,4", "iPhone16,1", "iPhone17,3"], 393.0, ISLAND),
    (&["iPhone15,3", "iPhone15,5", "iPhone16,2", "iPhone17,4"], 430.0, ISLAND),
    (&["iPhone17,1", "iPhone18,3", "iPhone18,1"], 402.0, ISLAND_16),
    (&["iPhone17,2", "iPhone18,2"], 440.0, ISLAND_16),
];

/// (x, y, w, h, radius) in the picture's own units.
pub type CutoutRect = (f32, f32, f32, f32, f32);

/// Cut-out rectangle inside the picture, for a picture `pic_w` wide.
pub fn cutout_rect(product_type: &str, pic_w: f32) -> Option<(Cutout, CutoutRect)> {
    let (_, points_w, cut) = PROFILES.iter().find(|(types, ..)| types.contains(&product_type))?;
    let k = pic_w / points_w;
    let (w, h, gap) = ((cut.w_pt * k).round(), (cut.h_pt * k).round(), (cut.top_pt * k).round());
    let r = match cut.kind {
        CutoutKind::Island => (h / 2.0).floor(),
        CutoutKind::Notch => (h * 0.55).round(),
    };
    Some((*cut, ((pic_w - w) / 2.0, gap, w, h, r)))
}

/// Native screen size in pixels (portrait). The screen stream pads its
/// frames with black on the right and at the bottom (an iPhone 13 sends
/// 1184 x 2576 for its 1170 x 2532 screen); the picture shows only this much.
pub fn screen_pixels(product_type: &str) -> Option<(u32, u32)> {
    Some(match product_type {
        "iPhone13,1" | "iPhone14,4" => (1080, 2340),
        "iPhone13,2" | "iPhone13,3" | "iPhone14,5" | "iPhone14,2" | "iPhone14,7" | "iPhone17,5" => (1170, 2532),
        "iPhone13,4" | "iPhone14,3" | "iPhone14,8" => (1284, 2778),
        "iPhone15,2" | "iPhone15,4" | "iPhone16,1" | "iPhone17,3" => (1179, 2556),
        "iPhone15,3" | "iPhone15,5" | "iPhone16,2" | "iPhone17,4" => (1290, 2796),
        "iPhone17,1" | "iPhone18,1" | "iPhone18,3" => (1206, 2622),
        "iPhone17,2" | "iPhone18,2" => (1320, 2868),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iphone_13_screen_size() {
        assert_eq!(screen_pixels("iPhone14,5"), Some((1170, 2532)));
        assert_eq!(screen_pixels("iPhone99,1"), None);
    }

    #[test]
    fn iphone_13_has_its_notch() {
        let (cut, (x, y, w, h, _)) = cutout_rect("iPhone14,5", 390.0).unwrap();
        assert_eq!(cut.kind, CutoutKind::Notch);
        assert_eq!((x, y, w, h), (114.0, 0.0, 162.0, 32.0));
    }

    #[test]
    fn unknown_and_se_have_none() {
        assert!(cutout_rect("iPhone14,6", 390.0).is_none());
        assert!(cutout_rect("", 390.0).is_none());
    }
}
