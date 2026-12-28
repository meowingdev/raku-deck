//! Zwischenablage: Text einfügen, Merkplätze.

use std::path::Path;

/// Mehr wird nicht gemerkt.
pub const MAX_CHARS: usize = 100_000;

const TEXT: &str = "text/plain;charset=utf-8";

/// Nur Text; None, wenn nichts oder nur ein Bild kopiert ist.
pub fn read() -> Result<Option<String>, String> {
    let types = match crate::tools::run("wl-paste", &["--list-types"]) {
        Ok(t) => t,
        Err(e) if e.contains("Nothing is copied") || e.contains("No selection") => return Ok(None),
        Err(e) => return Err(e),
    };
    if !types.lines().any(|t| t.starts_with("text/") || t == "UTF8_STRING" || t == "STRING") {
        return Ok(None);
    }
    match crate::tools::run("wl-paste", &["--no-newline", "--type", "text"]) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.contains("Nothing is copied") || e.contains("No selection") => Ok(None),
        Err(e) => Err(e),
    }
}

/// wl-copy bleibt im Hintergrund, bis jemand anderes kopiert. Seine Ausgabe darf deshalb an
/// keiner Pipe hängen, sonst wartete das Deck auf ihn.
pub fn write(text: &str) -> Result<(), String> {
    write_as(text.as_bytes(), TEXT)
}

pub fn write_as(data: &[u8], mime: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { crate::tools::missing("wl-copy") } else { e.to_string() })?;
    let mut stdin = child.stdin.take().expect("stdin ist umgeleitet");
    let written = stdin.write_all(data);
    drop(stdin);
    let status = child.wait().map_err(|e| e.to_string())?;
    written.map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err("Zwischenablage ließ sich nicht setzen".into()) }
}

static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn paste(text: &str) -> Result<(), String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let before = read()?;
    write(text)?;
    let sent = crate::actions::hotkey("ctrl+v");
    // Das Zielprogramm holt sich den Text erst, wenn es an der Reihe ist.
    std::thread::sleep(std::time::Duration::from_millis(400));
    if let Some(before) = before {
        write(&before)?;
    }
    sent
}

pub fn sharex(_task: &str) -> Result<(), String> {
    Err("Noch nicht portiert".into())
}

pub fn sharex_upload(_file: &Path) -> Result<(), String> {
    Err("Noch nicht portiert".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "braucht Wayland-Sitzung, ändert kurz die Zwischenablage"]
    fn text_round_trip() {
        let before = read().unwrap();
        write("Raku ✓ äöü\nzweite Zeile").unwrap();
        assert_eq!(read().unwrap().as_deref(), Some("Raku ✓ äöü\nzweite Zeile"));
        if let Some(b) = before {
            write(&b).unwrap();
        }
    }
}
