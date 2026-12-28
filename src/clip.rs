//! Clips: schneidet aus der Datei des OBS-Replay-Puffers die letzten Sekunden heraus,
//! ohne neu zu kodieren, und benennt das Ergebnis.

use chrono::{Datelike, NaiveDateTime, Timelike};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub fn valid_length(seconds: u32) -> bool {
    matches!(seconds, 15 | 30 | 60 | 180)
}

/// Dateiname aus der Ortszeit, z. B. `Clip 2026-12-26 21-04-03 (30 s).mp4`.
pub fn clip_name(t: &NaiveDateTime, seconds: u32) -> String {
    format!(
        "Clip {:04}-{:02}-{:02} {:02}-{:02}-{:02} ({seconds} s).mp4",
        t.year(),
        t.month(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

pub fn now_local() -> NaiveDateTime {
    chrono::Local::now().naive_local()
}

/// Schreibt die letzten `seconds` von `src` nach `dst` und gibt die Länge des Clips zurück.
/// Ist `src` kürzer, kommt alles hinein. `src` bleibt unverändert.
pub fn trim(_src: &Path, _dst: &Path, _seconds: u32) -> Result<Duration, String> {
    Err("Clip: noch nicht portiert".into())
}

/// Sperre gegen einen zweiten Clip, solange einer läuft; gibt sie beim Verlassen frei.
pub struct Busy<'a>(&'a AtomicBool);

impl<'a> Busy<'a> {
    pub fn start(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Busy(flag))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Macht aus der gespeicherten Puffer-Datei `raw` den Clip `name` daneben.
/// Gibt die Datei zum Hochladen zurück; scheitert das Zuschneiden, ist das `raw` samt Grund.
pub fn finish(raw: &Path, seconds: u32, name: &str) -> (PathBuf, Option<String>) {
    let dst = raw.with_file_name(name);
    if seconds >= 180 {
        return match std::fs::rename(raw, &dst) {
            Ok(()) => (dst, None),
            Err(e) => (raw.into(), Some(format!("Clip: {e}"))),
        };
    }
    match trim(raw, &dst, seconds) {
        Ok(_) => {
            let _ = std::fs::remove_file(raw);
            (dst, None)
        }
        Err(e) => (raw.into(), Some(e)),
    }
}
