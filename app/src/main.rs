//! ohpane: your iPhone in an iPhone-shaped window on Windows, with live
//! video, touch, keyboard, buttons, PC audio and PIN unlock.
//!
//! Threads: this one runs the window, DirectComposition and Slint; the decode
//! thread feeds the hardware decoder; the audio thread plays the sound; the
//! engine thread talks to the iPhone.
//!
//! `ohpane --selftest N` runs for N seconds and prints numbers only
//! (fps, CPU, memory). It never saves or reads back the picture.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod audio;
mod gfx;
mod layout;
mod profile;
mod resize;
mod secret;
mod ui;
mod video;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iphone_link_video::d3d11_context::{D3d11Nv12VramRing, LiveD3d11Gpu};
use phone_engine::{Button, Command, Commander, Engine, Secret, State, SwipeDir, TouchPhase, Transport};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::platform::Key;
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, SharedString};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use gfx::Gfx;
use layout::*;
use resize::{Dir, Zone};
use ui::Overlay;
use video::{DecodeThread, UiMsg, WM_APP_FRAME, WM_APP_MSG};

const WM_MOUSELEAVE: u32 = 0x02A3;
const INFINITE: u32 = u32::MAX;
/// Start a window drag outside any borrow of the app state.
const WM_APP_DRAG: u32 = WM_APP + 3;
/// The PIN prompt's Save button (handled outside Slint's callback).
const WM_APP_PIN: u32 = WM_APP + 4;
/// A volume button in the capsule (wParam 1 up, 0 down).
const WM_APP_VOLUME: u32 = WM_APP + 5;
/// The capsule's unlock button.
const WM_APP_UNLOCK: u32 = WM_APP + 6;
/// Settings: change the PIN (wParam 0), remove it (1), switch PC sound (2).
const WM_APP_SETTINGS: u32 = WM_APP + 7;
const VOLUME_SHOWN_FOR: Duration = Duration::from_millis(1500);
/// The unlock sequence takes about 3.7 s; the hint goes when the iPhone
/// reports it unlocked, or after this long at most.
const UNLOCKING_SHOWN_FOR: Duration = Duration::from_secs(7);
/// Mouse wheel: how far one notch drags, as a fraction of the screen height.
const SCROLL_PER_NOTCH: f32 = 0.09;
/// Touchpad: how far 120 wheel units drag. A two-finger swipe across a
/// laptop touchpad sends a few thousand units.
const TOUCHPAD_PER_120: f32 = 0.025;

/// Tells mouse-wheel notches from touchpad scrolling, and spots when the
/// touchpad's own coasting starts after the fingers leave it: a pause of
/// about 30 ms, then a jump in size, then steps that only shrink.
#[derive(Default)]
struct PadTrack {
    last: Option<Instant>,
    last_mag: f32,
    touchpad_until: Option<Instant>,
    coasting: bool,
    release_due: bool,
}

impl PadTrack {
    /// `None` when the step belongs to the touchpad's coasting and is dropped;
    /// otherwise whether it is a touchpad step and its scale per 120 units.
    fn classify(&mut self, raw: i16) -> Option<(bool, f32)> {
        self.classify_at(raw, Instant::now())
    }

    fn classify_at(&mut self, raw: i16, now: Instant) -> Option<(bool, f32)> {
        let mag = (raw as f32).abs();
        let gap = self.last.map(|t| now - t).unwrap_or(Duration::from_secs(1));
        // Wheel notches come in whole multiples of 120; touchpads do not.
        if raw % 120 != 0 {
            self.touchpad_until = Some(now + Duration::from_millis(400));
        }
        let touchpad = self.touchpad_until.is_some_and(|t| now < t);
        let prev = self.last_mag;
        self.last = Some(now);
        self.last_mag = mag;
        if !touchpad {
            self.coasting = false;
            return Some((false, SCROLL_PER_NOTCH));
        }
        if self.coasting {
            if gap < Duration::from_millis(60) && mag <= prev * 1.2 + 4.0 {
                return None;
            }
            self.coasting = false; // A new swipe.
        } else if gap >= Duration::from_millis(28) && gap < Duration::from_millis(100) && mag > prev * 1.5 {
            self.coasting = true;
            self.release_due = true;
            return None;
        }
        Some((true, TOUCHPAD_PER_120))
    }

    fn take_release(&mut self) -> bool {
        std::mem::take(&mut self.release_due)
    }
}

#[cfg(test)]
mod pad_tests {
    use super::*;

    /// A real horizontal two-finger swipe on the user's touchpad (ms, units):
    /// fingers on the pad, then Windows' own coasting after a 34 ms pause.
    const SWIPE: &[(u64, i16)] = &[
        (22847, -410), (22854, -154), (22861, -145), (22868, -146), (22875, -146), (22882, -141),
        (22889, -150), (22895, -141), (22903, -145), (22910, -141), (22916, -137),
        (22950, -534), (22964, -273), (22981, -282), (22996, -238), (23011, -234), (23027, -194),
        (23043, -190), (23058, -154), (23073, -141), (23089, -128), (23104, -93), (23120, -92),
        (23136, -75), (23152, -62), (23167, -53), (23183, -35), (23198, -31), (23214, -22),
        (23229, -18), (23245, -8), (23261, -5),
    ];

    #[test]
    fn touchpad_coasting_is_dropped_after_one_release() {
        let t0 = Instant::now();
        let mut pad = PadTrack::default();
        let mut kept = 0;
        let mut releases = 0;
        for &(ms, raw) in SWIPE {
            match pad.classify_at(raw, t0 + Duration::from_millis(ms - 22847)) {
                Some((touchpad, _)) => {
                    assert!(touchpad);
                    kept += 1;
                }
                None => releases += pad.take_release() as u32,
            }
        }
        assert_eq!(kept, 11, "only the steps with fingers on the pad drive the finger");
        assert_eq!(releases, 1);
    }

    #[test]
    fn wheel_notches_are_not_touchpad() {
        let t0 = Instant::now();
        let mut pad = PadTrack::default();
        for i in 0..5u64 {
            assert_eq!(pad.classify_at(-120, t0 + Duration::from_millis(i * 40)), Some((false, SCROLL_PER_NOTCH)));
        }
    }
}
const CAPSULE_HIDE_AFTER: Duration = Duration::from_millis(1500);
/// How far into the picture (logical px) the cursor still counts as "at the
/// top" and brings the capsule back.
const CAPSULE_REVEAL_BAND: f32 = 28.0;

