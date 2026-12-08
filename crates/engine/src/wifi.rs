//! Wireless connection: pair once over USB, then find the iPhone on the
//! Wi-Fi with Bonjour and open the same CoreDevice tunnel over the network.
//!
//! Flow adapted from `tools/src/pair_rsd_ios.rs` and
//! `tools/src/remotepairing_lockdown.rs` in jkcoxson/idevice
//! (Copyright Jackson Coxson, MIT licence).

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};

use idevice::{
    lockdown::LockdownClient,
    provider::{IdeviceProvider, UsbmuxdProvider},
    remote_pairing::{
        connect_tls_psk_tunnel_native, PeerDevice, RemotePairingClient,
        RemotePairingLockdownService, RpPairingFile, RpPairingSocket,
    },
    rsd::RsdHandshake,
    tcp::{adapter::Adapter, handle::AdapterHandle},
    IdeviceService,
};
use tokio::net::TcpStream;

use crate::DeviceInfo;

/// Start of the error when the iPhone removed this PC from Paired Computers.
/// The app shows it on the "not connected" screen.
pub const FORGOTTEN: &str = "This iPhone removed ohpane from its paired computers. Plug it in once with a cable to pair again.";

/// The name this computer pairs as. The pairing file's identifier is derived
/// from it, so it must stay the same between pairing and connecting.
pub const HOST_NAME: &str = "ohpane";

const SERVICE: &str = "_remotepairing._tcp.local";

