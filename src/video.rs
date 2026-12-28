//! Bewegter Hintergrund: macht aus einem GIF ein H.264-Video.
//! GIFs rechnet ein Tablet Bild für Bild auf dem Hauptprozessor, Videos auf einem eigenen Chip.

use std::path::Path;

const FAIL: &str = "Das GIF ließ sich nicht umwandeln";

pub fn is_gif(data: &[u8]) -> bool {
    data.starts_with(b"GIF8")
}

/// None: Das GIF hat nur ein Bild, da lohnt kein Video.
pub fn from_gif(_data: &[u8], _tmp: &Path) -> Result<Option<Vec<u8>>, String> {
    Err(format!("{FAIL}: noch nicht portiert"))
}
