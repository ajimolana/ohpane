//! iPhone audio on the PC: AAC-ELD access units from the engine are decoded
//! by zlaac.dll (FFmpeg, LGPL; copied next to ohpane.exe) and played with
//! upstream's WASAPI shared-mode renderer.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use iphone_link_audio::{NativeWasapiRenderer, ZlAacLib};

/// AudioSpecificConfig of the USB screen session: AAC-ELD, 48 kHz, stereo,
/// 480-sample frames. (Upstream's AirPlay default F8 E8 50 00 is 44.1 kHz.)
const ASC: [u8; 4] = [0xF8, 0xE6, 0x50, 0x00];
const RATE: u32 = 48_000;
const CH: usize = 2;
/// Samples (both channels) per millisecond.
const PER_MS: usize = RATE as usize / 1000 * CH;
const PREBUFFER_MS: usize = 40;
/// Beyond this the oldest audio is dropped, so the delay cannot grow.
const MAX_QUEUE_MS: usize = 150;
/// Volume steps, as on the iPhone.
pub const VOLUME_STEPS: u32 = 16;

/// Gain for a volume step: squared, so each step sounds about as big as the
/// last (loudness is heard logarithmically).
fn gain(step: u32) -> f32 {
    let v = step.min(VOLUME_STEPS) as f32 / VOLUME_STEPS as f32;
    v * v
}

pub fn dll_path() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("zlaac.dll"))
}

/// A sample louder than this (about -40 dBFS) means something is playing.
const SOUND_THRESHOLD: u16 = 330;

#[derive(Default)]
pub struct AudioStats {
    pub packets: AtomicU32,
    pub errors: AtomicU32,
    pub underruns: AtomicU32,
    pub dropped_ms: AtomicU32,
}

pub struct AudioThread {
    tx: SyncSender<Vec<u8>>,
    pub enabled: Arc<AtomicBool>,
    /// PC volume, 0..=VOLUME_STEPS; applied as the sound is played.
    pub volume: Arc<AtomicU32>,
    pub stats: Arc<AudioStats>,
    /// Set by the app while it waits for the first real sound of a session;
    /// the audio thread clears it and calls `on_sound` when that sound comes.
    pub armed: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

struct Decoder {
    lib: ZlAacLib,
    ctx: *mut std::ffi::c_void,
}

impl Decoder {
    fn open(path: &std::path::Path) -> Result<Decoder, String> {
        let lib = ZlAacLib::load(path)?;
        let ctx = unsafe { (lib.open)(ASC.as_ptr(), ASC.len() as i32, RATE as i32, CH as i32, RATE as i32) };
        if ctx.is_null() {
            return Err("zlaac could not open an AAC-ELD decoder".into());
        }
        Ok(Decoder { lib, ctx })
    }

    /// Interleaved stereo samples for one access unit.
    fn decode(&mut self, au: &[u8], out: &mut Vec<i16>) -> bool {
        let start = out.len();
        out.resize(start + 8192 * CH, 0);
        let n = unsafe { (self.lib.decode)(self.ctx, au.as_ptr(), au.len() as i32, out[start..].as_mut_ptr(), (8192 * CH) as i32) };
        if n < 0 {
            out.truncate(start);
            return false;
        }
        // zl_aac_decode returns frames per channel (480 per packet at
        // 100 packets/s = 48 000 frames/s), not total samples.
        out.truncate(start + n as usize * CH);
        true
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { (self.lib.close)(self.ctx) };
    }
}

impl AudioThread {
    /// Fails when zlaac.dll is missing or unusable; video keeps working.
    pub fn spawn(enabled: bool, volume: u32, on_sound: Box<dyn Fn() + Send>) -> Result<AudioThread, String> {
        let path = dll_path().ok_or("no exe folder")?;
        // Load once here so a missing DLL is reported right away.
        drop(Decoder::open(&path)?);
        let (tx, rx) = sync_channel::<Vec<u8>>(64);
        let enabled = Arc::new(AtomicBool::new(enabled));
        let stats = Arc::new(AudioStats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let volume = Arc::new(AtomicU32::new(volume.min(VOLUME_STEPS)));
        let armed = Arc::new(AtomicBool::new(false));
        let (e2, v2, s2, st2, a2) = (enabled.clone(), volume.clone(), stats.clone(), stop.clone(), armed.clone());
        let handle = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || run(path, rx, e2, v2, s2, st2, a2, on_sound))
            .map_err(|e| e.to_string())?;
        Ok(AudioThread { tx, enabled, volume, stats, armed, stop, handle: Some(handle) })
    }

