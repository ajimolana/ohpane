//! iPhone side of ohpane: connects over USB or Wi-Fi, runs the CoreDevice screen
//! session (HEVC video + AAC-ELD audio with RTCP feedback) and sends input as
//! HID events.
//!
//! The engine runs on its own thread with its own tokio runtime. The UI talks
//! to it only through [`Command`]s and [`Event`]s, so it never blocks the UI
//! and never needs async code. Touch coordinates are normalised to 0..=1 with
//! (0, 0) at the top-left of the portrait screen.

mod ddi;
mod input;
mod media;
mod session;
mod wifi;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;

use tokio::sync::mpsc as tmpsc;

pub use input::{Button, SwipeDir, TouchPhase};

/// How the engine reaches the iPhone.
#[derive(Debug, Clone)]
pub enum Transport {
    /// USB cable, through Apple's usbmuxd service.
    Usb,
    /// Same Wi-Fi network, using the pairing file made by [`pair_wifi`].
    Wifi(PathBuf),
    /// USB when plugged in, otherwise Wi-Fi if this pairing file exists.
    Auto(PathBuf),
}

/// Pair with the iPhone on USB for later Wi-Fi use and save the pairing file
/// at `path`. Blocks; returns the iPhone's name.
/// What the iPhone offers: the developer services the screen needs and the
/// developer disk image or cryptex it has installed. For deciding whether
/// ohpane must install one. Over USB when plugged in, else Wi-Fi.
pub fn diagnose(wifi_path: &Path) -> Result<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(session::diagnose(wifi_path))
}

pub fn pair_wifi(path: &Path) -> Result<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let provider = session::find_device().await?;
        wifi::pair_over_usb(&provider, path).await
    })
}

pub use wifi::FORGOTTEN as WIFI_PAIRING_FORGOTTEN;

/// Shown while the Developer Disk Image is downloaded and installed, the
/// first time an iPhone is connected.
pub const PREPARING_IPHONE: &str = "Preparing the iPhone for the first time. This takes about a minute.";

/// The error text while the iPhone's Developer Mode is off. ohpane has made
/// the switch visible by then.
pub const DEVELOPER_MODE_OFF: &str = "On the iPhone open Settings > Privacy & Security > Developer Mode, switch it on and restart the iPhone. After the restart, unlock it and tap Turn On.";

/// Default place for the Wi-Fi pairing file: `%LOCALAPPDATA%\ohpane\wifi-pairing.plist`.
pub fn default_wifi_pairing_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("ohpane").join("wifi-pairing.plist")
}

/// Requests from the UI.
#[derive(Debug, Clone)]
pub enum Command {
    /// One touch sample. Send `Down`, any number of `Move`, then `Up`.
    Touch { phase: TouchPhase, x: f32, y: f32 },
    /// Press and release a hardware button.
    Button(Button),
    /// A one-finger horizontal swipe across the middle of the screen.
    Swipe(SwipeDir),
    /// Open the app switcher (Home pressed twice).
    AppSwitcher,
    /// One mouse-wheel step over (x, y): move a finger that stays down while
    /// the wheel turns by (dx, dy), in screen fractions; it lifts, without a
    /// fling, once the wheel stops. Positive dy moves the finger down, which
    /// shows content further up.
    /// `touchpad` steps start the finger on the far side of the screen from
    /// where it is heading, so a page swipe has room to finish.
    Scroll { x: f32, y: f32, dx: f32, dy: f32, touchpad: bool },
    /// Lift the scroll finger now while it is still moving, so iOS carries
    /// the content on (a fling) or turns the page. Sent when the touchpad's
    /// own coasting starts.
    ScrollRelease,
    /// Turn the iPhone's own volume all the way down, so its speaker stays
    /// silent while the sound plays on the PC. (The stream to the PC does not
    /// follow the iPhone's volume.) Nothing turns it back up.
    SilencePhone,
    /// Wake the iPhone, bring up the passcode screen and type the PIN.
    /// Runs once; it never retries, so a wrong PIN costs one attempt only.
    Unlock(Secret),
    /// Type text on the iPhone keyboard (US layout, ASCII only for now).
    Type(String),
    /// Press one keyboard key by HID usage, optionally with Shift.
    Key { usage: u64, shift: bool },
    /// Ask the phone for a fresh keyframe (after a decode error).
    RequestKeyframe,
    /// End the session and stop the engine thread.
    Shutdown,
}

/// A string that never shows up in logs or `{:?}` output (the PIN).
#[derive(Clone)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Connection state, in order of progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No iPhone found yet; the engine keeps looking.
    Searching,
    /// iPhone found; opening the tunnel and the screen session.
    Connecting,
    /// Video is flowing and input is accepted.
    Streaming,
    /// The session ended (unplugged, locked out, error); the engine retries.
    Disconnected,
}

/// What the engine reports back.
#[derive(Debug, Clone)]
pub enum Event {
    State(State),
    Device(DeviceInfo),
    /// One complete HEVC access unit in Annex-B form.
    Video { data: Vec<u8>, keyframe: bool },
    /// One AAC-ELD access unit (48 kHz stereo, 480-sample frames).
    Audio(Vec<u8>),
    /// Once per second while streaming.
    Stats(Stats),
    /// A human-readable problem. The engine keeps running and retries.
    Error(String),
    /// A system notification the iPhone relayed (lock and screen changes).
    Notice(String),
    /// The iPhone was locked (`true`) or unlocked (`false`). Only changes are
    /// reported; a new session starts with no report (assume unlocked).
    Locked(bool),
    /// Nothing has arrived from the iPhone for a while (`true`), for example
    /// when Wi-Fi drops; `false` once data flows again. A long stall ends the
    /// session.
    Stalled(bool),
}

#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub name: String,
    /// For example `iPhone14,5` (iPhone 13).
    pub product_type: String,
    pub ios_version: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub fps: u32,
    pub video_kbps: u32,
    pub audio_packets: u32,
    pub keyframes: u32,
    /// Datagrams of any kind (video, audio, RTCP) received this second.
    pub rx_packets: u32,
    /// Longest stretch this second with nothing received, in milliseconds.
    pub quiet_ms: u32,
}

/// A cloneable way to send commands, for threads that do not own the [`Engine`].
#[derive(Clone)]
pub struct Commander(tmpsc::UnboundedSender<Command>);

impl Commander {
    pub fn send(&self, cmd: Command) {
        let _ = self.0.send(cmd);
    }

    /// A commander with no engine behind it (commands are dropped), for
    /// running the window without a phone.
    pub fn detached() -> Commander {
        Commander(tmpsc::unbounded_channel().0)
    }
}

/// Handle to a running engine. Dropping it shuts the engine down.
pub struct Engine {
    commands: tmpsc::UnboundedSender<Command>,
    events: mpsc::Receiver<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// Start the engine thread over USB. It immediately begins looking for an iPhone.
    pub fn start() -> Engine {
        Engine::start_with(Transport::Usb)
    }

    /// Start the engine thread with the given transport.
    pub fn start_with(transport: Transport) -> Engine {
        let (cmd_tx, cmd_rx) = tmpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("phone-engine".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("tokio runtime");
                rt.block_on(session::run(transport, cmd_rx, ev_tx));
            })
            .expect("engine thread");
        Engine { commands: cmd_tx, events: ev_rx, thread: Some(thread) }
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.commands.send(cmd);
    }

    pub fn commander(&self) -> Commander {
        Commander(self.commands.clone())
    }

    /// Next event, waiting at most `timeout`.
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Next event if one is ready.
    pub fn try_recv(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
