//! Was eine Taste tun kann, plus die Linux-Seite davon: Tasten, Programme, Sounds.

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use crate::censor::Tone;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source, cpal};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Hotkey { keys: String },
    Media { key: String },
    Open {
        target: String,
        #[serde(default)]
        args: String,
    },
    AppMute { id: String },
    ObsScene { scene: String },
    ObsStream,
    ObsRecord,
    /// Virtuelle Kamera von OBS an/aus
    ObsVirtualcam,
    ObsMute { input: String },
    /// Die letzten `seconds` aus dem OBS-Replay-Puffer als Clip speichern
    ObsClip { seconds: u32 },
    EqSolo { preset: String },
    EqToggle { preset: String, on: Option<bool> },
    Sound { file: String },
    /// Sound aus der Bibliothek von Soundpad, per Pfad: Die Nummern dort verschieben sich.
    SoundpadSound { url: String },
    SoundStop,
    /// Auspiepen, solange gedrückt
    Censor,
    /// Sich selbst hören, an/aus
    Monitor,
    /// Öffnet ein eigenes Menü; das macht jedes Gerät für sich
    Folder,
    /// Gespeicherten Text ins aktive Fenster einfügen
    Paste { text: String },
    /// Merkplatz: Tippen fügt ein, langes Drücken merkt sich das gerade Kopierte
    Clip,
    Sharex { task: String },
}

impl Action {
    /// Diese Aktionen könnten den PC übernehmen: vom Tablet nur über gespeicherte Tasten.
    pub fn needs_saved_button(&self) -> bool {
        matches!(self, Action::Hotkey { .. } | Action::Open { .. } | Action::Paste { .. } | Action::Sharex { .. })
    }
}

/// Eine Taste für wtype: Modifier werden gehalten, alles andere gedrückt und losgelassen.
#[derive(Debug, PartialEq)]
pub enum Key {
    Mod(&'static str),
    Sym(String),
}

fn key(name: &str) -> Option<Key> {
    let n = name.trim().to_lowercase();
    if let [c @ (b'a'..=b'z' | b'0'..=b'9')] = n.as_bytes() {
        return Some(Key::Sym((*c as char).to_string()));
    }
    if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
        return (1..=24).contains(&f).then(|| Key::Sym(format!("F{f}")));
    }
    if let Some(d) = n.strip_prefix("num").and_then(|d| d.parse::<u16>().ok()) {
        return (d <= 9).then(|| Key::Sym(format!("KP_{d}")));
    }
    let m = |m| Some(Key::Mod(m));
    let sym = match n.as_str() {
        "ctrl" | "strg" => return m("ctrl"),
        "shift" | "umschalt" => return m("shift"),
        "alt" => return m("alt"),
        "altgr" => return m("altgr"),
        "win" => return m("logo"),
        "enter" => "Return",
        "space" | "leertaste" => "space",
        "tab" => "Tab",
        "esc" | "escape" => "Escape",
        "backspace" => "BackSpace",
        "delete" | "entf" => "Delete",
        "insert" | "einfg" => "Insert",
        "home" | "pos1" => "Home",
        "end" | "ende" => "End",
        "pageup" | "bildauf" => "Prior",
        "pagedown" | "bildab" => "Next",
        "up" | "hoch" => "Up",
        "down" | "runter" => "Down",
        "left" | "links" => "Left",
        "right" | "rechts" => "Right",
        "print" | "druck" => "Print",
        "pause" => "Pause",
        "plus" => "plus",
        "minus" => "minus",
        "comma" | "komma" => "comma",
        "period" | "punkt" => "period",
        _ => return None,
    };
    Some(Key::Sym(sym.into()))
}

pub fn parse_hotkey(keys: &str) -> Result<Vec<Key>, String> {
    keys.split('+').map(|k| key(k).ok_or_else(|| format!("Unbekannte Taste: \"{}\"", k.trim()))).collect()
}