/// A bezel drag in progress (screen px).
struct Resizing {
    dir: Dir,
    cursor: POINT,
    rect: (i32, i32, i32, i32),
    zoom: f32,
    max: f32,
}

/// Self-test of resizing: zoom steps to walk through, and how long each took.
#[derive(Default)]
struct ResizeTest {
    steps: Vec<f32>,
    ms: Vec<f32>,
    restore: f32,
}

// ---- Slint platform: one software window, driven by our own message loop ----
struct AppPlatform {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}
impl Platform for AppPlatform {
    fn create_window_adapter(&self) -> std::result::Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

#[derive(Default)]
struct SelfTest {
    until: Option<Instant>,
    engine_fps: Vec<u32>,
    decoded: Vec<u32>,
    presented: Vec<u32>,
    kbps: Vec<u32>,
    last_presented: u32,
    first_frame_at: Option<f32>,
    cpu_mark: Option<(Instant, f64)>,
}

struct App {
    hwnd: HWND,
    lay: Layout,
    gfx: Gfx,
    slint_win: Rc<MinimalSoftwareWindow>,
    ui: Overlay,
    ui_buf: Vec<PremultipliedRgbaColor>,
    capsule_shown: bool,
    tracking: bool,
    last_inside: Instant,
    cmd: Commander,
    rx: Receiver<UiMsg>,
    frame_posted: Arc<AtomicBool>,
    touching: bool,
    last_touch: (f32, f32),
    state: State,
    device_name: String,
    last_error: Option<String>,
    shown_frame: bool,
    started: Instant,
    pad: PadTrack,
    test: SelfTest,
    audio_on: Option<Arc<AtomicBool>>,
    /// Armed: the iPhone's volume goes to 0 at the first real sound.
    audio_armed: Option<Arc<AtomicBool>>,
    audio_stats: Option<Arc<audio::AudioStats>>,
    audio_volume: Option<Arc<std::sync::atomic::AtomicU32>>,
    volume_hide_at: Option<Instant>,
    /// While the unlock sequence runs: when to give up showing "Unlocking…".
    unlocking_until: Option<Instant>,
    /// Physical px per logical px of the monitor, and the user's size on top.
    dpi: f32,
    zoom: f32,
    resizing: Option<Resizing>,
    product_type: String,
    bgra: Vec<u8>,
    rtest: Option<ResizeTest>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

fn apply_region(hwnd: HWND, lay: &Layout, capsule: bool) {
    unsafe {
        let (x, y, w, h, r) = lay.phone;
        // 1 px larger than the bezel so its antialiased edge stays inside.
        let rgn = CreateRoundRectRgn((x - 1.0) as i32, (y - 1.0) as i32, (x + w + 2.0) as i32, (y + h + 2.0) as i32, (2.0 * r + 2.0) as i32, (2.0 * r + 2.0) as i32);
        let s = lay.scale;
        let pill = |pw: f32, top: i32, bottom: i32| CreateRoundRectRgn(((lay.win_w as f32 - pw * s) / 2.0) as i32, top, ((lay.win_w as f32 + pw * s) / 2.0) as i32, bottom, (36.0 * s) as i32, (36.0 * s) as i32);
        let nav = pill(NAV_W, lay.win_h - (42.0 * s) as i32, lay.win_h - (6.0 * s) as i32);
        let _ = CombineRgn(Some(rgn), Some(rgn), Some(nav), RGN_OR);
        let _ = DeleteObject(nav.into());
        if capsule {
            let cap = pill(CAPSULE_W, (6.0 * s) as i32, (42.0 * s) as i32);
            let _ = CombineRgn(Some(rgn), Some(rgn), Some(cap), RGN_OR);
            let _ = DeleteObject(cap.into());
        }
        // The system owns the region after this call.
        SetWindowRgn(hwnd, Some(rgn), true);
    }
}

impl App {
    /// Draw the Slint overlay if it changed. With `commit` false the caller
    /// commits, together with its other changes.
    fn render_ui(&mut self, commit: bool) {
        let (w, h) = (self.lay.win_w, self.lay.win_h);
        let buf = &mut self.ui_buf;
        let drawn = self.slint_win.draw_if_needed(|renderer| {
            buf.iter_mut().for_each(|p| *p = PremultipliedRgbaColor::default());
            renderer.render(buf, w as usize);
        });
        if drawn {
            self.bgra.resize((w * h * 4) as usize, 0);
            for (d, p) in self.bgra.chunks_exact_mut(4).zip(self.ui_buf.iter()) {
                d.copy_from_slice(&[p.blue, p.green, p.red, p.alpha]);
            }
            if let Err(e) = self.gfx.upload_ui(w, h, &self.bgra, commit) {
                eprintln!("ui upload: {e:?}");
            }
        }
    }

    /// Hand the overlay the geometry of the current layout, in logical px,
    /// taken from the rounded physical layout so it lines up to the pixel.
    fn sync_ui_geometry(&mut self) {
        let s = self.lay.scale;
        let (phx, _, phw, _, _) = self.lay.phone;
        let (_, py, _, ph, _) = self.lay.pic;
        self.ui.set_phone_x(phx / s);
        self.ui.set_phone_w(phw / s);
        self.ui.set_pic_y(py / s);
        self.ui.set_pic_h(ph / s);
        if !self.product_type.is_empty() {
            let pt = self.product_type.clone();
            self.set_cutout(&pt);
        }
    }

    /// Show the window at `zoom` with its top-left at (x, y): every layer
    /// gets the new size first, then one Commit and the window move land in
    /// the same compositor frame.
    fn apply_zoom(&mut self, zoom: f32, origin: impl FnOnce(i32, i32) -> (i32, i32)) {
        let lay = layout(self.dpi, zoom);
        if lay.win_w == self.lay.win_w && lay.win_h == self.lay.win_h {
            return;
        }
        self.zoom = zoom;
        self.lay = lay;
        if let Err(e) = self.gfx.set_layout(&lay) {
            eprintln!("resize: {e:?}");
        }
        self.slint_win.set_size(PhysicalSize::new(lay.win_w as u32, lay.win_h as u32));
        self.ui_buf.resize((lay.win_w * lay.win_h) as usize, PremultipliedRgbaColor::default());
        self.sync_ui_geometry();
        self.render_ui(false);
        let (x, y) = origin(lay.win_w, lay.win_h);
        let _ = self.gfx.commit();
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, x, y, lay.win_w, lay.win_h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW | SWP_NOCOPYBITS);
            // Wait for the compositor to show it: one size per frame, never a
            // backlog of sizes the screen has to catch up with.
            let _ = DwmFlush();
        }
        if self.resizing.is_none() {
            apply_region(self.hwnd, &self.lay, self.capsule_shown);
        }
    }

