//! Connection lifecycle: find the iPhone, open the tunnel and the screen
//! session, pump media, send RTCP feedback, retry when it ends.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use idevice::{
    core_device::{
        build_frame_ack, build_keyframe_request, build_liveness, build_rctl,
        hid::{IndigoHidClient, UniversalHidServiceClient},
        is_rtcp, HevcDepacketizer, ReportBlock, RtpPacket,
    },
    amfi::AmfiClient,
    core_device_proxy::CoreDeviceProxy,
    notification_proxy::RemoteNotificationProxyClient,
    lockdown::LockdownClient,
    provider::{IdeviceProvider, UsbmuxdProvider},
    rsd::RsdHandshake,
    tcp::handle::AdapterHandle,
    usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdConnection},
    IdeviceService, RsdService,
};
use tokio::sync::mpsc as tmpsc;

use crate::input::{self, Indigo, Touch};
use crate::media::{self, AUDIO_SENDER_PORT, VIDEO_SENDER_PORT};
use crate::{ddi, wifi};
use crate::{Command, DeviceInfo, Event, State, Stats, Transport};

const CNAME: &str = "ohpane";

/// Darwin notifications about the lock and the screen.
const WATCHED: &[&str] = &[
    "com.apple.springboard.lockstate",
    "com.apple.springboard.lockcomplete",
    "com.apple.springboard.hasBlankedScreen",
    "com.apple.mobile.keybagd.lock_status",
];

enum Exit {
    Shutdown,
    Ended(String),
}

