//! Zwischenablage und ShareX: Text einfügen, Merkplätze, Aufnahmen auslösen.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};

const UNICODE_TEXT: u32 = 13;
/// Mehr gehört nicht auf eine Taste.
pub const MAX_CHARS: usize = 100_000;

/// Nur einer zur Zeit: Zwei schnelle Tipps dürfen sich nicht den Text vertauschen.
static BUSY: Mutex<()> = Mutex::new(());

struct Open;

impl Open {
    fn new() -> Result<Open, String> {
        // Andere Programme halten die Zwischenablage manchmal kurz offen.
        for _ in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Open);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err("Die Zwischenablage ist gerade belegt".into())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// None, wenn gerade kein Text in der Zwischenablage liegt.
pub fn read() -> Result<Option<String>, String> {
    let _open = Open::new()?;
    unsafe {
        let Ok(handle) = GetClipboardData(UNICODE_TEXT) else { return Ok(None) };
        let memory = HGLOBAL(handle.0);
        let data = GlobalLock(memory) as *const u16;
        if data.is_null() {
            return Ok(None);
        }
        let all = std::slice::from_raw_parts(data, GlobalSize(memory) / 2);
        let end = all.iter().position(|&c| c == 0).unwrap_or(all.len());
        let text = String::from_utf16_lossy(&all[..end]);
        let _ = GlobalUnlock(memory);
        Ok(Some(text))
    }
}

fn write(text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let _open = Open::new()?;
    let failed = || "Die Zwischenablage ließ sich nicht beschreiben".to_string();
    unsafe {
        EmptyClipboard().map_err(|_| failed())?;
        let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).map_err(|_| failed())?;
        let data = GlobalLock(memory) as *mut u16;
        if data.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(failed());
        }
        data.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
        let _ = GlobalUnlock(memory);
        // Nach Erfolg gehört der Speicher Windows.
        if SetClipboardData(UNICODE_TEXT, Some(HANDLE(memory.0))).is_err() {
            let _ = GlobalFree(Some(memory));
            return Err(failed());
        }
    }
    Ok(())
}

/// Fügt den Text ins aktive Fenster ein und legt den vorherigen Text zurück.
pub fn paste(text: &str) -> Result<(), String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let before = read()?;
    write(text)?;
    let sent = crate::actions::hotkey("ctrl+v");
    // Das Zielprogramm holt sich den Text erst, wenn es an der Reihe ist.
    std::thread::sleep(Duration::from_millis(400));
    if let Some(before) = before {
        write(&before)?;
    }
    sent
}

/// Die Aufgaben heißen wie in ShareX selbst.
pub const SHAREX_TASKS: [&str; 13] = [
    "RectangleRegion",
    "PrintScreen",
    "ActiveWindow",
    "ScrollingCapture",
    "ScreenRecorder",
    "ScreenRecorderGIF",
    "StopScreenRecording",
    "OCR",
    "ScreenColorPicker",
    "PinToScreen",
    "ClipboardUpload",
    "OpenHistory",
    "OpenScreenshotsFolder",
];

fn find_sharex() -> Option<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(|v| std::env::var_os(v)).map(PathBuf::from).find_map(|root| {
        ["ShareX/ShareX.exe", "Steam/steamapps/common/ShareX/ShareX.exe"].iter().map(|p| root.join(Path::new(p))).find(|p| p.is_file())
    })
}

pub fn sharex(task: &str) -> Result<(), String> {
    if !SHAREX_TASKS.contains(&task) {
        return Err(format!("Unbekannte ShareX-Aufgabe: {task}"));
    }
    let exe = find_sharex().ok_or("ShareX wurde auf diesem PC nicht gefunden")?;
    crate::actions::open(&exe.to_string_lossy(), &format!("-{task}"))
}

/// Lädt eine Datei mit dem Dateiziel von ShareX hoch (bei Nextcloud samt Link in der Zwischenablage).
pub fn sharex_upload(file: &Path) -> Result<(), String> {
    let exe = find_sharex().ok_or("ShareX wurde auf diesem PC nicht gefunden")?;
    crate::actions::open(&exe.to_string_lossy(), &format!("\"{}\"", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::DataExchange::EnumClipboardFormats;

    #[test]
    fn text_round_trip() {
        // Nur wenn dabei nichts verloren geht: leer oder reiner Text.
        let only_text = {
            let Ok(_open) = Open::new() else { return };
            let (mut format, mut plain) = (0, true);
            loop {
                format = unsafe { EnumClipboardFormats(format) };
                if format == 0 {
                    break plain;
                }
                plain &= [1, 7, UNICODE_TEXT, 16].contains(&format);
            }
        };
        if !only_text {
            eprintln!("übersprungen: Zwischenablage enthält mehr als Text");
            return;
        }
        let before = read().unwrap();
        write("Grüße ✓\r\nzweite Zeile").unwrap();
        let got = read().unwrap();
        write(before.as_deref().unwrap_or("")).unwrap();
        assert_eq!(got.as_deref(), Some("Grüße ✓\r\nzweite Zeile"));
    }

    #[test]
    fn unknown_sharex_task_is_refused() {
        assert!(sharex("Quatsch -x").is_err());
    }
}
