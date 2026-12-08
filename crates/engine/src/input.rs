//! Turning UI requests into HID events.

use std::time::Duration;

use idevice::{
    core_device::hid::{
        ButtonState, IndigoHidClient, UniversalHidServiceClient, TOUCHSCREEN_STATE_CONTACT,
        TOUCHSCREEN_STATE_RELEASE,
    },
    IdeviceError, ReadWrite,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// A real Home press (consumer usage 0x40). No gesture, so nothing scrolls first.
    Home,
    /// Side button: lock or wake.
    Lock,
    VolumeUp,
    VolumeDown,
    Mute,
    Siri,
}

impl Button {
    /// (usage page, usage, hold time in ms), as used by idevice's hid tool.
    fn usage(self) -> (u64, u64, u64) {
        match self {
            Button::Home => (0x0C, 0x40, 40),
            Button::Lock => (0x0C, 0x30, 200),
            Button::VolumeUp => (0x0C, 0xE9, 50),
            Button::VolumeDown => (0x0C, 0xEA, 50),
            Button::Mute => (0x0C, 0xE2, 80),
            Button::Siri => (0x0C, 0xCF, 1200),
        }
    }
}

/// Direction the finger moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDir {
    /// Finger moves right to left: next page.
    Left,
    /// Finger moves left to right: previous page.
    Right,
}

impl SwipeDir {
    /// Start and end x (normalised). The two directions are mirror images.
    pub fn x_path(self) -> (f32, f32) {
        match self {
            SwipeDir::Left => (0.80, 0.20),
            SwipeDir::Right => (0.20, 0.80),
        }
    }
}

