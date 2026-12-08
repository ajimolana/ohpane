//! The decode thread. It owns the engine's event stream, feeds HEVC access
//! units to the Media Foundation decoder (upstream `iphone-link-video`), which
//! writes NV12 frames into a VRAM ring on the shared D3D11 device, and wakes
//! the UI thread with a posted message. Everything else the UI needs arrives
//! as a [`UiMsg`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use iphone_link_video::d3d11_context::{ensure_com_mta_initialized, D3d11Nv12VramRing, LiveD3d11Gpu};
use iphone_link_video::mf_decoder::{LiveMfVideoDecoder, VideoCodecKind};
use phone_engine::{Command, DeviceInfo, Engine, Event, State, Stats};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Posted to the window when a new frame is in the ring.
pub const WM_APP_FRAME: u32 = WM_APP + 1;
/// Posted to the window when a [`UiMsg`] is waiting.
pub const WM_APP_MSG: u32 = WM_APP + 2;

pub enum UiMsg {
    State(State),
    Device(DeviceInfo),
    /// Once per second: the engine's numbers plus frames decoded in that second.
    Stats { engine: Stats, decoded: u32 },
    Error(String),
    /// The iPhone was locked or unlocked.
    Locked(bool),
    /// Nothing is arriving from the iPhone; the picture is frozen.
    Stalled(bool),
}

pub struct DecodeThread {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl DecodeThread {
    pub fn spawn(
        engine: Engine,
        gpu: Arc<LiveD3d11Gpu>,
        ring: Arc<D3d11Nv12VramRing>,
        hwnd: HWND,
        ui: Sender<UiMsg>,
        frame_posted: Arc<AtomicBool>,
        audio: Option<SyncSender<Vec<u8>>>,
    ) -> DecodeThread {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let hwnd_raw = hwnd.0 as isize;
        let handle = std::thread::Builder::new()
            .name("video-decode".into())
            .spawn(move || {
                let _ = ensure_com_mta_initialized();
                let hwnd = HWND(hwnd_raw as _);
                run(engine, gpu, ring, hwnd, ui, frame_posted, audio, stop2)
            })
            .expect("decode thread");
        DecodeThread { stop, handle: Some(handle) }
    }

    /// Stop decoding and shut the engine down (ends the phone session).
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for DecodeThread {
    fn drop(&mut self) {
        self.stop();
    }
}

fn post(hwnd: HWND, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
    }
}

// The thread's whole state, handed over once at spawn; a struct would only rename it.
#[allow(clippy::too_many_arguments)]
fn run(
    engine: Engine,
    gpu: Arc<LiveD3d11Gpu>,
    ring: Arc<D3d11Nv12VramRing>,
    hwnd: HWND,
    ui: Sender<UiMsg>,
    frame_posted: Arc<AtomicBool>,
    audio: Option<SyncSender<Vec<u8>>>,
    stop: Arc<AtomicBool>,
) {
    let t0 = Instant::now();
    let mut decoder: Option<LiveMfVideoDecoder> = None;
    let mut decoder_failed = false;
    let mut decoded_this_second = 0u32;
    let mut errors_in_a_row = 0u32;
    let mut last_kf_request = Instant::now() - Duration::from_secs(10);

    let send = |m: UiMsg| {
        let _ = ui.send(m);
        post(hwnd, WM_APP_MSG);
    };
    let mut request_keyframe = |engine: &Engine| {
        if last_kf_request.elapsed() > Duration::from_millis(500) {
            engine.send(Command::RequestKeyframe);
            last_kf_request = Instant::now();
        }
    };

    while !stop.load(Ordering::Relaxed) {
        let Some(ev) = engine.recv_timeout(Duration::from_millis(100)) else { continue };
        match ev {
            Event::Video { data, keyframe } => {
                if decoder_failed {
                    continue;
                }
                if decoder.is_none() {
                    if !keyframe {
                        request_keyframe(&engine);
                        continue;
                    }
                    match LiveMfVideoDecoder::new(gpu.clone(), VideoCodecKind::Hevc) {
                        Ok(d) => decoder = Some(d),
                        Err(e) => {
                            decoder_failed = true;
                            send(UiMsg::Error(format!("This PC cannot decode the iPhone's video: {e}")));
                            continue;
                        }
                    }
                }
                let dec = decoder.as_mut().unwrap();
                let pts = t0.elapsed().as_micros() as u64;
                match dec.feed_access_unit(&data, pts, keyframe, false, None, &ring) {
                    Ok(st) => {
                        errors_in_a_row = 0;
                        if st.frames_emitted > 0 {
                            decoded_this_second += st.frames_emitted;
                            if !frame_posted.swap(true, Ordering::AcqRel) {
                                post(hwnd, WM_APP_FRAME);
                            }
                        }
                    }
                    Err(_) => {
                        errors_in_a_row += 1;
                        request_keyframe(&engine);
                        if errors_in_a_row >= 8 {
                            // Start over from the next keyframe with a fresh decoder.
                            decoder = None;
                            errors_in_a_row = 0;
                        }
                    }
                }
            }
            Event::Audio(au) => {
                if let Some(a) = &audio {
                    let _ = a.try_send(au);
                }
            }
            Event::State(s) => {
                if s != State::Streaming {
                    // A new session brings new parameter sets; start clean.
                    decoder = None;
                    decoder_failed = false;
                }
                send(UiMsg::State(s));
            }
            Event::Device(d) => send(UiMsg::Device(d)),
            Event::Stats(s) => {
                send(UiMsg::Stats { engine: s, decoded: decoded_this_second });
                decoded_this_second = 0;
            }
            Event::Error(e) => send(UiMsg::Error(e)),
            Event::Notice(_) => {}
            Event::Locked(l) => send(UiMsg::Locked(l)),
            Event::Stalled(s) => send(UiMsg::Stalled(s)),
        }
    }
    drop(decoder);
    drop(engine);
}