/// Modifier halten, Tasten drücken, kurz warten (Spiele fragen nur einmal pro Bild ab),
/// alles in umgekehrter Reihenfolge loslassen.
fn wtype_args(keys: &[Key]) -> Vec<String> {
    let mut down = vec![];
    let mut up = vec![];
    for k in keys {
        match k {
            Key::Mod(m) => {
                down.extend(["-M".to_string(), m.to_string()]);
                up.push(["-m".to_string(), m.to_string()]);
            }
            Key::Sym(s) => {
                down.extend(["-P".to_string(), s.clone()]);
                up.push(["-p".to_string(), s.clone()]);
            }
        }
    }
    down.extend(["-s".into(), "30".into()]);
    down.extend(up.into_iter().rev().flatten());
    down
}

pub fn hotkey(keys: &str) -> Result<(), String> {
    let args = wtype_args(&parse_hotkey(keys)?);
    crate::tools::run("wtype", &args.iter().map(String::as_str).collect::<Vec<_>>()).map(drop)
}

fn playerctl_arg(key: &str) -> Result<&'static str, String> {
    Ok(match key {
        "play" => "play-pause",
        "next" => "next",
        "prev" => "previous",
        "stop" => "stop",
        _ => return Err(format!("Unbekannte Medientaste: {key}")),
    })
}

pub fn media(key: &str) -> Result<(), String> {
    match crate::tools::run("playerctl", &[playerctl_arg(key)?]) {
        Err(e) if e.contains("No players found") => Err("Kein Player läuft".into()),
        r => r.map(drop),
    }
}

#[derive(Debug, PartialEq)]
enum OpenKind {
    /// Link, Datei oder Ordner: mit dem Standardprogramm
    Xdg,
    /// Programm, als Pfad oder im PATH
    Run,
    /// Anwendung aus dem Startmenü
    Desktop,
}

fn open_kind(target: &str) -> OpenKind {
    let path = Path::new(target);
    if target.ends_with(".desktop") {
        OpenKind::Desktop
    } else if target.contains("://") || (path.exists() && !is_executable(path)) {
        OpenKind::Xdg
    } else {
        OpenKind::Run
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Teilt Argumente wie eine Shell (Anführungszeichen, Backslash), führt aber nie eine aus.
fn split_args(args: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut quote, mut any) = (vec![], String::new(), None, false);
    let mut chars = args.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '"' | '\'') => (quote, any) = (Some(c), true),
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => cur.push(c),
            (_, '\\') => cur.push(chars.next().ok_or("Argumente enden mit \\")?),
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            (_, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err("Anführungszeichen in den Argumenten nicht geschlossen".into());
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

/// Sucht eine .desktop-Datei so, wie das Startmenü es tut.
fn find_desktop(name: &str) -> Option<PathBuf> {
    if Path::new(name).is_absolute() {
        return Some(PathBuf::from(name));
    }
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(dirs.split(':').map(PathBuf::from))
        .map(|d| d.join("applications").join(name))
        .find(|p| p.is_file())
}

pub fn open(target: &str, args: &str) -> Result<(), String> {
    use crate::tools::{spawn_detached, spawn_detached_in};
    match open_kind(target) {
        OpenKind::Xdg => spawn_detached("xdg-open", &[target]),
        OpenKind::Desktop => {
            let file = find_desktop(target).ok_or_else(|| format!("Anwendung \"{target}\" nicht gefunden"))?;
            spawn_detached("gio", &["launch", &file.to_string_lossy()])
        }
        OpenKind::Run => {
            let args = split_args(args)?;
            // Programme erwarten oft ihren eigenen Ordner als Arbeitsverzeichnis.
            let dir = Path::new(target).parent().filter(|p| p.is_absolute() && p.is_dir());
            spawn_detached_in(target, &args.iter().map(String::as_str).collect::<Vec<_>>(), dir)
        }
    }
}

pub enum SoundCmd {
    Play(String),
    Stop,
    Device(Option<String>),
    /// Piep zum Mithören; None beendet ihn
    Tone(Option<(Tone, u32, f32)>),
}

/// Derselbe Ersatzton, den die anderen hören.
fn tone(kind: Tone, pitch: u32, level: f32) -> impl Iterator<Item = f32> + Send {
    let (mut n, mut seed) = (0u32, 1u32);
    std::iter::repeat_with(move || {
        n = (n + 1) % RATE;
        level
            * match kind {
                // Ganze Hertz: Nach einer Sekunde geht die Welle nahtlos weiter.
                Tone::Beep => (n as f64 * pitch as f64 / RATE as f64 * std::f64::consts::TAU).sin() as f32,
                Tone::Noise => {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    seed as i32 as f32 / i32::MAX as f32
                }
                Tone::Silence => 0.0,
            }
    })
}

const RATE: u32 = 48000;

struct ToneSource<I>(I);

impl<I: Iterator<Item = f32>> Iterator for ToneSource<I> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        self.0.next()
    }
}

