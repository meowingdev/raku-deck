//! Equalizer APO: schaltet `Include:`-Zeilen in config.txt an und aus und setzt den
//! obersten Preamp. Alle anderen Zeilen bleiben Byte für Byte erhalten.

use crate::audio::publish;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

pub enum Cmd {
    Set { name: String, on: bool },
    /// Schaltet das Preset allein an; ist es schon allein aktiv, geht es aus.
    Solo(String),
    Preamp(f32),
}

#[derive(Serialize, Default, PartialEq)]
struct State {
    installed: bool,
    preamp: Option<f32>,
    presets: Vec<Preset>,
}

#[derive(Serialize, PartialEq)]
struct Preset {
    name: String,
    on: bool,
    /// Steht in config.txt (sonst nur als Datei im Ordner).
    listed: bool,
    missing: bool,
    /// Größter positiver Preamp in dB, für die Lautstärkewarnung.
    boost: f32,
}

pub fn default_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RAKU_EQ_DIR") {
        return d.into();
    }
    let base = std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
    PathBuf::from(base).join(r"EqualizerAPO\config")
}

pub fn start(
    dir: PathBuf,
    backups: PathBuf,
    restart_editor: Arc<AtomicBool>,
    state: watch::Sender<Arc<str>>,
    errors: broadcast::Sender<String>,
) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    std::thread::spawn(move || {
        let config = dir.join("config.txt");
        let apo_dir = dir.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut backed_up = false;
        // Kurz warten, damit mehrere Tasten hintereinander nur einen Neustart auslösen.
        let mut restart_at: Option<Instant> = None;
        loop {
            publish(&state, &read_state(&dir));
            // Ohne Befehl jede Sekunde neu lesen, falls der Editor von APO etwas ändert.
            let wait = restart_at.map_or(Duration::from_secs(1), |t| t.saturating_duration_since(Instant::now()));
            match rx.recv_timeout(wait) {
                Ok(cmd) => match apply(&config, &backups, &mut backed_up, &cmd) {
                    Ok(true) if restart_editor.load(Ordering::Relaxed) => {
                        restart_at = Some(Instant::now() + Duration::from_millis(400));
                    }
                    Ok(_) => {}
                    Err(e) => drop(errors.send(format!("Equalizer: {e}"))),
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if restart_at.is_some_and(|t| t <= Instant::now()) {
                restart_at = None;
                if let Err(e) = crate::eqeditor::restart(&apo_dir) {
                    let _ = errors.send(format!("Equalizer: {e}"));
                }
            }
        }
    });
    tx
}

/// Ok(true), wenn config.txt geändert wurde.
fn apply(config: &Path, backups: &Path, backed_up: &mut bool, cmd: &Cmd) -> Result<bool, String> {
    let (text, utf8) = decode(&std::fs::read(config).map_err(|e| e.to_string())?);
    let new = match cmd {
        Cmd::Set { name, on } => set_preset(&text, name, *on, false),
        Cmd::Solo(name) => {
            let active: Vec<_> = includes(&text).into_iter().filter(|(_, on)| *on).collect();
            let only = !active.is_empty() && active.iter().all(|(n, _)| same(n, name));
            set_preset(&text, name, !only, true)
        }
        Cmd::Preamp(db) if db.is_finite() => set_preamp(&text, db.clamp(-30.0, 30.0)),
        Cmd::Preamp(_) => return Ok(false),
    };
    if new == text {
        return Ok(false);
    }
    if !*backed_up {
        std::fs::create_dir_all(backups).map_err(|e| e.to_string())?;
        let stamp = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs());
        std::fs::copy(config, backups.join(format!("config-{stamp}.txt"))).map_err(|e| e.to_string())?;
        *backed_up = true;
    }
    let bytes = encode(&new, utf8).ok_or("Name passt nicht zur Kodierung der config.txt")?;
    // Erst daneben schreiben, dann ersetzen: APO liest so nie eine halbe Datei.
    let tmp = config.with_extension("raku-tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, config).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(true)
}

/// UTF-8, sonst Latin-1 (jedes Byte = ein Zeichen, dadurch verlustfrei).
fn decode(bytes: &[u8]) -> (String, bool) {
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.into(), true),
        Err(_) => (bytes.iter().map(|&b| b as char).collect(), false),
    }
}

fn encode(text: &str, utf8: bool) -> Option<Vec<u8>> {
    if utf8 {
        return Some(text.as_bytes().to_vec());
    }
    text.chars().map(|c| u8::try_from(c as u32).ok()).collect()
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Zerlegt "# Schlüssel: Wert" in (aktiv, Schlüssel, Wert).
fn parse(line: &str) -> Option<(bool, &str, &str)> {
    let t = line.trim_start_matches('\u{feff}').trim();
    let body = t.trim_start_matches(['#', ' ', '\t']);
    let (key, value) = body.split_once(':')?;
    Some((!t.starts_with('#'), key.trim(), value.trim()))
}

fn include(line: &str) -> Option<(bool, &str)> {
    parse(line).filter(|(_, k, v)| k.eq_ignore_ascii_case("include") && !v.is_empty()).map(|(on, _, v)| (on, v))
}

/// Presets in Dateireihenfolge, ohne Dubletten; aktiv, wenn irgendeine Zeile aktiv ist.
fn includes(text: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for (on, name) in text.lines().filter_map(include) {
        match out.iter_mut().find(|(n, _)| same(n, name)) {
            Some(p) => p.1 |= on,
            None => out.push((name.into(), on)),
        }
    }
    out
}

fn set_preset(text: &str, name: &str, on: bool, solo: bool) -> String {
    let already = includes(text).iter().any(|(n, active)| *active && same(n, name));
    let mut done = already;
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split_inclusive('\n') {
        match include(line) {
            Some((false, n)) if on && !done && same(n, name) => {
                out.push_str(line.trim_start_matches(['#', ' ', '\t']));
                done = true;
            }
            Some((true, n)) if (same(n, name) && !on) || (solo && !same(n, name)) => {
                out.push_str("# ");
                out.push_str(line);
            }
            _ => out.push_str(line),
        }
    }
    if on && !done {
        let nl = newline(text);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(nl);
        }
        out.push_str(&format!("Include: {name}{nl}"));
    }
    out
}

