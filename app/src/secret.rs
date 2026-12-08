//! The unlock PIN, encrypted with Windows DPAPI (only this Windows user can
//! decrypt it) in %LOCALAPPDATA%\ohpane\pin.bin. The PIN is never logged.
//! The old app's %LOCALAPPDATA%\iPhoneLink\ is never read or written.

use std::path::PathBuf;

use windows::core::w;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("ohpane"))
}

fn pin_path() -> Option<PathBuf> {
    data_dir().map(|d| d.join("pin.bin"))
}

/// Only 4 to 32 digits are accepted (iPhone numeric passcodes).
pub fn valid_pin(pin: &str) -> bool {
    (4..=32).contains(&pin.len()) && pin.chars().all(|c| c.is_ascii_digit())
}

fn blob_bytes(b: &CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let v = unsafe { std::slice::from_raw_parts(b.pbData, b.cbData as usize) }.to_vec();
    unsafe {
        let _ = LocalFree(Some(HLOCAL(b.pbData as _)));
    }
    v
}

fn protect(plain: &[u8]) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: plain.len() as u32, pbData: plain.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe { CryptProtectData(&input, w!("ohpane PIN"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }.ok()?;
    Some(blob_bytes(&out))
}

fn unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: cipher.len() as u32, pbData: cipher.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe { CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }.ok()?;
    Some(blob_bytes(&out))
}

pub fn save_pin(pin: &str) -> Result<(), String> {
    if !valid_pin(pin) {
        return Err("The PIN must be 4 to 32 digits.".into());
    }
    let path = pin_path().ok_or("No LOCALAPPDATA folder.")?;
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| format!("Could not create the data folder: {e}"))?;
    let cipher = protect(pin.as_bytes()).ok_or("Windows could not encrypt the PIN.")?;
    std::fs::write(&path, cipher).map_err(|e| format!("Could not save the PIN: {e}"))
}

pub fn load_pin() -> Option<String> {
    let cipher = std::fs::read(pin_path()?).ok()?;
    let plain = String::from_utf8(unprotect(&cipher)?).ok()?;
    valid_pin(&plain).then_some(plain)
}

pub fn remove_pin() -> std::io::Result<()> {
    match pin_path() {
        Some(p) if p.exists() => std::fs::remove_file(p),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip() {
        let c = protect(b"123456").unwrap();
        assert_ne!(c, b"123456");
        assert_eq!(unprotect(&c).unwrap(), b"123456");
    }

    #[test]
    fn pin_rules() {
        assert!(valid_pin("1234") && valid_pin("123456"));
        assert!(!valid_pin("123") && !valid_pin("12a4") && !valid_pin(""));
    }
}
