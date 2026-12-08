//! First-time setup: the Developer Disk Image.
//!
//! The screen, touch and button services live on Apple's Developer Disk
//! Image. On iOS 27 it is a cryptex that stays installed across restarts, so
//! this runs once per iPhone. Xcode installs it on a Mac; on Windows we fetch
//! the same Apple files that Xcode ships from the public DeveloperDiskImage
//! repository (also used by pymobiledevice3 and iPhone Link), have Apple's
//! signing server (TSS) personalise them for this iPhone, and install them
//! over cryptexd. The iPhone only accepts the image with Apple's signature,
//! so a damaged or altered download is refused rather than installed.

use std::path::PathBuf;

use idevice::{
    cryptexd::{install_ddi, installed_ddi, Cryptex1Assets},
    rsd::RsdHandshake,
    tcp::handle::AdapterHandle,
};

/// Present only once the Developer Disk Image is installed.
const DISPLAY_SERVICE: &str = "com.apple.coredevice.displayservice";

const SOURCE: &str = "https://raw.githubusercontent.com/doronz88/DeveloperDiskImage/main/PersonalizedImages/Xcode_iOS_DDI_Cryptex";
const MANIFEST: &str = "BuildManifest.plist";
const IMAGE: &str = "Image.dmg";
const TRUSTCACHE: &str = "Image.dmg.trustcache";
const INFO: &str = "Image.dmg.cryptex_info";
const ROOT_HASH: &str = "Image.dmg.root_hash";

/// Whether the iPhone still needs the Developer Disk Image.
pub fn needed(handshake: &RsdHandshake) -> bool {
    !handshake.services.contains_key(DISPLAY_SERVICE)
}

/// `%LOCALAPPDATA%\ohpane\ddi`, so a second iPhone needs no new download.
fn cache_dir() -> PathBuf {
    crate::default_wifi_pairing_path().with_file_name("ddi")
}

/// The five files, from the cache or downloaded into it (about 17 MB).
async fn fetch() -> Result<[Vec<u8>; 5], String> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut out: [Vec<u8>; 5] = Default::default();
    for (slot, name) in out.iter_mut().zip([MANIFEST, IMAGE, TRUSTCACHE, INFO, ROOT_HASH]) {
        let path = dir.join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            if !bytes.is_empty() {
                *slot = bytes;
                continue;
            }
        }
        let res = idevice::http::get(format!("{SOURCE}/{name}"))
            .await
            .map_err(|e| format!("download of {name} failed ({e:?}). Check the internet connection."))?;
        if res.status != 200 || res.body.is_empty() {
            return Err(format!("download of {name} failed (HTTP {}).", res.status));
        }
        // Write then rename, so an interrupted download is never mistaken
        // for a complete file.
        let part = path.with_extension("part");
        std::fs::write(&part, &res.body).and_then(|_| std::fs::rename(&part, &path)).map_err(|e| format!("cannot save {name}: {e}"))?;
        *slot = res.body;
    }
    Ok(out)
}

async fn assets() -> Result<Cryptex1Assets, String> {
    let [manifest, image, trustcache, info, root_hash] = fetch().await?;
    let manifest: plist::Dictionary = plist::from_bytes(&manifest).map_err(|e| format!("bad {MANIFEST}: {e}"))?;
    let identity = idevice::tss::select_cryptex_build_identity(&manifest)
        .map_err(|e| format!("{MANIFEST} has no Developer Disk Image Cryptex ({e:?})"))?
        .clone();
    Ok(Cryptex1Assets::from_parts(image, trustcache, info, root_hash, identity))
}

/// Installs the Developer Disk Image. `Ok(true)` when installed now (the
/// caller reconnects to see the new services), `Ok(false)` when the iPhone
/// already had it.
pub async fn install(adapter: &mut AdapterHandle, handshake: &mut RsdHandshake) -> Result<bool, String> {
    if installed_ddi(adapter, handshake).await.ok().flatten().is_some() {
        return Ok(false);
    }
    let assets = assets().await?;
    install_ddi(adapter, handshake, &assets)
        .await
        .map_err(|e| format!("installing the Developer Disk Image failed ({e:?})"))?;
    Ok(true)
}

/// Everything up to the install itself: download, read the iPhone's
/// identifiers and nonce. For testing on an iPhone that has the image.
pub async fn dry_run(adapter: &mut AdapterHandle, handshake: &mut RsdHandshake) -> Result<String, String> {
    use idevice::{cryptexd::CryptexdClient, RsdService};
    let assets = assets().await?;
    let domain = assets.nonce_domain().map_err(|e| format!("{e:?}"))?;
    let ids = CryptexdClient::connect_rsd(adapter, handshake)
        .await
        .map_err(|e| format!("{e:?}"))?
        .read_personalization_identifiers()
        .await
        .map_err(|e| format!("{e:?}"))?;
    let nonce = CryptexdClient::connect_rsd(adapter, handshake)
        .await
        .map_err(|e| format!("{e:?}"))?
        .cryptex_nonce(domain)
        .await
        .map_err(|e| format!("{e:?}"))?;
    // Apple's signing server answers without changing anything on the iPhone.
    let mut request = idevice::tss::TSSRequest::new();
    request.add_cryptex1_tags(&assets.build_identity, &ids, &nonce).map_err(|e| format!("{e:?}"))?;
    let response = request.send().await.map_err(|e| format!("TSS: {e:?}"))?;
    let ticket = response
        .as_dictionary()
        .and_then(|d| d.get("Cryptex1,Ticket").or_else(|| d.get("ApImg4Ticket")))
        .and_then(|v| v.as_data())
        .map(|t| t.len());
    let installed = installed_ddi(adapter, handshake).await.map_err(|e| format!("{e:?}"))?;
    Ok(format!(
        "assets ok: image {} bytes; nonce domain {domain}; {} identifier keys; nonce {} bytes; TSS ticket {ticket:?} bytes; installed now: {installed:?}",
        assets.image.len(),
        ids.len(),
        nonce.len()
    ))
}
