//! Mit Windows starten: Eintrag unter HKCU\...\Run, braucht keine Adminrechte.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PCWSTR, w};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("Raku Deck");
/// So gestartet öffnet sich weder Browser noch Konsolenfenster.
pub const FLAG: &str = "--autostart";

pub fn enabled() -> bool {
    exists(RUN)
}

pub fn set(on: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    write(RUN, on.then(|| format!("\"{}\" {FLAG}", exe.display())))
}

fn exists(key: PCWSTR) -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, NAME, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

fn write(key: PCWSTR, value: Option<String>) -> Result<(), String> {
    let res = match value {
        Some(v) => {
            let v = HSTRING::from(v);
            let bytes = (v.len() as u32 + 1) * 2;
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, NAME, REG_SZ.0, Some(v.as_ptr().cast()), bytes) }
        }
        None if !exists(key) => return Ok(()),
        None => unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, NAME) },
    };
    res.ok().map_err(|_| "Autostart konnte nicht geändert werden".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_in_own_key() {
        let key = w!("Software\\raku-deck-test");
        write(key, Some("x".into())).unwrap();
        assert!(exists(key));
        write(key, None).unwrap();
        assert!(!exists(key));
        write(key, None).unwrap();
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, key);
        }
    }
}