fn preamp_value(line: &str) -> Option<f32> {
    let (on, key, value) = parse(line)?;
    if !on || !key.eq_ignore_ascii_case("preamp") {
        return None;
    }
    value.split_whitespace().next()?.parse().ok()
}

fn set_preamp(text: &str, db: f32) -> String {
    let nl = newline(text);
    let new = format!("Preamp: {} dB", (db * 10.0).round() / 10.0);
    let mut done = false;
    let mut out = String::with_capacity(text.len() + 32);
    for line in text.split_inclusive('\n') {
        if !done && preamp_value(line).is_some() {
            done = true;
            out.push_str(&new);
            out.push_str(&line[line.trim_end_matches(['\r', '\n']).len()..]);
        } else {
            out.push_str(line);
        }
    }
    if done { out } else { format!("{new}{nl}{text}") }
}

fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") || !text.contains('\n') { "\r\n" } else { "\n" }
}

fn read_state(dir: &Path) -> State {
    let Ok(bytes) = std::fs::read(dir.join("config.txt")) else {
        return State::default();
    };
    let (text, _) = decode(&bytes);
    let mut presets: Vec<Preset> = includes(&text)
        .into_iter()
        .map(|(name, on)| {
            let boost = boost(&dir.join(&name));
            Preset { missing: boost.is_none(), boost: boost.unwrap_or(0.0), name, on, listed: true }
        })
        .collect();
    let mut rest: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.to_lowercase().ends_with(".txt") && !same(n, "config.txt"))
        .filter(|n| !presets.iter().any(|p| same(&p.name, n)))
        .collect();
    rest.sort_by_key(|n| n.to_lowercase());
    presets.extend(rest.into_iter().map(|name| Preset {
        boost: boost(&dir.join(&name)).unwrap_or(0.0),
        name,
        on: false,
        listed: false,
        missing: false,
    }));
    State { installed: true, preamp: text.lines().find_map(preamp_value), presets }
}

fn boost(file: &Path) -> Option<f32> {
    let (text, _) = decode(&std::fs::read(file).ok()?);
    Some(text.lines().filter_map(preamp_value).fold(0.0, f32::max))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: &str = "# VSTPlugin: Library a.dll ChunkData \"x==\"\r\n# Include: A.txt\r\nPreamp: 7.5 dB\r\nInclude: b clean.txt\r\n# Loud\r\n# Include: A.txt\r\n# Include: FÜR.txt\r\n# Preamp: 3 dB";

    #[test]
    fn lists_presets_once() {
        assert_eq!(
            includes(CFG),
            [("A.txt".into(), false), ("b clean.txt".into(), true), ("FÜR.txt".into(), false)]
        );
    }

    #[test]
    fn toggle_roundtrip_is_lossless() {
        let on = set_preset(CFG, "für.txt", true, false);
        assert!(on.contains("\r\nInclude: FÜR.txt\r\n"));
        assert_eq!(set_preset(&on, "FÜR.txt", false, false), CFG);
    }

    #[test]
    fn enabling_duplicate_uncomments_only_first() {
        let on = set_preset(CFG, "A.txt", true, false);
        assert_eq!(on.matches("\r\nInclude: A.txt").count(), 1);
        assert_eq!(on.matches("# Include: A.txt").count(), 1);
    }

    #[test]
    fn solo_only_touches_includes() {
        let s = set_preset(CFG, "A.txt", true, true);
        assert!(s.contains("\r\n# Include: b clean.txt\r\n"));
        assert!(s.contains("\r\nPreamp: 7.5 dB\r\n"));
        assert_eq!(includes(&s).iter().filter(|p| p.1).count(), 1);
    }

    #[test]
    fn unlisted_preset_is_appended() {
        assert!(set_preset(CFG, "neu.txt", true, false).ends_with("# Preamp: 3 dB\r\nInclude: neu.txt\r\n"));
    }

    #[test]
    fn preamp_replaces_active_line_only() {
        assert_eq!(set_preamp(CFG, -3.0), CFG.replace("Preamp: 7.5 dB", "Preamp: -3 dB"));
        assert_eq!(set_preamp("# Preamp: 3 dB", 1.26), "Preamp: 1.3 dB\r\n# Preamp: 3 dB");
    }

    #[test]
    fn latin1_survives() {
        let raw = b"# Include: F\xdcR.txt\n";
        let (t, utf8) = decode(raw);
        assert_eq!(encode(&t, utf8).unwrap(), raw);
    }
}