/// Pair over USB without a prompt and save the pairing record. Also turns on
/// the iPhone's "connect over Wi-Fi" switch so it advertises itself.
/// Returns the iPhone's name.
pub async fn pair_over_usb(provider: &UsbmuxdProvider, path: &Path) -> Result<String, String> {
    // Same switch as Finder's "Show this iPhone when on Wi-Fi".
    let mut lockdown = LockdownClient::connect(provider).await.map_err(|e| format!("lockdown: {e:?}"))?;
    let pairing = provider.get_pairing_file().await.map_err(|e| format!("USB pairing record: {e:?}"))?;
    lockdown.start_session(&pairing).await.map_err(|e| format!("lockdown session: {e:?}"))?;
    lockdown
        .set_value("EnableWifiConnections", true.into(), Some("com.apple.mobile.wireless_lockdown"))
        .await
        .map_err(|e| format!("enable Wi-Fi connections: {e:?}"))?;
    let mut info = DeviceInfo::default();
    for (key, slot) in [("DeviceName", &mut info.name), ("ProductType", &mut info.product_type), ("ProductVersion", &mut info.ios_version)] {
        *slot = lockdown.get_value(Some(key), None).await.ok().and_then(|v| v.as_string().map(str::to_owned)).unwrap_or_default();
    }

    let service = RemotePairingLockdownService::connect(provider)
        .await
        .map_err(|e| format!("remote pairing service: {e:?}"))?;
    let mut client = service.into_client(HOST_NAME).map_err(|e| format!("{e:?}"))?;
    let mut file = RpPairingFile::generate(HOST_NAME);
    // Over the trusted USB link there is no PIN; the callback never runs.
    client
        .connect(&mut file, async || "000000".to_string())
        .await
        .map_err(|e| format!("pairing failed: {e:?}"))?;
    if file.alt_irk().is_none() {
        return Err("pairing finished without the Bonjour key; unplug, replug and try again".into());
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    file.write_to_file(path).await.map_err(|e| format!("save pairing: {e:?}"))?;
    let _ = std::fs::write(info_path(path), format!("{}
{}
{}
", info.name, info.product_type, info.ios_version));
    Ok(info.name)
}

/// Name, model and iOS version saved next to the pairing file at pairing time.
fn info_path(path: &Path) -> std::path::PathBuf {
    path.with_extension("device.txt")
}

/// What the iPhone is, for a Wi-Fi session: model and iOS version from the
/// RSD handshake when it has them, else from pairing time; the name only
/// from pairing time (RSD does not carry it).
pub fn device_info(path: &Path, handshake: &RsdHandshake) -> DeviceInfo {
    let saved = std::fs::read_to_string(info_path(path)).unwrap_or_default();
    let mut lines = saved.lines().map(str::to_owned);
    let mut info = DeviceInfo {
        name: lines.next().unwrap_or_default(),
        product_type: lines.next().unwrap_or_default(),
        ios_version: lines.next().unwrap_or_default(),
    };
    let prop = |k: &str| handshake.properties.get(k).and_then(|v| v.as_string()).filter(|s| !s.is_empty()).map(str::to_owned);
    if let Some(p) = prop("ProductType") {
        info.product_type = p;
    }
    if let Some(v) = prop("OSVersion").or_else(|| prop("ProductVersion")) {
        info.ios_version = v;
    }
    info
}

/// Over USB, whether the iPhone still accepts the saved Wi-Fi pairing. It
/// does not after the user removes this PC under Settings > Developer >
/// Paired Computers. Errors other than a clear "no" count as accepted, so a
/// flaky check never replaces a good pairing.
pub async fn still_paired(provider: &UsbmuxdProvider, path: &Path) -> bool {
    let Ok(mut file) = RpPairingFile::read_from_file(path).await else { return false };
    let Ok(service) = RemotePairingLockdownService::connect(provider).await else { return true };
    let Ok(mut client) = service.into_client(HOST_NAME) else { return true };
    if client.attempt_pair_verify().await.is_err() {
        return true;
    }
    client.validate_pairing(&mut file).await.is_ok()
}

/// An open wireless tunnel. Keep it alive for as long as the session runs:
/// the control connection closing may end the tunnel.
pub struct WifiLink {
    pub adapter: AdapterHandle,
    pub handshake: RsdHandshake,
    /// The pairing connection that asked for the tunnel.
    pub control: Box<dyn std::any::Any + Send>,
}

/// Find our iPhone on the network and open the tunnel to it.
pub async fn connect(path: &Path) -> Result<WifiLink, String> {
    let mut file = RpPairingFile::read_from_file(path)
        .await
        .map_err(|e| format!("No Wi-Fi pairing yet ({e:?}). Pair once over USB first."))?;
    let irk = file.alt_irk().map(<[u8]>::to_vec).ok_or("The Wi-Fi pairing file has no Bonjour key; pair again over USB.")?;

    let found = tokio::task::spawn_blocking(move || discover(&irk, Duration::from_secs(3)))
        .await
        .map_err(|e| format!("{e}"))?;
    let Some(svc) = found else {
        return Err("iPhone not found on this Wi-Fi. Wake it and make sure it is on the same network.".into());
    };

    let (stream, address) = connect_any(&svc.addrs, svc.port)
        .await
        .ok_or_else(|| format!("Found the iPhone at {:?} but could not reach it (the network may block devices from talking to each other).", svc.addrs))?;
    let mut rpc = RemotePairingClient::new(RpPairingSocket::new(stream), HOST_NAME);
    rpc.attempt_pair_verify().await.map_err(|e| format!("pair-verify start: {e:?}"))?;
    // Never fall back to a fresh pairing here: that would need a PIN prompt.
    rpc.validate_pairing(&mut file)
        .await
        .map_err(|e| format!("{FORGOTTEN} ({e:?})"))?;
    let port = rpc.create_tcp_listener().await.map_err(|e| format!("tunnel listener: {e:?}"))?;

    let mut tunnel_addr = address; // keeps the IPv6 scope
    tunnel_addr.set_port(port);
    let tunnel_stream = TcpStream::connect(tunnel_addr).await.map_err(|e| format!("tunnel connect: {e}"))?;
    let _ = tunnel_stream.set_nodelay(true);
    let tunnel = connect_tls_psk_tunnel_native(tunnel_stream, rpc.encryption_key())
        .await
        .map_err(|e| format!("tunnel handshake: {e:?}"))?;
    let info = tunnel.info.clone();
    let our_ip: IpAddr = info.client_address.parse().map_err(|e| format!("tunnel address: {e}"))?;
    let their_ip: IpAddr = info.server_address.parse().map_err(|e| format!("tunnel address: {e}"))?;
    let mut adapter = Adapter::new(Box::new(tunnel.into_inner()), our_ip, their_ip);
    adapter.set_mss((info.mtu as usize).min(8192) - 60);
    let mut adapter = adapter.to_async_handle();
    let rsd = adapter.connect(info.server_rsd_port).await.map_err(|e| format!("RSD connect: {e:?}"))?;
    let handshake = RsdHandshake::new(rsd).await.map_err(|e| format!("RSD handshake: {e:?}"))?;
    Ok(WifiLink { adapter, handshake, control: Box::new(rpc) })
}

async fn connect_any(addrs: &[IpAddr], port: u16) -> Option<(TcpStream, SocketAddr)> {
    // IPv4 first: link-local IPv6 needs the right interface scope.
    let mut sorted: Vec<SocketAddr> = addrs.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
    sorted.sort_by_key(|a| a.is_ipv6());
    for a in sorted {
        let a = match a {
            SocketAddr::V6(v6) if v6.ip().is_unicast_link_local() => {
                SocketAddr::V6(SocketAddrV6::new(*v6.ip(), port, 0, wifi_scope_id().unwrap_or(0)))
            }
            other => other,
        };
        if let Ok(Ok(s)) = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(a)).await {
            let _ = s.set_nodelay(true);
            return Some((s, a));
        }
    }
    None
}

/// The interface index of the adapter that carries our default IPv4 route,
/// used as the scope for link-local IPv6 addresses.
fn wifi_scope_id() -> Option<u32> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect((Ipv4Addr::new(224, 0, 0, 251), 5353)).ok()?;
    let local = probe.local_addr().ok()?.ip();
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("(Get-NetIPAddress -IPAddress {local}).InterfaceIndex")])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

