//! Links the app icon into ohpane.exe and puts runtime/zlaac.dll (our AAC decoder over FFmpeg, built by
//! tools/zlaac/build.sh, not committed) next to ohpane.exe so PC audio works from the build folder.

use std::path::{Path, PathBuf};

fn main() {
    // The app icon as a COFF object with a .rsrc section, written by
    // assets/make_icon.py, so neither rc.exe nor windres is needed.
    let res = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("ohpane-icon.o");
    println!("cargo:rerun-if-changed=assets/ohpane-icon.o");
    println!("cargo:rustc-link-arg-bins={}", res.display());

    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime").join("zlaac.dll");
    println!("cargo:rerun-if-changed=runtime/zlaac.dll");
    if !src.exists() {
        println!("cargo:warning=runtime/zlaac.dll is missing: ohpane will run without PC audio");
        return;
    }
    // OUT_DIR = <target>/<triple>/<profile>/build/<pkg-hash>/out: the exe
    // lives in the parent of the "build" folder.
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    if let Some(profile_dir) = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(Path::parent) {
        let _ = std::fs::copy(&src, profile_dir.join("zlaac.dll"));
    }
}
