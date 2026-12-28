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

/// Länge einer Videodatei laut ffprobe
fn duration(file: &Path) -> Result<Duration, String> {
    let out = crate::tools::run("ffprobe", &["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", &file.to_string_lossy()])?;
    let secs: f64 = out.trim().parse().map_err(|_| format!("keine Länge in {}", file.display()))?;
    Ok(Duration::from_secs_f64(secs.max(0.0)))
}

/// Schreibt die letzten `seconds` von `src` nach `dst` und gibt die Länge des Clips zurück.
/// Ist `src` kürzer, kommt alles hinein. `src` bleibt unverändert. Ohne Neukodieren:
/// Der Schnitt liegt am Schlüsselbild davor, der Clip ist also eher etwas länger.
pub fn trim(src: &Path, dst: &Path, seconds: u32) -> Result<Duration, String> {
    let res = (|| {
        let total = duration(src)?;
        if total <= Duration::from_secs(seconds as u64) {
            std::fs::copy(src, dst).map_err(|e| e.to_string())?;
            return Ok(total);
        }
        let (from, to, back) = (src.to_string_lossy(), dst.to_string_lossy(), format!("-{seconds}"));
        crate::tools::run(
            "ffmpeg",
            &["-y", "-v", "error", "-sseof", &back, "-i", &from, "-map", "0", "-c", "copy", "-avoid_negative_ts", "make_zero", "-movflags", "+faststart", &to],
        )?;
        duration(dst)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(dst);
    }
    res.map_err(|e| format!("Clip: {e}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let n = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        // Leerzeichen wie in „OBS Aufnahmen“: Argumente dürfen nie durch eine Shell.
        let d = std::env::temp_dir().join(format!("raku clip test {n} {:?}", std::thread::current().id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Video wie aus dem Replay-Puffer: H.264 mit B-Frames, ein Schlüsselbild pro Sekunde, AAC-Ton.
    fn make_video(file: &Path, secs: u32) {
        let d = format!("testsrc=size=160x90:rate=30:duration={secs}");
        let a = format!("sine=duration={secs}");
        crate::tools::run(
            "ffmpeg",
            &["-y", "-v", "error", "-f", "lavfi", "-i", &d, "-f", "lavfi", "-i", &a, "-c:v", "libx264", "-g", "30", "-bf", "2", "-c:a", "aac", &file.to_string_lossy()],
        )
        .unwrap();
    }

    fn probe(file: &Path, what: &str) -> String {
        crate::tools::run("ffprobe", &["-v", "error", "-show_entries", what, "-of", "csv=p=0", &file.to_string_lossy()]).unwrap()
    }

    #[test]
    fn names_clip_with_length() {
        let t = chrono::NaiveDate::from_ymd_opt(2026, 12, 26).unwrap().and_hms_opt(21, 4, 3).unwrap();
        assert_eq!(clip_name(&t, 30), "Clip 2026-12-26 21-04-03 (30 s).mp4");
        assert_eq!(clip_name(&t, 180), "Clip 2026-12-26 21-04-03 (180 s).mp4");
    }

    #[test]
    fn only_four_lengths() {
        assert!([15, 30, 60, 180].into_iter().all(valid_length));
        assert!(!valid_length(0) && !valid_length(45) && !valid_length(181));
    }

    #[test]
    fn trims_to_last_seconds_without_reencoding() {
        let d = dir();
        let (src, dst) = (d.join("Replay 1.mp4"), d.join("Clip 1.mp4"));
        make_video(&src, 20);
        let got = trim(&src, &dst, 15).unwrap();
        // Geschnitten wird am Schlüsselbild davor: mindestens 15 s, höchstens eine Sekunde mehr.
        assert!(got >= Duration::from_millis(14900) && got <= Duration::from_millis(16200), "{got:?}");
        assert_eq!(probe(&dst, "stream=codec_name"), probe(&src, "stream=codec_name"));
        let start: f64 = probe(&dst, "format=start_time").parse().unwrap();
        assert!(start.abs() < 0.1, "{start}");
        assert!(src.exists());
    }

    #[test]
    fn shorter_buffer_keeps_everything() {
        let d = dir();
        let (src, dst) = (d.join("kurz.mp4"), d.join("Clip kurz.mp4"));
        make_video(&src, 10);
        let got = trim(&src, &dst, 15).unwrap();
        assert!(got >= Duration::from_millis(9900), "{got:?}");
    }

    #[test]
    fn second_press_waits_for_first() {
        let flag = AtomicBool::new(false);
        let b = Busy::start(&flag);
        assert!(Busy::start(&flag).is_none());
        drop(b);
        assert!(Busy::start(&flag).is_some());
    }

    #[test]
    fn finish_trims_and_removes_replay() {
        let d = dir();
        let raw = d.join("Replay 2026.mp4");
        make_video(&raw, 20);
        let (file, err) = finish(&raw, 15, "Clip x (15 s).mp4");
        assert_eq!((file, err), (d.join("Clip x (15 s).mp4"), None));
        assert!(d.join("Clip x (15 s).mp4").exists() && !raw.exists());
    }

    #[test]
    fn finish_renames_full_length() {
        let d = dir();
        let raw = d.join("Replay voll.mp4");
        std::fs::write(&raw, b"ganzer puffer").unwrap();
        let (file, err) = finish(&raw, 180, "Clip y (180 s).mp4");
        assert_eq!((file.clone(), err), (d.join("Clip y (180 s).mp4"), None));
        assert_eq!(std::fs::read(file).unwrap(), b"ganzer puffer");
    }

    #[test]
    fn finish_keeps_replay_when_trim_fails() {
        let d = dir();
        let raw = d.join("Replay kaputt.mp4");
        std::fs::write(&raw, b"kein video").unwrap();
        let (file, err) = finish(&raw, 30, "Clip z (30 s).mp4");
        assert_eq!(file, raw);
        assert!(err.unwrap().starts_with("Clip:"));
        assert!(raw.exists() && !d.join("Clip z (30 s).mp4").exists());
    }

    #[test]
    fn broken_file_fails_and_keeps_source() {
        let d = dir();
        let (bad, out) = (d.join("kaputt.mp4"), d.join("aus.mp4"));
        std::fs::write(&bad, b"kein video").unwrap();
        assert!(trim(&bad, &out, 15).unwrap_err().starts_with("Clip:"));
        assert_eq!(std::fs::read(&bad).unwrap(), b"kein video");
        assert!(!out.exists());
    }
}
