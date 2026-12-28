//! Mit dem System starten.

/// So gestartet öffnet sich kein Browser.
pub const FLAG: &str = "--autostart";

pub fn enabled() -> bool {
    false
}

pub fn set(_on: bool) -> Result<(), String> {
    Err("Noch nicht portiert".into())
}
