//! Zwischenablage: Text einfügen, Merkplätze.

use std::path::Path;

/// Mehr wird nicht gemerkt.
pub const MAX_CHARS: usize = 100_000;

pub fn read() -> Result<Option<String>, String> {
    Err("Noch nicht portiert".into())
}

pub fn paste(_text: &str) -> Result<(), String> {
    Err("Noch nicht portiert".into())
}

pub fn sharex(_task: &str) -> Result<(), String> {
    Err("Noch nicht portiert".into())
}

pub fn sharex_upload(_file: &Path) -> Result<(), String> {
    Err("Noch nicht portiert".into())
}