// ---------------------------------------------------------------- mDNS ---

#[derive(Debug, Default, Clone)]
pub struct Found {
    pub port: u16,
    pub addrs: Vec<IpAddr>,
}

/// Browse `_remotepairing._tcp` and return the one service whose TXT auth tag
/// was made with our pairing's key. Other people's devices are ignored and
/// never contacted.
pub fn discover(alt_irk: &[u8], timeout: Duration) -> Option<Found> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    let _ = sock.set_multicast_ttl_v4(255);
    sock.set_read_timeout(Some(Duration::from_millis(300))).ok()?;
    let start = Instant::now();
    let mut last_query = None::<Instant>;
    let mut ours: Option<String> = None; // instance name
    let mut records = Records::default();
    let mut buf = [0u8; 9000];
    while start.elapsed() < timeout {
        if last_query.is_none_or(|t| t.elapsed() > Duration::from_millis(1000)) {
            let q = match &ours {
                // Ask for our instance's address directly once it is known.
                Some(inst) => query(&[(inst.as_str(), 33), (inst.as_str(), 16)]),
                None => query(&[(SERVICE, 12)]),
            };
            let _ = sock.send_to(&q, (Ipv4Addr::new(224, 0, 0, 251), 5353));
            if let Some(host) = ours.as_ref().and_then(|i| records.srv_target(i)) {
                let _ = sock.send_to(&query(&[(host.as_str(), 1), (host.as_str(), 28)]), (Ipv4Addr::new(224, 0, 0, 251), 5353));
            }
            last_query = Some(Instant::now());
        }
        let Ok((n, _)) = sock.recv_from(&mut buf) else { continue };
        records.add(&buf[..n]);
        if ours.is_none() {
            ours = records.matching_instance(alt_irk);
        }
        if let Some(inst) = &ours {
            if let Some(found) = records.resolve(inst) {
                return Some(found);
            }
        }
    }
    None
}

fn query(qs: &[(&str, u16)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 0, 0, 0, qs.len() as u8, 0, 0, 0, 0, 0, 0]);
    for (name, ty) in qs {
        for part in name.split('.').filter(|p| !p.is_empty()) {
            out.push(part.len() as u8);
            out.extend_from_slice(part.as_bytes());
        }
        out.push(0);
        out.extend_from_slice(&ty.to_be_bytes());
        out.extend_from_slice(&0x8001u16.to_be_bytes()); // IN, unicast reply wanted
    }
    out
}