impl<I: Iterator<Item = f32>> Source for ToneSource<I> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> std::num::NonZeroU16 {
        std::num::NonZeroU16::MIN
    }
    fn sample_rate(&self) -> std::num::NonZeroU32 {
        std::num::NonZeroU32::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

const SOUND_TYPES: [&str; 5] = ["mp3", "wav", "ogg", "flac", "m4a"];

pub fn list_sounds(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.rsplit_once('.').is_some_and(|(_, x)| SOUND_TYPES.contains(&x.to_lowercase().as_str())))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

pub fn sound_devices() -> Vec<String> {
    let Ok(devices) = cpal::default_host().output_devices() else { return vec![] };
    devices.filter_map(|d| device_name(&d)).collect()
}

fn device_name(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|x| x.name().to_string())
}

fn open_outputs(extra: Option<&str>) -> Result<Vec<MixerDeviceSink>, String> {
    let host = cpal::default_host();
    let main = host.default_output_device().ok_or("Kein Ausgabegerät gefunden")?;
    let main_name = device_name(&main);
    let mut devices = vec![main];
    if let Some(name) = extra.filter(|n| main_name.as_deref() != Some(*n)) {
        let found = host.output_devices().ok().and_then(|mut l| l.find(|d| device_name(d).as_deref() == Some(name)));
        devices.push(found.ok_or_else(|| format!("Zweitgerät \"{name}\" nicht gefunden"))?);
    }
    devices
        .into_iter()
        .map(|d| {
            let mut sink = DeviceSinkBuilder::from_device(d)
                .and_then(|b| b.open_stream())
                .map_err(|e| format!("Soundausgabe: {e}"))?;
            sink.log_on_drop(false);
            Ok(sink)
        })
        .collect()
}

pub fn start_sounds(dir: PathBuf, mut extra: Option<String>, errors: broadcast::Sender<String>) -> Sender<SoundCmd> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut outputs: Vec<MixerDeviceSink> = vec![];
        let mut players: Vec<Player> = vec![];
        let mut beep: Option<Player> = None;
        let mut last = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(SoundCmd::Play(file)) => {
                    let res = play(&dir, &file, extra.as_deref(), &mut outputs, &mut players);
                    if let Err(e) = res {
                        let _ = errors.send(e);
                    }
                    last = Instant::now();
                }
                Ok(SoundCmd::Stop) => players.clear(),
                Ok(SoundCmd::Tone(None)) => {
                    beep = None;
                    last = Instant::now();
                }
                Ok(SoundCmd::Tone(Some((kind, pitch, level)))) => {
                    if outputs.is_empty() {
                        match open_outputs(extra.as_deref()) {
                            Ok(o) => outputs = o,
                            Err(e) => drop(errors.send(e)),
                        }
                    }
                    // Nur die Standardausgabe: Das Zweitgerät kann ein Weg zu den anderen sein.
                    beep = outputs.first().map(|out| {
                        let p = Player::connect_new(out.mixer());
                        p.append(ToneSource(tone(kind, pitch, level)));
                        p
                    });
                }
                Ok(SoundCmd::Device(d)) => {
                    extra = d;
                    beep = None;
                    players.clear();
                    outputs.clear();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            players.retain(|p| !p.empty());
            // Nach Leerlauf schließen: Ein offener Stream hält den PC wach und
            // würde einen Wechsel des Standardgeräts nicht mitbekommen.
            if players.is_empty() && beep.is_none() && last.elapsed() > Duration::from_secs(15) {
                outputs.clear();
            }
        }
    });
    tx
}

