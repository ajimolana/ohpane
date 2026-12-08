//! Starting the CoreDevice screen session (audio first, then video, on one
//! clientSessionID).
//!
//! Adapted from `tools/src/coredevice_stream.rs` in jkcoxson/idevice
//! (Copyright 2026 Jackson Coxson, MIT licence).

use idevice::{
    core_device::{
        build_screen_audio_offer, build_screen_video_offer, build_start_audio_parameters,
        build_start_video_parameters, CallInfoBlob, DisplayServiceClient,
    },
    rsd::RsdHandshake,
    tcp::handle::{AdapterHandle, UdpSocketHandle},
    ReadWrite, RsdService,
};

/// What we (the controller) support. Device Hub sends 140 for screen sharing;
/// sending the device's own mask makes the negotiator produce a bad config.
const CLIENT_SUPPORTED_FEATURES: u64 = 140;

/// Ports the device sends from; RTCP feedback goes back to them.
pub const AUDIO_SENDER_PORT: u16 = 50000;
pub const VIDEO_SENDER_PORT: u16 = 50001;

pub struct ScreenSession {
    pub client: DisplayServiceClient<Box<dyn ReadWrite>>,
    pub audio_udp: UdpSocketHandle,
    pub video_udp: UdpSocketHandle,
    /// SSRC declared in the video offer; RTCP feedback must use it.
    pub our_ssrc: u32,
}

pub async fn start(adapter: &mut AdapterHandle, handshake: &mut RsdHandshake) -> Result<ScreenSession, String> {
    let mut client = DisplayServiceClient::connect_rsd(adapter, handshake)
        .await
        .map_err(|e| format!("The iPhone's display service is not available ({e:?}). Developer Mode may be off, or the developer disk image is not mounted yet."))?;

    // A stream left running by a session that never said goodbye (ohpane
    // killed, cable pulled, Wi-Fi gone) can keep the iPhone's capture
    // pipeline busy, and the Camera app then shows black until a restart.
    // Stop everything first; with nothing running this is a harmless no-op.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), client.stop_media_stream()).await;

    let audio_udp = adapter.bind_udp(0).await.map_err(|e| format!("bind audio port: {e:?}"))?;
    let video_udp = adapter.bind_udp(0).await.map_err(|e| format!("bind video port: {e:?}"))?;
    let receiver_ip = adapter.host_ip().to_string();
    let sender_ip = adapter.peer_ip().to_string();

    let call_info = CallInfoBlob {
        call_id: 0,
        client_version: 1,
        device_type: "Mac17,7".into(),
        framework_version: "2205.3.1".into(),
        os_version: "25F71".into(),
        device_name: None,
        audio_device_uid: None,
    };
    let client_session_id = uuid::Uuid::new_v4();

    let audio_call_id = uuid::Uuid::new_v4().to_string().to_uppercase();
    let audio_offer = build_screen_audio_offer(&audio_call_id, &call_info).map_err(|e| format!("audio offer: {e:?}"))?;
    let audio_params = build_start_audio_parameters(
        &receiver_ip,
        audio_udp.local_port(),
        &sender_ip,
        AUDIO_SENDER_PORT,
        audio_offer,
        CLIENT_SUPPORTED_FEATURES,
        client_session_id,
    );
    client.start_media_stream(audio_params).await.map_err(|e| format!("start audio: {e:?}"))?;

    let call_id = uuid::Uuid::new_v4().to_string().to_uppercase();
    let our_ssrc = uuid::Uuid::new_v4().as_u128() as u32;
    let offer = build_screen_video_offer(&call_id, &call_info, our_ssrc).map_err(|e| format!("video offer: {e:?}"))?;
    let params = build_start_video_parameters(
        &receiver_ip,
        video_udp.local_port(),
        &sender_ip,
        VIDEO_SENDER_PORT,
        offer,
        CLIENT_SUPPORTED_FEATURES,
        1,
        client_session_id,
    );
    client.start_media_stream(params).await.map_err(|e| format!("start video: {e:?}"))?;

    Ok(ScreenSession { client, audio_udp, video_udp, our_ssrc })
}