#[derive(Default)]
struct Records {
    ptr: Vec<String>,
    srv: Vec<(String, u16, String)>,
    txt: Vec<(String, Vec<(String, String)>)>,
    addr: Vec<(String, IpAddr)>,
}

impl Records {
    fn add(&mut self, pkt: &[u8]) {
        let _ = parse(pkt, self);
    }

    fn matching_instance(&self, irk: &[u8]) -> Option<String> {
        self.txt.iter().find_map(|(name, kv)| {
            if !name.to_ascii_lowercase().ends_with(SERVICE) {
                return None;
            }
            let get = |k: &str| kv.iter().find(|(kk, _)| kk.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str());
            let (id, tag) = (get("identifier")?, get("authTag")?);
            PeerDevice::validate_auth_tag(irk, id, tag).then(|| name.clone())
        })
    }

    fn srv_target(&self, inst: &str) -> Option<String> {
        self.srv.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(inst)).map(|(_, _, t)| t.clone())
    }

    fn resolve(&self, inst: &str) -> Option<Found> {
        let (_, port, target) = self.srv.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(inst))?;
        let addrs: Vec<IpAddr> = self.addr.iter().filter(|(h, _)| h.eq_ignore_ascii_case(target)).map(|(_, a)| *a).collect();
        (!addrs.is_empty()).then_some(Found { port: *port, addrs })
    }
}

fn read_name(p: &[u8], mut off: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut end = None;
    for _ in 0..128 {
        let len = *p.get(off)? as usize;
        if len == 0 {
            off += 1;
            break;
        }
        if len & 0xC0 == 0xC0 {
            let ptr = ((len & 0x3F) << 8) | *p.get(off + 1)? as usize;
            end.get_or_insert(off + 2);
            off = ptr;
            continue;
        }
        labels.push(String::from_utf8_lossy(p.get(off + 1..off + 1 + len)?).into_owned());
        off += 1 + len;
    }
    Some((labels.join("."), end.unwrap_or(off)))
}

fn parse(p: &[u8], r: &mut Records) -> Option<()> {
    let count = |i: usize| u16::from_be_bytes([p[i], p[i + 1]]) as usize;
    if p.len() < 12 {
        return None;
    }
    let (qd, rr) = (count(4), count(6) + count(8) + count(10));
    let mut off = 12;
    for _ in 0..qd {
        off = read_name(p, off)?.1 + 4;
    }
    for _ in 0..rr {
        let (name, o) = read_name(p, off)?;
        let h = p.get(o..o + 10)?;
        let ty = u16::from_be_bytes([h[0], h[1]]);
        let len = u16::from_be_bytes([h[8], h[9]]) as usize;
        let d = o + 10;
        let rd = p.get(d..d + len)?;
        match ty {
            12 => r.ptr.push(read_name(p, d)?.0),
            33 if len >= 6 => r.srv.push((name, u16::from_be_bytes([rd[4], rd[5]]), read_name(p, d + 6)?.0)),
            16 => {
                let mut kv = Vec::new();
                let mut i = 0;
                while i < rd.len() {
                    let l = rd[i] as usize;
                    let s = String::from_utf8_lossy(rd.get(i + 1..i + 1 + l).unwrap_or_default()).into_owned();
                    if let Some((k, v)) = s.split_once('=') {
                        kv.push((k.to_string(), v.to_string()));
                    }
                    i += 1 + l;
                }
                r.txt.push((name, kv));
            }
            1 if len == 4 => r.addr.push((name, IpAddr::from([rd[0], rd[1], rd[2], rd[3]]))),
            28 if len == 16 => r.addr.push((name, IpAddr::from(<[u8; 16]>::try_from(rd).ok()?))),
            _ => {}
        }
        off = d + len;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_roundtrips_through_parser() {
        let q = query(&[(SERVICE, 12)]);
        let (name, end) = read_name(&q, 12).unwrap();
        assert_eq!(name, SERVICE);
        assert_eq!(end + 4, q.len());
    }
}