fn play(
    dir: &Path,
    file: &str,
    extra: Option<&str>,
    outputs: &mut Vec<MixerDeviceSink>,
    players: &mut Vec<Player>,
) -> Result<(), String> {
    // Nur Dateien aus dem Sounds-Ordner, keine Pfade nach außen.
    if !list_sounds(dir).iter().any(|f| f == file) {
        return Err(format!("Sound \"{file}\" nicht gefunden"));
    }
    let data = std::fs::read(dir.join(file)).map_err(|e| e.to_string())?;
    if outputs.is_empty() {
        *outputs = open_outputs(extra)?;
    }
    for out in outputs.iter() {
        let source = Decoder::try_from(Cursor::new(data.clone())).map_err(|e| format!("{file}: {e}"))?;
        let player = Player::connect_new(out.mixer());
        player.append(source);
        players.push(player);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        let args = |k: &str| wtype_args(&parse_hotkey(k).unwrap());
        assert_eq!(
            args("Strg + Shift+m"),
            ["-M", "ctrl", "-M", "shift", "-P", "m", "-s", "30", "-p", "m", "-m", "shift", "-m", "ctrl"]
        );
        assert_eq!(args("F13"), ["-P", "F13", "-s", "30", "-p", "F13"]);
        assert_eq!(args("num5"), ["-P", "KP_5", "-s", "30", "-p", "KP_5"]);
        assert_eq!(args("win+enter")[..4], ["-M", "logo", "-P", "Return"]);
        assert_eq!(args("pos1"), ["-P", "Home", "-s", "30", "-p", "Home"]);
        assert!(parse_hotkey("ctrl+quatsch").is_err());
        assert!(parse_hotkey("f25").is_err());
        assert!(parse_hotkey("").is_err());
    }

    #[test]
    fn media_keys() {
        assert_eq!(playerctl_arg("play").unwrap(), "play-pause");
        assert_eq!(playerctl_arg("next").unwrap(), "next");
        assert_eq!(playerctl_arg("prev").unwrap(), "previous");
        assert_eq!(playerctl_arg("stop").unwrap(), "stop");
        assert!(playerctl_arg("x").is_err());
    }

    #[test]
    fn open_kinds() {
        assert_eq!(open_kind("https://a.de"), OpenKind::Xdg);
        assert_eq!(open_kind("/tmp"), OpenKind::Xdg);
        assert_eq!(open_kind("/usr/bin/env"), OpenKind::Run);
        assert_eq!(open_kind("sh"), OpenKind::Run);
        assert_eq!(open_kind("org.gnome.Nautilus.desktop"), OpenKind::Desktop);
    }

    #[test]
    fn args_split_like_a_shell_without_one() {
        assert_eq!(split_args(r#"--new-window "a b" 'c d' e\ f"#).unwrap(), ["--new-window", "a b", "c d", "e f"]);
        assert_eq!(split_args("").unwrap(), Vec::<String>::new());
        assert!(split_args("\"unterminated").is_err());
    }
}

#[cfg(test)]
mod tone_tests {
    use super::*;

    #[test]
    fn monitor_tone_has_pitch_and_level() {
        let v: Vec<f32> = tone(Tone::Beep, 1000, 0.25).take(2 * RATE as usize).collect();
        // Beginnt knapp nach dem ersten Nulldurchgang
        assert_eq!(v.windows(2).filter(|w| w[0] <= 1e-6 && w[1] > 1e-6).count(), 1999);
        // Keine Knackser, auch nicht an der Sekundengrenze
        assert!(v.windows(2).all(|w| (w[1] - w[0]).abs() < 0.034));
        for kind in [Tone::Beep, Tone::Noise] {
            let top = tone(kind, 440, 0.25).take(RATE as usize).fold(0f32, |a, x| a.max(x.abs()));
            assert!((0.24..=0.2501).contains(&top), "{top}");
        }
        assert!(tone(Tone::Silence, 1000, 1.0).take(100).all(|x| x == 0.0));
    }

    #[test]
    #[ignore = "spielt sehr leise auf der Standardausgabe"]
    fn monitor_plays_on_default_output() {
        let errors = broadcast::channel(4).0;
        let mut failed = errors.subscribe();
        let tx = start_sounds(std::env::temp_dir(), None, errors);
        for _ in 0..3 {
            tx.send(SoundCmd::Tone(Some((Tone::Beep, 1000, 0.002)))).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            tx.send(SoundCmd::Tone(None)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(failed.try_recv().is_err());
    }
}