    fn window_rect(&self) -> (i32, i32, i32, i32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        (r.left, r.top, r.right, r.bottom)
    }

    /// Largest zoom that fits the monitor the window is on.
    fn max_zoom(&self) -> f32 {
        unsafe {
            let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let w = mi.rcWork;
            resize::max_zoom(self.dpi, (w.right - w.left) as f32, (w.bottom - w.top) as f32)
        }
    }

    fn begin_resize(&mut self, dir: Dir) {
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
            SetCapture(self.hwnd);
            // No region while the size changes: the shape is drawn by the
            // layers themselves, and a region a frame behind would clip them.
            SetWindowRgn(self.hwnd, None, false);
        }
        self.resizing = Some(Resizing { dir, cursor, rect: self.window_rect(), zoom: self.zoom, max: self.max_zoom() });
    }

    fn drag_resize(&mut self) {
        let Some(r) = &self.resizing else { return };
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let (dir, rect) = (r.dir, r.rect);
        let zoom = resize::zoom_for_drag(r.zoom, dir, (p.x - r.cursor.x) as f32, (p.y - r.cursor.y) as f32, self.dpi, r.max);
        self.apply_zoom(zoom, |w, h| resize::anchored_origin(rect, w, h, dir));
    }

    fn end_resize(&mut self) {
        if self.resizing.take().is_some() {
            apply_region(self.hwnd, &self.lay, self.capsule_shown);
            save_zoom(self.zoom);
        }
    }

    /// Self-test: one zoom step per call, timed; true while steps remain.
    fn resize_test_step(&mut self) -> bool {
        let Some(t) = self.rtest.as_mut() else { return false };
        let Some(z) = t.steps.pop() else {
            let (restore, ms) = (t.restore, std::mem::take(&mut t.ms));
            self.rtest = None;
            let rect = self.window_rect();
            self.apply_zoom(restore, |w, h| resize::anchored_origin(rect, w, h, Dir(1, 1)));
            let n = ms.len().max(1) as f32;
            let mut sorted = ms.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let pct = |q: f32| sorted.get(((sorted.len() as f32 - 1.0) * q) as usize).copied().unwrap_or(0.0);
            println!(
                "resize: {} steps, per step ms: avg {:.2}, median {:.2}, p95 {:.2}, max {:.2} (includes waiting for the compositor's frame)",
                ms.len(),
                ms.iter().sum::<f32>() / n,
                pct(0.5),
                pct(0.95),
                pct(1.0)
            );
            return false;
        };
        let rect = self.window_rect();
        let at = Instant::now();
        self.apply_zoom(z, |w, h| resize::anchored_origin(rect, w, h, Dir(1, 1)));
        if let Some(t) = self.rtest.as_mut() {
            t.ms.push(at.elapsed().as_secs_f32() * 1000.0);
        }
        true
    }

    /// The capsule stays up while there is no iPhone picture (close and
    /// minimize must be easy to find) and while a sheet or prompt is open.
    fn keep_capsule(&self) -> bool {
        self.state != State::Streaming
            || self.resizing.is_some()
            || self.ui.get_sheet_open()
            || self.ui.get_pin_open()
            || self.ui.get_guide_open()
    }

    fn set_capsule(&mut self, shown: bool) {
        if self.capsule_shown != shown {
            self.capsule_shown = shown;
            self.ui.set_capsule_shown(shown);
            // While a resize runs there is no region; the end of it sets one.
            if self.resizing.is_none() {
                apply_region(self.hwnd, &self.lay, shown);
            }
        }
    }

    /// Show the model's notch or Dynamic Island over the top of the picture.
    fn set_cutout(&mut self, product_type: &str) {
        let s = self.lay.scale;
        let (px, py, pw, ..) = self.lay.pic;
        match profile::cutout_rect(product_type, pw / s) {
            Some((cut, (x, y, w, h, r))) => {
                self.ui.set_cutout_island(cut.kind == profile::CutoutKind::Island);
                self.ui.set_cutout_x(px / s + x);
                self.ui.set_cutout_y(py / s + y);
                self.ui.set_cutout_w(w);
                self.ui.set_cutout_h(h);
                self.ui.set_cutout_r(r);
                self.ui.set_cutout_shown(true);
            }
            None => self.ui.set_cutout_shown(false),
        }
    }

    fn update_status(&mut self) {
        let name = if self.device_name.is_empty() { "your iPhone".to_string() } else { self.device_name.clone() };
        let (title, mut detail) = match self.state {
            State::Searching => ("iPhone not connected".to_string(), String::new()),
            State::Connecting => (format!("Connecting to {name}"), "Starting the screen…".to_string()),
            State::Streaming => (name.clone(), "Starting the screen…".to_string()),
            State::Disconnected => ("iPhone disconnected".to_string(), "Reconnecting…".to_string()),
        };
        // While searching the card stays short; the guide explains the rest.
        // The one exception needs the user to act: the iPhone forgot ohpane.
        let mut title = title;
        if let Some(e) = &self.last_error {
            if self.state == State::Searching && e == phone_engine::DEVELOPER_MODE_OFF {
                title = "Turn on Developer Mode".to_string();
                detail = e.clone();
            } else if self.state == State::Searching && e.starts_with(phone_engine::WIFI_PAIRING_FORGOTTEN) {
                detail = phone_engine::WIFI_PAIRING_FORGOTTEN.to_string();
            } else if !matches!(self.state, State::Streaming | State::Searching) {
                detail = e.clone();
            }
        }
        self.ui.set_status_title(title.into());
        self.ui.set_status_detail(detail.into());
        self.ui.set_guide_offered(matches!(self.state, State::Searching | State::Disconnected));
        self.ui.set_status_shown(!(self.state == State::Streaming && self.shown_frame));
        if self.state == State::Streaming {
            self.ui.set_guide_open(false);
        }
    }

    fn handle_msgs(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                UiMsg::Locked(l) => {
                    self.ui.set_phone_locked(l);
                    if !l {
                        self.set_unlocking(None);
                    }
                }
                UiMsg::Stalled(s) => self.ui.set_stalled(s),
                UiMsg::State(s) => {
                    // Each session starts with no lock report: assume unlocked.
                    if s != State::Streaming {
                        self.ui.set_phone_locked(false);
                        self.ui.set_stalled(false);
                        self.set_unlocking(None);
                    }
                    if s != State::Streaming && self.shown_frame {
                        self.shown_frame = false;
                        let _ = self.gfx.clear_video();
                    }
                    if s == State::Streaming {
                        self.last_error = None;
                    }
                    if self.touching {
                        self.end_touch(false);
                    }
                    let changed = (s == State::Streaming) != (self.state == State::Streaming);
                    self.state = s;
                    if changed {
                        self.silence_phone_if_pc_sound();
                    }
                }
                UiMsg::Device(d) => {
                    self.set_cutout(&d.product_type);
                    self.gfx.screen = profile::screen_pixels(&d.product_type);
                    self.product_type = d.product_type;
                    self.device_name = d.name;
                }
                UiMsg::Stats { engine, decoded } => {
                    let t = &mut self.test;
                    t.engine_fps.push(engine.fps);
                    t.kbps.push(engine.video_kbps);
                    t.decoded.push(decoded);
                    t.presented.push(self.gfx.presented - t.last_presented);
                    t.last_presented = self.gfx.presented;
                    if t.cpu_mark.is_none() && t.engine_fps.len() == 2 {
                        t.cpu_mark = Some((Instant::now(), cpu_time()));
                    }
                }
                UiMsg::Error(e) => {
                    eprintln!("engine: {e}");
                    if self.state != State::Streaming {
                        self.last_error = Some(e);
                    }
                }
            }
        }
        self.update_status();
    }

    fn on_frame(&mut self) {
        self.frame_posted.store(false, Ordering::Release);
        match self.gfx.draw_video() {
            Ok(true) if !self.shown_frame && self.state == State::Streaming => {
                self.shown_frame = true;
                if self.test.first_frame_at.is_none() {
                    self.test.first_frame_at = Some(self.started.elapsed().as_secs_f32());
                }
                self.update_status();
            }
            Ok(_) => {}
            Err(e) => eprintln!("draw: {e:?}"),
        }
    }

    /// Unlock button or Alt+U: unlock with the saved PIN, or ask for one first.
    fn unlock(&mut self) {
        if self.state != State::Streaming {
            return;
        }
        match secret::load_pin() {
            Some(pin) => {
                self.cmd.send(Command::Unlock(Secret(pin)));
                self.set_unlocking(Some(Instant::now() + UNLOCKING_SHOWN_FOR));
            }
            None => self.open_pin_prompt(),
        }
    }

    fn set_unlocking(&mut self, until: Option<Instant>) {
        self.unlocking_until = until;
        self.ui.set_unlocking(until.is_some());
    }

    fn open_pin_prompt(&mut self) {
        self.ui.set_pin_text(SharedString::new());
        self.ui.set_pin_error(SharedString::new());
        self.ui.set_sheet_open(false);
        self.ui.set_pin_open(true);
    }

    fn submit_pin(&mut self) {
        let pin = self.ui.get_pin_text().trim().to_string();
        match secret::save_pin(&pin) {
            Ok(()) => {
                self.ui.set_pin_text(SharedString::new());
                self.ui.set_pin_open(false);
                self.refresh_settings();
                if self.state == State::Streaming {
                    self.cmd.send(Command::Unlock(Secret(pin)));
                }
            }
            Err(e) => self.ui.set_pin_error(e.into()),
        }
    }

    /// The capsule's volume buttons: with the sound playing on this PC they
    /// set ohpane's own volume (the iPhone's buttons do not change what it
    /// sends to the PC); otherwise they press the iPhone's buttons.
    fn change_volume(&mut self, up: bool) {
        let on = self.audio_on.as_ref().is_some_and(|a| a.load(Ordering::Relaxed));
        match (&self.audio_volume, on) {
            (Some(v), true) => {
                let cur = v.load(Ordering::Relaxed);
                let new = if up { (cur + 1).min(audio::VOLUME_STEPS) } else { cur.saturating_sub(1) };
                v.store(new, Ordering::Relaxed);
                save_setting("volume.txt", &new.to_string());
                self.ui.set_volume_level(new as f32 / audio::VOLUME_STEPS as f32);
                self.ui.set_volume_shown(true);
                self.volume_hide_at = Some(Instant::now() + VOLUME_SHOWN_FOR);
            }
            _ => self.cmd.send(Command::Button(if up { Button::VolumeUp } else { Button::VolumeDown })),
        }
    }

    /// Alt+A: iPhone audio on this PC on or off.
    fn toggle_audio(&mut self) {
        if let Some(on) = &self.audio_on {
            let v = !on.load(Ordering::Relaxed);
            on.store(v, Ordering::Relaxed);
            eprintln!("PC audio {}", if v { "on" } else { "off" });
        }
        self.silence_phone_if_pc_sound();
        self.refresh_settings();
    }

    /// With the sound on this PC, the iPhone's own speaker goes to 0 so the
    /// sound is not heard twice. That waits for the first real sound: only
    /// while media plays do volume presses change the media volume; with
    /// nothing playing they would change the ringer (and alarm) volume. It is
    /// left at 0 afterwards (also when ohpane disconnects or the PC sound is
    /// switched off): ohpane never turns the iPhone louder by itself.
    fn silence_phone_if_pc_sound(&mut self) {
        let on = self.audio_on.as_ref().is_some_and(|a| a.load(Ordering::Relaxed));
        if let Some(armed) = &self.audio_armed {
            armed.store(on && self.state == State::Streaming, Ordering::Relaxed);
        }
    }

    /// Mirror the saved PIN and the PC sound switch into the settings popover.
    fn refresh_settings(&mut self) {
        self.ui.set_pin_saved(secret::load_pin().is_some());
        self.ui.set_sound_available(self.audio_on.is_some());
        self.ui.set_pc_sound(self.audio_on.as_ref().is_some_and(|a| a.load(Ordering::Relaxed)));
    }

    /// Mouse and wheel go to the iPhone: streaming and no sheet or prompt open.
    fn input_to_phone(&self) -> bool {
        self.state == State::Streaming && !self.ui.get_sheet_open() && !self.ui.get_pin_open() && !self.ui.get_guide_open()
    }

    /// Mouse position (client, physical px) to normalised phone coordinates.
    fn to_phone(&self, x: f32, y: f32) -> (f32, f32) {
        let d = self.gfx.video_dst;
        let (px, py, ..) = self.lay.pic;
        let nx = (x - px - d.left as f32) / (d.right - d.left).max(1) as f32;
        let ny = (y - py - d.top as f32) / (d.bottom - d.top).max(1) as f32;
        (nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0))
    }

    fn end_touch(&mut self, release_capture: bool) {
        self.touching = false;
        let (x, y) = self.last_touch;
        self.cmd.send(Command::Touch { phase: TouchPhase::Up, x, y });
        if release_capture {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    /// Self-test: for each icon in the capsule and the nav pill, the space
    /// above and below it inside its bar (physical px). Reads our own UI
    /// layer only, never the phone picture.
    fn measure_bars(&self) {
        let (w, s) = (self.lay.win_w, self.lay.scale);
        // OHPANE_DUMP_UI=path.ppm saves our UI layer (never the phone picture).
        if let Some(path) = std::env::var_os("OHPANE_DUMP_UI") {
            let h = self.lay.win_h;
            let mut out = format!("P6 {w} {h} 255
").into_bytes();
            for p in &self.ui_buf {
                // Over mid grey so transparent parts stay visible.
                let a = p.alpha as u32;
                let mix = |c: u8| (c as u32 + 128 * (255 - a) / 255).min(255) as u8;
                out.extend_from_slice(&[mix(p.red), mix(p.green), mix(p.blue)]);
            }
            let _ = std::fs::write(path, out);
        }
        let bar = |bw: f32, top: f32| {
            let x0 = ((w as f32 - bw * s) / 2.0).round() as i32;
            (x0, (top * s).round() as i32, x0 + (bw * s).round() as i32, ((top + 36.0) * s).round() as i32)
        };
        let bars = [("capsule", bar(CAPSULE_W, 6.0)), ("nav pill", bar(NAV_W, self.lay.win_h as f32 / s - 42.0))];
        for (name, (x0, y0, x1, y1)) in bars {
            let lit = |x: i32, y: i32| {
                let p = self.ui_buf[(y * w + x) as usize];
                p.red > 150 && p.alpha > 150
            };
            let mut icons = Vec::new();
            let mut cur: Option<(i32, i32, i32, i32)> = None; // x first, x last, y min, y max
            for x in x0..x1 {
                let ys: Vec<i32> = (y0..y1).filter(|&y| lit(x, y)).collect();
                match (ys.first(), ys.last(), cur.as_mut()) {
                    (Some(&a), Some(&b), Some(c)) => { c.1 = x; c.2 = c.2.min(a); c.3 = c.3.max(b); }
                    (Some(&a), Some(&b), None) => cur = Some((x, x, a, b)),
                    (None, _, Some(_)) => icons.push(cur.take().unwrap()),
                    _ => {}
                }
            }
            icons.extend(cur);
            let gaps: Vec<(i32, i32)> = icons.iter().map(|i| (i.2 - y0, y1 - 1 - i.3)).collect();
            println!("{name}: {} icons, (space above, space below) px: {gaps:?}", icons.len());
        }
    }

    /// How long the main loop may sleep before something needs doing.
    fn next_wake(&self) -> u32 {
        let mut ms = INFINITE;
        if self.slint_win.has_active_animations() {
            ms = 8;
        }
        if let Some(d) = slint::platform::duration_until_next_timer_update() {
            ms = ms.min(d.as_millis() as u32);
        }
        if self.capsule_shown && !self.keep_capsule() {
            ms = ms.min(CAPSULE_HIDE_AFTER.saturating_sub(self.last_inside.elapsed()).as_millis() as u32 + 1);
        }
        if self.test.until.is_some() {
            ms = ms.min(250);
        }
        if let Some(t) = self.unlocking_until {
            ms = ms.min(t.saturating_duration_since(Instant::now()).as_millis() as u32 + 1);
        }
        if let Some(t) = self.volume_hide_at {
            ms = ms.min(t.saturating_duration_since(Instant::now()).as_millis() as u32 + 1);
        }
        if self.rtest.as_ref().is_some_and(|t| !t.steps.is_empty() || !t.ms.is_empty()) && self.shown_frame {
            ms = 0;
        }
        ms
    }
}

fn phys(l: LPARAM) -> (f32, f32) {
    ((l.0 & 0xffff) as i16 as f32, ((l.0 >> 16) & 0xffff) as i16 as f32)
}

fn logical(l: LPARAM, scale: f32) -> LogicalPosition {
    let (x, y) = phys(l);
    LogicalPosition::new(x / scale, y / scale)
}

/// HID keyboard usages for keys that do not produce WM_CHAR text.
fn special_key(vk: usize) -> Option<u64> {
    Some(match vk {
        0x25 => 0x50, // left
        0x26 => 0x52, // up
        0x27 => 0x4F, // right
        0x28 => 0x51, // down
        0x2E => 0x4C, // delete forward
        _ => return None,
    })
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APP_FRAME => {
            with_app(|a| a.on_frame());
            LRESULT(0)
        }
        WM_APP_MSG => {
            with_app(|a| a.handle_msgs());
            LRESULT(0)
        }
        WM_APP_DRAG => {
            unsafe {
                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            with_app(|a| {
                if !a.tracking {
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = unsafe { TrackMouseEvent(&mut tme) };
                    a.tracking = true;
                }
                if a.resizing.is_some() {
                    a.drag_resize();
                    return;
                }
                // Only the top of the window brings the capsule back, so it
                // stays out of the way while the iPhone is being used.
                if (phys(lp).1 as f32) < a.lay.pic.1 + CAPSULE_REVEAL_BAND * a.lay.scale {
                    a.last_inside = Instant::now();
                    a.set_capsule(true);
                }
                if a.touching {
                    let (x, y) = phys(lp);
                    let p = a.to_phone(x, y);
                    if p != a.last_touch {
                        a.last_touch = p;
                        a.cmd.send(Command::Touch { phase: TouchPhase::Move, x: p.0, y: p.1 });
                    }
                } else {
                    a.slint_win.dispatch_event(WindowEvent::PointerMoved { position: logical(lp, a.lay.scale) });
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.tracking = false;
                a.slint_win.dispatch_event(WindowEvent::PointerExited);
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            with_app(|a| {
                // Wheel messages carry screen coordinates.
                let mut p = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut p);
                }
                let (x, y) = (p.x as f32, p.y as f32);
                // OHPANE_LOG_WHEEL=1: one line per wheel message, to tune touchpads.
                if std::env::var_os("OHPANE_LOG_WHEEL").is_some() {
                    println!("{:>8} {} {}", a.started.elapsed().as_millis(), if msg == WM_MOUSEHWHEEL { "h" } else { "v" }, ((wp.0 >> 16) & 0xffff) as i16);
                }
                if a.input_to_phone() && on_picture(x, y, &a.lay) {
                    let raw = ((wp.0 >> 16) & 0xffff) as i16;
                    let Some((touchpad, per_120)) = a.pad.classify(raw) else {
                        // The touchpad's own coasting began: let iOS coast instead.
                        if a.pad.take_release() {
                            a.cmd.send(Command::ScrollRelease);
                        }
                        return;
                    };
                    let notches = raw as f32 / 120.0;
                    let pos = a.to_phone(x, y);
                    // Wheel up shows content further up: the finger moves down.
                    let (dx, dy) = if msg == WM_MOUSEHWHEEL { (-notches * per_120, 0.0) } else { (0.0, notches * per_120) };
                    a.cmd.send(Command::Scroll { x: pos.0, y: pos.1, dx, dy, touchpad });
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            with_app(|a| {
                let (x, y) = phys(lp);
                match resize::zone(x, y, &a.lay) {
                    Some(Zone::Resize(dir)) => return a.begin_resize(dir),
                    Some(Zone::Move) => {
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_APP_DRAG, WPARAM(0), LPARAM(0));
                        }
                        return;
                    }
                    None => {}
                }
                let to_phone = a.input_to_phone() && on_picture(x, y, &a.lay);
                if to_phone {
                    let p = a.to_phone(x, y);
                    a.touching = true;
                    a.last_touch = p;
                    unsafe { SetCapture(hwnd) };
                    a.cmd.send(Command::Touch { phase: TouchPhase::Down, x: p.0, y: p.1 });
                } else {
                    a.slint_win.dispatch_event(WindowEvent::PointerPressed { position: logical(lp, a.lay.scale), button: PointerEventButton::Left });
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_app(|a| {
                if a.resizing.is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    a.end_resize();
                } else if a.touching {
                    let (x, y) = phys(lp);
                    a.last_touch = a.to_phone(x, y);
                    a.end_touch(true);
                } else {
                    a.slint_win.dispatch_event(WindowEvent::PointerReleased { position: logical(lp, a.lay.scale), button: PointerEventButton::Left });
                }
            });
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_app(|a| {
                if unsafe { GetCapture() } != hwnd {
                    if a.touching {
                        a.end_touch(false);
                    }
                    a.end_resize();
                }
            });
            LRESULT(0)
        }
        WM_CHAR => {
            with_app(|a| {
                if a.ui.get_pin_open() {
                    // Typing goes to the PIN field, never to the phone.
                    let text: SharedString = match wp.0 as u32 {
                        0x08 => Key::Backspace.into(),
                        0x0D => Key::Return.into(),
                        0x09 => Key::Tab.into(),
                        0x1B => {
                            a.ui.set_pin_text(SharedString::new());
                            a.ui.set_pin_open(false);
                            return;
                        }
                        c => match char::from_u32(c) {
                            Some(ch) if !ch.is_control() => ch.to_string().into(),
                            _ => return,
                        },
                    };
                    a.slint_win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    a.slint_win.dispatch_event(WindowEvent::KeyReleased { text });
                    return;
                }
                let cmd = match wp.0 as u32 {
                    0x08 => Some(Command::Key { usage: 0x2A, shift: false }),
                    0x0D => Some(Command::Key { usage: 0x28, shift: false }),
                    0x09 => Some(Command::Key { usage: 0x2B, shift: false }),
                    0x1B => Some(Command::Key { usage: 0x29, shift: false }),
                    c @ 0x20..=0x7E => Some(Command::Type(char::from(c as u8).to_string())),
                    _ => None,
                };
                if let (Some(c), State::Streaming) = (cmd, a.state) {
                    a.cmd.send(c);
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let handled = with_app(|a| match special_key(wp.0) {
                Some(u) if a.state == State::Streaming && !a.ui.get_pin_open() => {
                    a.cmd.send(Command::Key { usage: u, shift: false });
                    true
                }
                _ => false,
            });
            if handled == Some(true) {
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            }
        }
        // Alt shortcuts from the design: H Home, U unlock, L lock, A PC audio.
        // Alt+P changes the PIN (also in Settings).
        WM_SYSKEYDOWN if matches!(wp.0, 0x48 | 0x55 | 0x4C | 0x41 | 0x50) => {
            with_app(|a| match wp.0 {
                0x48 => a.cmd.send(Command::Button(Button::Home)),
                0x55 => a.unlock(),
                0x4C => a.cmd.send(Command::Button(Button::Lock)),
                0x41 => a.toggle_audio(),
                _ => a.open_pin_prompt(),
            });
            LRESULT(0)
        }
        WM_APP_VOLUME => {
            with_app(|a| a.change_volume(wp.0 == 1));
            LRESULT(0)
        }
        WM_APP_SETTINGS => {
            with_app(|a| match wp.0 {
                0 => a.open_pin_prompt(),
                1 => {
                    let _ = secret::remove_pin();
                    a.refresh_settings();
                }
                _ => a.toggle_audio(),
            });
            LRESULT(0)
        }
        WM_APP_UNLOCK => {
            with_app(|a| a.unlock());
            LRESULT(0)
        }
        WM_APP_PIN => {
            with_app(|a| a.submit_pin());
            LRESULT(0)
        }
        // Resize arrows over the bezel's corners and edges.
        WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
            let zone = with_app(|a| {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                    let _ = ScreenToClient(hwnd, &mut p);
                }
                resize::zone(p.x as f32, p.y as f32, &a.lay)
            })
            .flatten();
            let id = match zone {
                Some(Zone::Resize(Dir(x, y))) if x == y => IDC_SIZENWSE,
                Some(Zone::Resize(Dir(0, _))) => IDC_SIZENS,
                Some(Zone::Resize(Dir(_, 0))) => IDC_SIZEWE,
                Some(Zone::Resize(_)) => IDC_SIZENESW,
                Some(Zone::Move) => IDC_SIZEALL,
                None => IDC_ARROW,
            };
            unsafe {
                if let Ok(c) = LoadCursorW(None, id) {
                    SetCursor(Some(c));
                }
            }
            LRESULT(1)
        }
        WM_CLOSE | WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn cpu_time() -> f64 {
    unsafe {
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
        let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
        f(k) + f(u)
    }
}

/// (working set, private bytes) in MB.
fn memory_mb() -> (f64, f64) {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS, pmc.cb);
        (pmc.WorkingSetSize as f64 / 1048576.0, pmc.PrivateUsage as f64 / 1048576.0)
    }
}

fn pump() -> bool {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

fn zoom_path() -> Option<std::path::PathBuf> {
    secret::data_dir().map(|d| d.join("window-size.txt"))
}

/// The size the user last chose (1 = actual size).
fn load_zoom() -> f32 {
    zoom_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|z| z.is_finite())
        .unwrap_or(1.0)
}

fn save_zoom(zoom: f32) {
    save_setting("window-size.txt", &format!("{zoom:.4}"));
}

/// A one-line setting in %LOCALAPPDATA%\ohpane.
fn save_setting(name: &str, value: &str) {
    if let Some(d) = secret::data_dir() {
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::write(d.join(name), format!("{value}\n"));
    }
}

fn load_setting(name: &str) -> Option<String> {
    let s = std::fs::read_to_string(secret::data_dir()?.join(name)).ok()?;
    Some(s.trim().to_string())
}

fn fail(text: &str) -> ! {
    eprintln!("{text}");
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("ohpane"), MB_OK | MB_ICONERROR);
    }
    std::process::exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let selftest: Option<u64> = args.iter().position(|a| a == "--selftest").map(|i| args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(15));
    let resize_test = selftest.is_some() && args.iter().any(|a| a == "--resize");
    // Window shape check: no phone, no audio, the picture filled with one
    // test colour, so a screenshot shows only our own drawing.
    let bezel_test = selftest.is_some() && args.iter().any(|a| a == "--bezel-test");
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let dpi = unsafe { GetDpiForSystem() } as f32 / 96.0;

    // The GPU is created on a helper thread so COM's multithreaded apartment
    // stays off the UI thread.
    let gpu = match std::thread::spawn(LiveD3d11Gpu::new).join() {
        Ok(Ok(g)) => Arc::new(g),
        Ok(Err(e)) => fail(&format!("Could not start the graphics card for video: {e}")),
        Err(_) => fail("Could not start the graphics card for video."),
    };
    let ring = Arc::new(D3d11Nv12VramRing::new());

    let class = w!("ohpane_window");
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        // Icon group 1, linked in from assets/ohpane-icon.o.
        let icon = |size: i32| {
            LoadImageW(Some(hinst), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
                .map(|h| HICON(h.0))
                .unwrap_or_default()
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
            hIcon: icon(GetSystemMetrics(SM_CXICON)),
            hIconSm: icon(GetSystemMetrics(SM_CXSMICON)),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
    let mut work = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    let max = resize::max_zoom(dpi, (work.right - work.left) as f32, (work.bottom - work.top) as f32);
    let zoom = load_zoom().clamp(resize::MIN_ZOOM, max);
    let lay = layout(dpi, zoom);
    let scale = lay.scale;
    let x = work.left + (work.right - work.left - lay.win_w) / 2;
    let y = work.top + ((work.bottom - work.top - lay.win_h) / 2).max(0);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
            class,
            w!("ohpane"),
            WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU,
            x,
            y,
            lay.win_w,
            lay.win_h,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap_or_else(|e| fail(&format!("Could not create the window: {e}")));

    let mut gfx = Gfx::new(hwnd, &lay, gpu.clone(), ring.clone()).unwrap_or_else(|e| fail(&format!("Could not set up the picture: {e}")));

    let slint_win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(AppPlatform { window: slint_win.clone(), start: Instant::now() })).unwrap();
    slint_win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
    slint_win.set_size(PhysicalSize::new(lay.win_w as u32, lay.win_h as u32));
    let ui = Overlay::new().unwrap();

    let (tx, rx) = mpsc::channel();
    let frame_posted = Arc::new(AtomicBool::new(false));
    let (cmd, audio, mut decode) = if bezel_test {
        gfx.empty = [1.0, 0.0, 1.0, 1.0];
        let _ = gfx.clear_video();
        let _ = gfx.tint_bezel([0, 255, 0, 255]);
        (Commander::detached(), None, None)
    } else {
        let engine = Engine::start_with(Transport::Auto(phone_engine::default_wifi_pairing_path()));
        let cmd = engine.commander();
        // PC audio is on by default (Alt+A toggles); without zlaac.dll there is just no sound.
        let volume = load_setting("volume.txt").and_then(|s| s.parse().ok()).unwrap_or(audio::VOLUME_STEPS);
        let silence = cmd.clone();
        let audio = match audio::AudioThread::spawn(true, volume, Box::new(move || silence.send(Command::SilencePhone))) {
            Ok(a) => Some(a),
            Err(e) => {
                eprintln!("PC audio unavailable: {e}");
                None
            }
        };
        let decode = DecodeThread::spawn(engine, gpu, ring, hwnd, tx, frame_posted.clone(), audio.as_ref().map(|a| a.sender()));
        (cmd, audio, Some(decode))
    };

    let send = |c: Command| {
        let cmd = cmd.clone();
        move || cmd.send(c.clone())
    };
    let hwnd_raw = hwnd.0 as isize;
    let post = move |msg: u32, w: usize| unsafe {
        let _ = PostMessageW(Some(HWND(hwnd_raw as _)), msg, WPARAM(w), LPARAM(0));
    };
    ui.on_vol_down(move || post(WM_APP_VOLUME, 0));
    ui.on_vol_up(move || post(WM_APP_VOLUME, 1));
    ui.on_power(send(Command::Button(Button::Lock)));
    ui.on_unlock(move || post(WM_APP_UNLOCK, 0));
    ui.on_pin_change(move || post(WM_APP_SETTINGS, 0));
    ui.on_pin_remove(move || post(WM_APP_SETTINGS, 1));
    ui.on_sound_toggle(move || post(WM_APP_SETTINGS, 2));
    ui.on_swipe_left(send(Command::Swipe(SwipeDir::Left)));
    ui.on_swipe_right(send(Command::Swipe(SwipeDir::Right)));
    ui.on_home(send(Command::Button(Button::Home)));
    ui.on_recent(send(Command::AppSwitcher));
    let hwnd_raw = hwnd.0 as isize;
    ui.on_start_drag(move || unsafe {
        let _ = PostMessageW(Some(HWND(hwnd_raw as _)), WM_APP_DRAG, WPARAM(0), LPARAM(0));
    });
    // The design hides to the tray here; there is no tray yet, so it quits.
    ui.on_close_app(|| unsafe { PostQuitMessage(0) });
    ui.on_pin_submit(move |_| unsafe {
        let _ = PostMessageW(Some(HWND(hwnd_raw as _)), WM_APP_PIN, WPARAM(0), LPARAM(0));
    });
    let uiw = ui.as_weak();
    ui.on_pin_cancel(move || {
        if let Some(u) = uiw.upgrade() {
            u.set_pin_text(SharedString::new());
            u.set_pin_open(false);
        }
    });
    ui.on_minimize(move || unsafe {
        let _ = ShowWindow(HWND(hwnd_raw as _), SW_MINIMIZE);
    });
    ui.show().unwrap();

    let n = (lay.win_w * lay.win_h) as usize;
    let started = Instant::now();
    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            hwnd,
            lay,
            gfx,
            slint_win,
            ui,
            ui_buf: vec![PremultipliedRgbaColor::default(); n],
            capsule_shown: true,
            // The bezel test keeps the capsule up (it hides only once the pointer has left).
            tracking: bezel_test,
            last_inside: Instant::now(),
            cmd,
            rx,
            frame_posted,
            touching: false,
            last_touch: (0.5, 0.5),
            state: State::Searching,
            device_name: String::new(),
            last_error: None,
            shown_frame: false,
            started,
            pad: PadTrack::default(),
            test: SelfTest { until: selftest.map(|s| started + Duration::from_secs(s)), ..Default::default() },
            audio_on: audio.as_ref().map(|a| a.enabled.clone()),
            audio_armed: audio.as_ref().map(|a| a.armed.clone()),
            audio_volume: audio.as_ref().map(|a| a.volume.clone()),
            volume_hide_at: None,
            unlocking_until: None,
            audio_stats: audio.as_ref().map(|a| a.stats.clone()),
            dpi,
            zoom,
            resizing: None,
            product_type: String::new(),
            bgra: Vec::new(),
            rtest: resize_test.then(|| {
                // Down to 0.85, up to 1.25 and back, in 1/150 steps (popped from the end).
                let mut steps: Vec<f32> = Vec::new();
                let mut z = zoom;
                for target in [0.85f32, 1.25, zoom] {
                    let n = ((target - z).abs() * 150.0).ceil() as usize;
                    steps.extend((1..=n).map(|i| z + (target - z) * i as f32 / n as f32));
                    z = target;
                }
                steps.reverse();
                ResizeTest { steps, ms: Vec::new(), restore: zoom }
            }),
        })
    });
    with_app(|a| {
        a.sync_ui_geometry();
        a.update_status();
        a.refresh_settings();
        // Self-test only: show the settings popover in the UI dump.
        if a.test.until.is_some() && std::env::var_os("OHPANE_TEST_SETTINGS").is_some() {
            a.ui.set_sheet_open(true);
        }
        a.render_ui(true);
        if a.test.until.is_some() {
            a.measure_bars();
        }
    });
    apply_region(hwnd, &lay, true);
    unsafe {
        // In self-test the window must not take focus from the user's work.
        let _ = ShowWindow(hwnd, if selftest.is_some() { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if bezel_test {
            // On top and at the right edge, away from a real ohpane window.
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), work.right - lay.win_w - 24, work.top + 24, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let (_, _, pw, ph, _) = lay.pic;
            let (bx, by, bw, bh, br) = lay.phone;
            println!("bezel-test window {} {} {} {}", r.left, r.top, r.right, r.bottom);
            println!("bezel-test phone {bx} {by} {bw} {bh} {br} picture {:?} {pw} {ph}", (lay.pic.0, lay.pic.1, lay.pic.4));
        }
    }

    loop {
        let timeout = with_app(|a| a.next_wake()).unwrap_or(INFINITE);
        unsafe {
            MsgWaitForMultipleObjects(None, false, timeout, QS_ALLINPUT);
        }
        if !pump() {
            break;
        }
        slint::platform::update_timers_and_animations();
        let done = with_app(|a| {
            if a.unlocking_until.is_some_and(|t| Instant::now() >= t) {
                a.set_unlocking(None);
            }
            if a.volume_hide_at.is_some_and(|t| Instant::now() >= t) {
                a.volume_hide_at = None;
                a.ui.set_volume_shown(false);
            }
            if a.keep_capsule() {
                a.last_inside = Instant::now();
                a.set_capsule(true);
            } else if a.capsule_shown && a.last_inside.elapsed() > CAPSULE_HIDE_AFTER {
                a.set_capsule(false);
            }
            if a.shown_frame && a.started.elapsed() > Duration::from_secs(4) {
                a.resize_test_step();
            }
            a.render_ui(true);
            a.test.until.is_some_and(|t| Instant::now() >= t)
        });
        if done == Some(true) {
            break;
        }
    }

    // Dump the UI again at the end, after any sheet animation has settled.
    if selftest.is_some() && std::env::var_os("OHPANE_DUMP_UI").is_some() {
        with_app(|a| a.measure_bars());
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    if let Some(Some(t)) = selftest.map(|_| with_app(|a| std::mem::take(&mut a.test))) {
        let cpu = t.cpu_mark.map(|(at, c)| (cpu_time() - c) / at.elapsed().as_secs_f64() * 100.0);
        println!("window {}x{} at scale {} (zoom {zoom})", lay.win_w, lay.win_h, lay.scale);
        if let Some(name) = with_app(|a| a.gfx.adapter.clone()) {
            println!("graphics card: {name}");
        }
        let (ws, private) = memory_mb();
        println!("memory: working set {ws:.1} MB, private {private:.1} MB");
        println!("first frame on screen: {:?} s after start", t.first_frame_at);
        if let Some(f) = with_app(|a| a.gfx.fit_report()) {
            println!("{f}");
        }
        println!("engine fps per second:    {:?}", t.engine_fps);
        println!("decoded fps per second:   {:?}", t.decoded);
        println!("presented fps per second: {:?}", t.presented);
        println!("video kbps per second:    {:?}", t.kbps);
        match with_app(|a| a.audio_stats.clone()).flatten() {
            Some(st) => println!(
                "audio: decoded packets {}, decode errors {}, underruns {}, dropped {} ms",
                st.packets.load(Ordering::Relaxed),
                st.errors.load(Ordering::Relaxed),
                st.underruns.load(Ordering::Relaxed),
                st.dropped_ms.load(Ordering::Relaxed)
            ),
            None => println!("audio: unavailable (zlaac.dll missing?)"),
        }
        match cpu {
            Some(c) => println!("cpu {c:.1}% of one core (steady part)"),
            None => println!("cpu n/a (no stats)"),
        }
    }
    if let Some(d) = decode.as_mut() {
        d.stop();
    }
    drop(audio);
    APP.with(|a| a.borrow_mut().take());
}