pub fn to_u16(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

pub type Indigo = IndigoHidClient<Box<dyn ReadWrite>>;
pub type Touch = UniversalHidServiceClient<Box<dyn ReadWrite>>;

pub async fn touch(t: &mut Touch, phase: TouchPhase, x: f32, y: f32) -> Result<(), IdeviceError> {
    let state = if phase == TouchPhase::Up { TOUCHSCREEN_STATE_RELEASE } else { TOUCHSCREEN_STATE_CONTACT };
    t.send_touchscreen(state, to_u16(x), to_u16(y), None).await
}

pub async fn button(i: &mut Indigo, b: Button) -> Result<(), IdeviceError> {
    let (page, usage, hold) = b.usage();
    i.send_button(page, usage, ButtonState::Down).await?;
    tokio::time::sleep(Duration::from_millis(hold)).await;
    i.send_button(page, usage, ButtonState::Up).await
}

/// Two Home presses close together open the app switcher.
pub async fn app_switcher(i: &mut Indigo) -> Result<(), IdeviceError> {
    button(i, Button::Home).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    button(i, Button::Home).await
}

/// A finger that stays on the screen while the mouse wheel turns, so every
/// wheel step moves the content at once. The session lifts it once the wheel
/// has been still for a moment; by then it has not moved for a while, so iOS
/// sees no release speed and the content does not fling.
#[derive(Default)]
pub struct WheelFinger {
    pos: Option<(f32, f32)>,
    last: Option<std::time::Instant>,
    touchpad: bool,
}

impl WheelFinger {
    pub fn active(&self) -> bool {
        self.pos.is_some()
    }

    /// How long the wheel may rest before the finger is lifted.
    pub fn lift_after(&self) -> Duration {
        Duration::from_millis(if self.touchpad { 100 } else { 150 })
    }

    /// Time since the last wheel step.
    pub fn idle(&self) -> Duration {
        self.last.map(|t| t.elapsed()).unwrap_or_default()
    }

    /// Move by (dx, dy) from where the finger is, putting it down at (x, y)
    /// first. At an edge the finger just stops, like a real one: lifting and
    /// putting it down again quickly reads as a tap (or a double tap) to iOS.
    pub async fn step(&mut self, t: &mut Touch, x: f32, y: f32, dx: f32, dy: f32, touchpad: bool) -> Result<(), IdeviceError> {
        const LO: f32 = 0.06;
        const HI: f32 = 0.94;
        let (fx, fy) = match self.pos {
            Some(p) => p,
            None => {
                self.touchpad = touchpad;
                // A touchpad swipe starts on the far side from where it is
                // heading, so it can travel most of the screen (a page turn).
                let far = |d: f32, v: f32, lo: f32, hi: f32| if !touchpad || d == 0.0 { v.clamp(0.1, 0.9) } else if d < 0.0 { hi } else { lo };
                let p = (far(dx, x, 0.15, 0.85), far(dy, y, 0.2, 0.8));
                touch(t, TouchPhase::Down, p.0, p.1).await?;
                self.pos = Some(p);
                p
            }
        };
        let (ex, ey) = ((fx + dx).clamp(LO, HI), (fy + dy).clamp(LO, HI));
        self.last = Some(std::time::Instant::now());
        if (ex, ey) == (fx, fy) {
            return Ok(());
        }
        // Big steps (a mouse notch) in a few samples, touchpad crumbs in one.
        let steps = ((dx.abs().max(dy.abs()) / 0.03).ceil() as u32).clamp(1, 4);
        for k in 1..=steps {
            let f = k as f32 / steps as f32;
            touch(t, TouchPhase::Move, fx + (ex - fx) * f, fy + (ey - fy) * f).await?;
            if k < steps {
                tokio::time::sleep(Duration::from_millis(6)).await;
            }
        }
        self.pos = Some((ex, ey));
        self.last = Some(std::time::Instant::now());
        Ok(())
    }

    /// Lift the finger (if it is down). With `fling` false it first repeats
    /// its position so the release has no speed; with `fling` true it lifts
    /// at once and keeps the speed of its last moves.
    pub async fn lift(&mut self, t: &mut Touch, fling: bool) -> Result<(), IdeviceError> {
        match self.pos.take() {
            Some((x, y)) => {
                if !fling {
                    touch(t, TouchPhase::Move, x, y).await?;
                }
                touch(t, TouchPhase::Up, x, y).await
            }
            None => Ok(()),
        }
    }
}

/// Volume down 16 times: from any level to 0 (iOS has 16 steps).
pub async fn volume_to_zero(i: &mut Indigo) -> Result<(), IdeviceError> {
    for _ in 0..16 {
        button(i, Button::VolumeDown).await?;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    Ok(())
}

/// A quick horizontal drag across the vertical middle of the screen:
/// 9 samples over about 90 ms. (It was 270 ms, which felt slow.)
pub async fn swipe(t: &mut Touch, dir: SwipeDir) -> Result<(), IdeviceError> {
    let (x1, x2) = dir.x_path();
    let y = 0.5;
    const STEPS: u32 = 9;
    for i in 0..=STEPS {
        let k = i as f32 / STEPS as f32;
        touch(t, TouchPhase::Move, x1 + (x2 - x1) * k, y).await?;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    touch(t, TouchPhase::Up, x2, y).await
}

const KEY_LEFT_SHIFT: u64 = 0xE1;
const KEY_SPACE: u64 = 0x2C;
const KEY_ENTER: u64 = 0x28;

/// Wake the phone and type the passcode. Based on upstream's sequence, minus
/// its "Face ID bypass" tap (on an iPhone 13 it lands on the keypad) and minus
/// the swipe up: a swipe that does not start exactly at the bottom edge
/// scrolls the Lock Screen notifications instead, and a keyboard key brings
/// up the passcode screen by itself.
pub async fn unlock(i: &mut Indigo, _t: &mut Touch, pin: &str) -> Result<(), IdeviceError> {
    let digits: Vec<char> = pin.chars().filter(|c| c.is_ascii_digit()).take(32).collect();
    // 1. Wake the screen.
    // Over Wi-Fi each step reaches the iPhone later, so the waits are
    // generous: a key sent before the passcode screen is up is lost.
    // From a dark screen the first press only wakes it (keys sent while
    // Face ID looks are lost); the user found a second press then unlocks.
    // So wake, let Face ID give up, and run the sequence that works on a lit
    // Lock Screen.
    // Proven on the phone over Wi-Fi (2026-12-08). A faster try (one Home,
    // 1100 / 600 ms waits, digits 30/60) failed: do not shorten blindly.
    button(i, Button::Home).await?;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    button(i, Button::Home).await?;
    tokio::time::sleep(Duration::from_millis(800)).await;
    if digits.is_empty() {
        return Ok(());
    }
    // 2. A keyboard key opens the passcode screen (Space is ignored by the keypad).
    i.send_keyboard(KEY_SPACE, ButtonState::Down).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    i.send_keyboard(KEY_SPACE, ButtonState::Up).await?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    // 3. Digits: 40 ms down, 90 ms gap, so Wi-Fi jitter cannot merge two.
    for c in &digits {
        let (usage, _) = ascii_to_usage(*c).expect("digit");
        i.send_keyboard(usage, ButtonState::Down).await?;
        tokio::time::sleep(Duration::from_millis(40)).await;
        i.send_keyboard(usage, ButtonState::Up).await?;
        tokio::time::sleep(Duration::from_millis(90)).await;
    }
    // 4- and 6-digit codes submit themselves; longer ones need Enter.
    if !matches!(digits.len(), 4 | 6) {
        i.send_keyboard(KEY_ENTER, ButtonState::Down).await?;
        i.send_keyboard(KEY_ENTER, ButtonState::Up).await?;
    }
    Ok(())
}

pub async fn key(i: &mut Indigo, usage: u64, shift: bool) -> Result<(), IdeviceError> {
    if shift {
        i.send_keyboard(KEY_LEFT_SHIFT, ButtonState::Down).await?;
    }
    i.send_keyboard(usage, ButtonState::Down).await?;
    i.send_keyboard(usage, ButtonState::Up).await?;
    if shift {
        i.send_keyboard(KEY_LEFT_SHIFT, ButtonState::Up).await?;
    }
    // A small gap so iOS registers separate keystrokes.
    tokio::time::sleep(Duration::from_millis(12)).await;
    Ok(())
}

/// HID keyboard usage and Shift for an ASCII character (US layout).
pub fn ascii_to_usage(c: char) -> Option<(u64, bool)> {
    Some(match c {
        'a'..='z' => (0x04 + (c as u64 - 'a' as u64), false),
        'A'..='Z' => (0x04 + (c as u64 - 'A' as u64), true),
        '1'..='9' => (0x1E + (c as u64 - '1' as u64), false),
        '0' => (0x27, false),
        '\n' => (0x28, false),
        '\t' => (0x2B, false),
        ' ' => (0x2C, false),
        '!' => (0x1E, true),
        '@' => (0x1F, true),
        '#' => (0x20, true),
        '$' => (0x21, true),
        '%' => (0x22, true),
        '^' => (0x23, true),
        '&' => (0x24, true),
        '*' => (0x25, true),
        '(' => (0x26, true),
        ')' => (0x27, true),
        '-' => (0x2D, false),
        '_' => (0x2D, true),
        '=' => (0x2E, false),
        '+' => (0x2E, true),
        '[' => (0x2F, false),
        '{' => (0x2F, true),
        ']' => (0x30, false),
        '}' => (0x30, true),
        '\\' => (0x31, false),
        '|' => (0x31, true),
        ';' => (0x33, false),
        ':' => (0x33, true),
        '\'' => (0x34, false),
        '"' => (0x34, true),
        '`' => (0x35, false),
        '~' => (0x35, true),
        ',' => (0x36, false),
        '<' => (0x36, true),
        '.' => (0x37, false),
        '>' => (0x37, true),
        '/' => (0x38, false),
        '?' => (0x38, true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swipe_directions_are_opposite() {
        let (l1, l2) = SwipeDir::Left.x_path();
        let (r1, r2) = SwipeDir::Right.x_path();
        assert!(l1 > l2, "left swipe moves the finger leftwards");
        assert!(r1 < r2, "right swipe moves the finger rightwards");
        assert_eq!((l1, l2), (r2, r1));
    }

    #[test]
    fn home_is_a_button_not_a_gesture() {
        assert_eq!(Button::Home.usage().1, 0x40);
    }

    #[test]
    fn coordinates_clamp() {
        assert_eq!(to_u16(-1.0), 0);
        assert_eq!(to_u16(0.5), 32768);
        assert_eq!(to_u16(2.0), 65535);
    }

    #[test]
    fn ascii_map() {
        assert_eq!(ascii_to_usage('a'), Some((0x04, false)));
        assert_eq!(ascii_to_usage('A'), Some((0x04, true)));
        assert_eq!(ascii_to_usage('0'), Some((0x27, false)));
        assert_eq!(ascii_to_usage('é'), None);
    }
}