    /// Never blocks the caller; if the audio thread is behind, the packet is dropped.
    pub fn sender(&self) -> SyncSender<Vec<u8>> {
        self.tx.clone()
    }
}

impl Drop for AudioThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    path: PathBuf,
    rx: Receiver<Vec<u8>>,
    enabled: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    stats: Arc<AudioStats>,
    stop: Arc<AtomicBool>,
    armed: Arc<AtomicBool>,
    on_sound: Box<dyn Fn() + Send>,
) {
    let mut dec: Option<Decoder> = None;
    let mut out: Option<NativeWasapiRenderer> = None;
    let mut queue: VecDeque<i16> = VecDeque::new();
    let mut pcm = Vec::new();
    let mut playing = false;

    while !stop.load(Ordering::Relaxed) {
        let packet = match rx.recv_timeout(Duration::from_millis(5)) {
            Ok(p) => Some(p),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        if !enabled.load(Ordering::Relaxed) {
            // Off: release the sound device and the decoder.
            if out.is_some() {
                out = None;
                dec = None;
                queue.clear();
                playing = false;
            }
            continue;
        }

        if let Some(p) = packet {
            if dec.is_none() {
                dec = Decoder::open(&path).ok();
            }
            if let Some(d) = dec.as_mut() {
                pcm.clear();
                if d.decode(&p, &mut pcm) {
                    stats.packets.fetch_add(1, Ordering::Relaxed);
                    // The iPhone sends silence too; only real sound counts.
                    if armed.load(Ordering::Relaxed) && pcm.iter().any(|s| s.unsigned_abs() > SOUND_THRESHOLD) {
                        armed.store(false, Ordering::Relaxed);
                        on_sound();
                    }
                    queue.extend(pcm.iter().copied());
                } else {
                    stats.errors.fetch_add(1, Ordering::Relaxed);
                }
            }
            if queue.len() > MAX_QUEUE_MS * PER_MS {
                let extra = queue.len() - PREBUFFER_MS * PER_MS;
                let extra = extra - extra % CH;
                queue.drain(..extra);
                stats.dropped_ms.fetch_add((extra / PER_MS) as u32, Ordering::Relaxed);
            }
        }

        if out.is_none() && !queue.is_empty() {
            match NativeWasapiRenderer::open_default_shared(RATE, CH as u16) {
                Ok(r) => out = Some(r),
                Err(e) => {
                    eprintln!("audio output: {e}");
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }
        let Some(o) = out.as_mut() else { continue };
        if !playing && queue.len() >= PREBUFFER_MS * PER_MS {
            playing = true;
        }
        if playing {
            if queue.is_empty() {
                stats.underruns.fetch_add(1, Ordering::Relaxed);
                playing = false;
                continue;
            }
            // The queue keeps the decoded sound; the volume is applied only
            // to what is written now, so a change is heard within a few ms.
            let g = gain(volume.load(Ordering::Relaxed));
            let chunk: Vec<i16> = queue.iter().take(4800 * CH).map(|&s| (s as f32 * g) as i16).collect();
            match o.write_pcm_s16le(&chunk) {
                Ok(frames) => {
                    queue.drain(..frames * CH);
                }
                Err(e) => {
                    // The device changed (headphones unplugged etc.): reopen.
                    eprintln!("audio output: {e}");
                    out = None;
                    playing = false;
                }
            }
        }
    }
}