pub async fn run(transport: Transport, mut cmd_rx: tmpsc::UnboundedReceiver<Command>, ev: mpsc::Sender<Event>) {
    let mut last_state = None;
    let mut set_state = |s: State, ev: &mpsc::Sender<Event>| {
        if last_state != Some(s) {
            last_state = Some(s);
            let _ = ev.send(Event::State(s));
        }
    };
    let mut last_error = String::new();
    loop {
        set_state(State::Searching, &ev);
        // While idle, only Shutdown matters.
        while let Ok(cmd) = cmd_rx.try_recv() {
            if matches!(cmd, Command::Shutdown) {
                return;
            }
        }
        let opened = match &transport {
            Transport::Usb => open_usb(&ev, &mut set_state).await,
            Transport::Wifi(path) => open_wifi(path, &ev).await,
            // USB when the cable is in; otherwise Wi-Fi, once a Wi-Fi pairing exists.
            Transport::Auto(path) => match find_device().await {
                Ok(provider) => {
                    // First time on the cable: also pair for Wi-Fi, so the
                    // cable is optional from then on. A failure is not fatal.
                    // Pair again if the iPhone forgot this PC (Paired Computers).
                    if !path.exists() || !wifi::still_paired(&provider, path).await {
                        if let Err(e) = wifi::pair_over_usb(&provider, path).await {
                            let _ = ev.send(Event::Error(format!("Wi-Fi setup skipped: {e}")));
                        }
                    }
                    open_usb(&ev, &mut set_state).await
                }
                Err(usb) if !path.exists() => Err(usb),
                Err(_) => open_wifi(path, &ev).await,
            },
        };
        let (mut adapter, mut handshake, _keep) = match opened {
            Ok(o) => o,
            Err(e) => {
                if e != last_error {
                    let _ = ev.send(Event::Error(e.clone()));
                    last_error = e;
                }
                tokio::time::sleep(Duration::from_millis(800)).await;
                continue;
            }
        };
        // First time on this iPhone: install the Developer Disk Image, then
        // connect again to see the services it brings.
        if ddi::needed(&handshake) {
            set_state(State::Connecting, &ev);
            let _ = ev.send(Event::Error(crate::PREPARING_IPHONE.into()));
            match ddi::install(&mut adapter, &mut handshake).await {
                Ok(true) => {
                    last_error.clear();
                    continue;
                }
                Ok(false) => {}
                Err(e) => {
                    let msg = format!("Could not prepare the iPhone: {e}");
                    let _ = ev.send(Event::Error(msg.clone()));
                    last_error = msg;
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
            }
        }
        match run_session(&mut adapter, &mut handshake, &mut cmd_rx, &ev, &mut set_state).await {
            Exit::Shutdown => return,
            Exit::Ended(msg) => {
                let _ = ev.send(Event::Error(msg.clone()));
                last_error = msg;
                set_state(State::Disconnected, &ev);
                tokio::time::sleep(Duration::from_millis(800)).await;
            }
        }
    }
}

pub(crate) async fn find_device() -> Result<UsbmuxdProvider, String> {
    let mut mux = UsbmuxdConnection::default()
        .await
        .map_err(|_| "The Apple USB service is not running. Install or open Apple Devices (Microsoft Store) or iTunes.".to_string())?;
    let devs = mux.get_devices().await.map_err(|e| format!("Could not list devices: {e:?}"))?;
    let dev = devs
        .iter()
        .find(|d| d.connection_type == Connection::Usb)
        .ok_or_else(|| "No iPhone found over USB. If it is plugged in, unplug it and plug it back in, then unlock it.".to_string())?;
    Ok(dev.to_provider(UsbmuxdAddr::default(), "ohpane"))
}

/// The screen needs Developer Mode. On an iPhone that has never met a
/// developer tool its switch is hidden, so ask the iPhone to show it (AMFI's
/// "reveal"), then tell the user where it is. An unclear answer lets the
/// connection go ahead: the screen service gives its own error if it fails.
async fn check_developer_mode(provider: &UsbmuxdProvider) -> Result<(), String> {
    let Ok(mut amfi) = AmfiClient::connect(provider).await else { return Ok(()) };
    match amfi.get_developer_mode_status().await {
        Ok(false) => {
            // Reveal again on each try; it only makes the switch visible.
            if let Ok(mut amfi) = AmfiClient::connect(provider).await {
                let _ = amfi.reveal_developer_mode_option_in_ui().await;
            }
            Err(crate::DEVELOPER_MODE_OFF.to_string())
        }
        _ => Ok(()),
    }
}

async fn device_info(provider: &UsbmuxdProvider) -> Option<DeviceInfo> {
    let mut lockdown = LockdownClient::connect(provider).await.ok()?;
    let pairing = provider.get_pairing_file().await.ok()?;
    lockdown.start_session(&pairing).await.ok()?;
    let name = get_string(&mut lockdown, "DeviceName").await;
    let product_type = get_string(&mut lockdown, "ProductType").await;
    let ios_version = get_string(&mut lockdown, "ProductVersion").await;
    Some(DeviceInfo { name, product_type, ios_version })
}

async fn get_string(lockdown: &mut LockdownClient, key: &str) -> String {
    lockdown
        .get_value(Some(key), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) async fn diagnose(wifi_path: &std::path::Path) -> Result<String, String> {
    use idevice::{cryptexd::CryptexdClient, mobile_image_mounter::ImageMounter};
    let (ev, _rx) = mpsc::channel();
    let (mut adapter, mut handshake, _keep) = match find_device().await {
        Ok(_) => open_usb(&ev, &mut |_, _| {}).await?,
        Err(_) => open_wifi(wifi_path, &ev).await?,
    };
    let mut out = String::new();
    let mut names: Vec<&String> = handshake.services.keys().collect();
    names.sort();
    out += &format!("{} RSD services
", names.len());
    for n in names.iter().filter(|n| n.contains("display") || n.contains("hid") || n.contains("dt.") || n.contains("coredevice")) {
        out += &format!("  {n}
");
    }
    match CryptexdClient::connect_rsd(&mut adapter, &mut handshake).await {
        Ok(c) => match c.copy_installed().await {
            Ok(list) => {
                out += &format!("cryptexes installed: {}
", list.len());
                for c in list {
                    out += &format!("  {} {}
", c.identifier, c.version);
                }
            }
            Err(e) => out += &format!("cryptexd copy-installed failed: {e:?}
"),
        },
        Err(e) => out += &format!("cryptexd not reachable: {e:?}
"),
    }
    match ImageMounter::connect_rsd(&mut adapter, &mut handshake).await {
        Ok(mut m) => match m.copy_devices().await {
            Ok(list) => out += &format!("mounted images: {}
{list:#?}
", list.len()),
            Err(e) => out += &format!("image mounter copy_devices failed: {e:?}
"),
        },
        Err(e) => out += &format!("image mounter not reachable: {e:?}
"),
    }
    out += &match ddi::dry_run(&mut adapter, &mut handshake).await {
        Ok(r) => format!("ddi dry run: {r}
"),
        Err(e) => format!("ddi dry run failed: {e}
"),
    };
    Ok(out)
}

type Opened = (AdapterHandle, RsdHandshake, Option<Box<dyn std::any::Any + Send>>);

async fn open_wifi(path: &std::path::Path, ev: &mpsc::Sender<Event>) -> Result<Opened, String> {
    let link = wifi::connect(path).await?;
    let _ = ev.send(Event::Device(wifi::device_info(path, &link.handshake)));
    Ok((link.adapter, link.handshake, Some(link.control)))
}

/// Find the iPhone over USB and open the CoreDevice tunnel to it.
async fn open_usb(
    ev: &mpsc::Sender<Event>,
    set_state: &mut impl FnMut(State, &mpsc::Sender<Event>),
) -> Result<Opened, String> {
    let provider = find_device().await?;
    check_developer_mode(&provider).await?;
    set_state(State::Connecting, ev);
    if let Some(info) = device_info(&provider).await {
        let _ = ev.send(Event::Device(info));
    }
    let proxy = CoreDeviceProxy::connect(&provider)
        .await
        .map_err(|e| format!("Could not open the CoreDevice tunnel ({e:?}). Unlock the iPhone and tap Trust if asked."))?;
    let rsd_port = proxy.tunnel_info().server_rsd_port;
    let adapter = proxy.create_software_tunnel().map_err(|e| format!("Tunnel failed: {e:?}"))?;
    let mut adapter = adapter.to_async_handle();
    let stream = adapter.connect(rsd_port).await.map_err(|e| format!("RSD connect failed: {e:?}"))?;
    let handshake = RsdHandshake::new(stream).await.map_err(|e| format!("RSD handshake failed: {e:?}"))?;
    Ok((adapter, handshake, None))
}

async fn run_session(
    adapter: &mut AdapterHandle,
    handshake: &mut RsdHandshake,
    cmd_rx: &mut tmpsc::UnboundedReceiver<Command>,
    ev: &mpsc::Sender<Event>,
    set_state: &mut impl FnMut(State, &mpsc::Sender<Event>),
) -> Exit {
    let session = match media::start(adapter, handshake).await {
        Ok(s) => s,
        Err(e) => return Exit::Ended(e),
    };
    let media::ScreenSession { mut client, audio_udp, video_udp, our_ssrc } = session;

    // HID only works while the media stream holds dtuhidd's auth gate open, and
    // backboardd needs a moment to re-match the surfaces.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let indigo = IndigoHidClient::connect_rsd(adapter, handshake).await;
    let touch = UniversalHidServiceClient::connect_rsd(adapter, handshake).await;
    let (input_tx, input_rx) = tmpsc::unbounded_channel::<Command>();
    match (indigo, touch) {
        (Ok(i), Ok(t)) => {
            tokio::spawn(input_task(i, t, input_rx, ev.clone()));
        }
        (i, t) => {
            let _ = ev.send(Event::Error(format!(
                "Input is not available (indigo: {}, touch: {}). Video still works.",
                i.err().map(|e| format!("{e:?}")).unwrap_or_else(|| "ok".into()),
                t.err().map(|e| format!("{e:?}")).unwrap_or_else(|| "ok".into())
            )));
        }
    }
    // Lock and screen changes, relayed by the iPhone. Optional.
    if let Ok(mut n) = RemoteNotificationProxyClient::connect_rsd(adapter, handshake).await {
        if n.observe_notifications(WATCHED).await.is_ok() {
            let (tx, rx) = tmpsc::unbounded_channel();
            tokio::spawn(async move {
                while let Ok(name) = n.receive_notification().await {
                    if tx.send(name).is_err() {
                        break;
                    }
                }
            });
            tokio::spawn(lock_watch(rx, ev.clone()));
        }
    }
    set_state(State::Streaming, ev);

    let mut depack = HevcDepacketizer::new();
    let mut au: Vec<u8> = Vec::new();
    let mut au_ts: Option<u32> = None;
    let mut video_ssrc = 0u32;
    let mut audio_ssrc = 0u32;
    let mut video_base: Option<u16> = None;
    let mut video_high = 0u16;
    let mut audio_high = 0u16;
    let mut frames_total: u32 = 0;
    let mut fir_seq = 1u8;
    let mut want_keyframe = true;
    let begin = Instant::now();
    let mut sec = Stats::default();
    let mut sec_bytes = 0u64;
    let mut rctl = tokio::time::interval(Duration::from_millis(50));
    let mut every_sec = tokio::time::interval(Duration::from_secs(1));
    let mut last_rx = Instant::now();
    // The iPhone sends 20-60 datagrams a second even when the screen is still
    // or off, so silence means the link is down. Short dropouts are ridden
    // out (the tunnel's TCP resends); only a long one ends the session.
    let mut stalled = false;
    let mut stall_check = tokio::time::interval(Duration::from_millis(250));

    let exit = loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                None | Some(Command::Shutdown) => break Exit::Shutdown,
                Some(Command::RequestKeyframe) => want_keyframe = true,
                Some(other) => { let _ = input_tx.send(other); }
            },
            dg = video_udp.recv() => {
                let dg = match dg {
                    Ok(d) => d,
                    Err(e) => break Exit::Ended(format!("The iPhone disconnected ({e}).")),
                };
                note_rx(&mut last_rx, &mut sec);
                if is_rtcp(&dg.data) { continue; }
                let Some(pkt) = RtpPacket::parse(&dg.data) else { continue };
                video_ssrc = pkt.ssrc;
                sec_bytes += dg.data.len() as u64;
                let base = *video_base.get_or_insert(pkt.sequence_number);
                let rel = pkt.sequence_number.wrapping_sub(base);
                if rel < 0x8000 && rel > video_high { video_high = rel; }
                // A new timestamp means the previous picture is complete.
                if au_ts.is_some_and(|t| t != pkt.timestamp) && !au.is_empty() {
                    emit_frame(&mut au, au_ts.unwrap(), ev, &video_udp, our_ssrc, &mut frames_total, &mut sec).await;
                }
                au_ts = Some(pkt.timestamp);
                depack.push(pkt.sequence_number, pkt.timestamp, pkt.payload);
                au.extend_from_slice(&depack.take_output());
                if pkt.marker && !au.is_empty() {
                    emit_frame(&mut au, pkt.timestamp, ev, &video_udp, our_ssrc, &mut frames_total, &mut sec).await;
                    au_ts = None;
                }
            },
            dg = audio_udp.recv() => {
                let dg = match dg {
                    Ok(d) => d,
                    Err(e) => break Exit::Ended(format!("The iPhone disconnected ({e}).")),
                };
                note_rx(&mut last_rx, &mut sec);
                if is_rtcp(&dg.data) { continue; }
                if let Some(pkt) = RtpPacket::parse(&dg.data) {
                    audio_ssrc = pkt.ssrc;
                    audio_high = pkt.sequence_number;
                    sec.audio_packets += 1;
                    if !pkt.payload.is_empty() {
                        let _ = ev.send(Event::Audio(pkt.payload.to_vec()));
                    }
                }
            },
            _ = rctl.tick() => {
                if video_ssrc != 0 {
                    let clock = (begin.elapsed().as_millis() & 0xffff) as u16;
                    let _ = video_udp.send_to(VIDEO_SENDER_PORT, build_rctl(our_ssrc, clock, frames_total as u16, video_high)).await;
                    if want_keyframe {
                        want_keyframe = false;
                        let block = ReportBlock { source_ssrc: video_ssrc, highest_seq: video_high as u32, ..Default::default() };
                        let req = build_keyframe_request(our_ssrc, CNAME, video_ssrc, &[block], fir_seq);
                        fir_seq = fir_seq.wrapping_add(1);
                        let _ = video_udp.send_to(VIDEO_SENDER_PORT, req).await;
                    }
                }
            },
            _ = stall_check.tick() => {
                let quiet = last_rx.elapsed();
                if quiet >= STALL_GIVE_UP {
                    break Exit::Ended("Lost the connection to the iPhone. Reconnecting...".into());
                }
                if !stalled && quiet >= STALL_SHOW {
                    stalled = true;
                    let _ = ev.send(Event::Stalled(true));
                } else if stalled && quiet < STALL_SHOW {
                    stalled = false;
                    want_keyframe = true;
                    let _ = ev.send(Event::Stalled(false));
                }
            },
            _ = every_sec.tick() => {
                if video_ssrc != 0 {
                    let block = ReportBlock { source_ssrc: video_ssrc, highest_seq: video_high as u32, ..Default::default() };
                    let _ = video_udp.send_to(VIDEO_SENDER_PORT, build_liveness(our_ssrc, CNAME, &[block])).await;
                }
                if audio_ssrc != 0 {
                    let block = ReportBlock { source_ssrc: audio_ssrc, highest_seq: audio_high as u32, ..Default::default() };
                    let _ = audio_udp.send_to(AUDIO_SENDER_PORT, build_liveness(our_ssrc ^ 1, CNAME, &[block])).await;
                }
                sec.video_kbps = (sec_bytes * 8 / 1000) as u32;
                sec.quiet_ms = sec.quiet_ms.max(last_rx.elapsed().as_millis() as u32);
                let _ = ev.send(Event::Stats(sec));
                sec = Stats::default();
                sec_bytes = 0;
            },
        }
    };
    drop(input_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), client.stop_media_stream()).await;
    exit
}

/// Silence long enough to tell the user the picture is frozen.
const STALL_SHOW: Duration = Duration::from_millis(2000);
/// Silence long enough to give up on the session and reconnect.
const STALL_GIVE_UP: Duration = Duration::from_secs(15);

fn note_rx(last_rx: &mut Instant, sec: &mut Stats) {
    sec.rx_packets += 1;
    sec.quiet_ms = sec.quiet_ms.max(last_rx.elapsed().as_millis() as u32);
    *last_rx = Instant::now();
}

/// Turn the relayed notifications into lock changes. Locking sends
/// `lockcomplete` and then `lockstate`; unlocking sends `lockstate` alone, so
/// a `lockstate` with no `lockcomplete` around it means unlocked.
async fn lock_watch(mut rx: tmpsc::UnboundedReceiver<String>, ev: mpsc::Sender<Event>) {
    let mut last_complete: Option<Instant> = None;
    let mut unlock_at: Option<tokio::time::Instant> = None;
    loop {
        let deadline = unlock_at.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600));
        tokio::select! {
            name = rx.recv() => {
                let Some(name) = name else { break };
                let now = Instant::now();
                if name.ends_with("springboard.lockcomplete") {
                    last_complete = Some(now);
                    unlock_at = None;
                    let _ = ev.send(Event::Locked(true));
                } else if name.ends_with("springboard.lockstate")
                    && !last_complete.is_some_and(|t| now - t < Duration::from_secs(1))
                {
                    // Wait a little in case lockcomplete comes second.
                    unlock_at = Some(tokio::time::Instant::now() + Duration::from_millis(400));
                }
                if ev.send(Event::Notice(name)).is_err() {
                    break;
                }
            }
            _ = tokio::time::sleep_until(deadline), if unlock_at.is_some() => {
                unlock_at = None;
                let _ = ev.send(Event::Locked(false));
            }
        }
    }
}

async fn emit_frame(
    au: &mut Vec<u8>,
    ts: u32,
    ev: &mpsc::Sender<Event>,
    video_udp: &idevice::tcp::handle::UdpSocketHandle,
    our_ssrc: u32,
    frames_total: &mut u32,
    sec: &mut Stats,
) {
    let data = std::mem::take(au);
    let keyframe = is_keyframe(&data);
    *frames_total = frames_total.wrapping_add(1);
    sec.fps += 1;
    if keyframe {
        sec.keyframes += 1;
    }
    let _ = video_udp.send_to(VIDEO_SENDER_PORT, build_frame_ack(our_ssrc, ts)).await;
    let _ = ev.send(Event::Video { data, keyframe });
}

/// True if the Annex-B access unit holds an IRAP picture (HEVC NAL types 16-21).
pub(crate) fn is_keyframe(au: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < au.len() {
        if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1 {
            let t = (au[i + 3] >> 1) & 0x3F;
            if (16..=21).contains(&t) {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

async fn input_task(mut indigo: Indigo, mut touch: Touch, mut rx: tmpsc::UnboundedReceiver<Command>, ev: mpsc::Sender<Event>) {
    let mut wheel = input::WheelFinger::default();
    let mut pending: Option<Command> = None;
    loop {
        let cmd = if let Some(c) = pending.take() {
            Some(c)
        } else if wheel.active() {
            tokio::select! {
                c = rx.recv() => c,
                _ = tokio::time::sleep(wheel.lift_after().saturating_sub(wheel.idle())) => {
                    if wheel.idle() >= wheel.lift_after() {
                        if let Err(e) = wheel.lift(&mut touch, false).await {
                            let _ = ev.send(Event::Error(format!("Input failed: {e:?}")));
                        }
                    }
                    continue;
                }
            }
        } else {
            rx.recv().await
        };
        let Some(cmd) = cmd else { break };
        // Anything else first lifts the wheel finger.
        if wheel.active() && !matches!(cmd, Command::Scroll { .. } | Command::ScrollRelease) {
            let _ = wheel.lift(&mut touch, false).await;
        }
        let res = match cmd {
            Command::ScrollRelease => wheel.lift(&mut touch, true).await,
            Command::SilencePhone => input::volume_to_zero(&mut indigo).await,
            Command::Scroll { x, y, mut dx, mut dy, touchpad } => {
                // A touchpad sends many small steps: merge what has queued up
                // into one move so the finger never lags behind.
                while let Ok(next) = rx.try_recv() {
                    match next {
                        Command::Scroll { dx: ndx, dy: ndy, .. } => {
                            dx += ndx;
                            dy += ndy;
                        }
                        other => {
                            pending = Some(other);
                            break;
                        }
                    }
                }
                wheel.step(&mut touch, x, y, dx, dy, touchpad).await
            }
            Command::Touch { phase, x, y } => input::touch(&mut touch, phase, x, y).await,
            Command::Button(b) => input::button(&mut indigo, b).await,
            Command::Swipe(d) => input::swipe(&mut touch, d).await,
            Command::AppSwitcher => input::app_switcher(&mut indigo).await,
            Command::Unlock(pin) => input::unlock(&mut indigo, &mut touch, &pin.0).await,
            Command::Key { usage, shift } => input::key(&mut indigo, usage, shift).await,
            Command::Type(text) => {
                let mut r = Ok(());
                for c in text.chars() {
                    if let Some((u, s)) = input::ascii_to_usage(c) {
                        r = input::key(&mut indigo, u, s).await;
                        if r.is_err() {
                            break;
                        }
                    }
                }
                r
            }
            _ => Ok(()),
        };
        if let Err(e) = res {
            let _ = ev.send(Event::Error(format!("Input failed: {e:?}")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_keyframe;

    #[test]
    fn detects_idr() {
        assert!(is_keyframe(&[0, 0, 0, 1, 0x26, 0x01, 0xaa])); // IDR_W_RADL (19)
        assert!(!is_keyframe(&[0, 0, 0, 1, 0x02, 0x01, 0xaa])); // TRAIL_R (1)
    }
}
