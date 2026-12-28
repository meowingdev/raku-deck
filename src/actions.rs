//! Was eine Taste tun kann, plus die Linux-Seite davon: Tasten, Programme, Sounds.

use crate::censor::Tone;
use crate::pulse::Pulse;
use crate::rakumic;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;
use rodio::{Decoder, Source};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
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
pub(crate) fn split_args(args: &str) -> Result<Vec<String>, String> {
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
    let target = &crate::tools::expand(target);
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
    /// Sounds ins Raku-Mikrofon, und ob man sie dabei selbst hört
    Routes { mic: bool, monitor: bool },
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

/// Ausgänge zur Wahl als Zweitgerät, mit ihrem Klartextnamen. Das Raku-Mikrofon zählt nicht.
pub fn sound_devices(p: Option<&Pulse>) -> Vec<String> {
    let Some(Ok(sinks)) = p.map(Pulse::sinks) else { return vec![] };
    sinks.into_iter().filter(|n| n.name != rakumic::SINK).map(|n| n.description).collect()
}

#[derive(Debug, PartialEq, Clone)]
enum Dest {
    RakuMic,
    Default,
    /// Zweitgerät, per Klartextname
    Device(String),
}

fn targets(mic: bool, monitor: bool, mic_ready: bool, extra: Option<&str>) -> Vec<Dest> {
    let to_mic = mic && mic_ready;
    let mut out = vec![];
    if to_mic {
        out.push(Dest::RakuMic);
    }
    if monitor || !to_mic {
        out.push(Dest::Default);
    }
    out.extend(extra.map(|e| Dest::Device(e.into())));
    out
}

/// Ein Strom zum Server; spielt `samples`, bis sie aus sind oder `stop` sich ändert.
/// Im Raku-Mikrofon mischt PipeWire Sounds und Stimme ohne Begrenzung. 6 dB Reserve lassen einem
/// voll ausgesteuerten Sound und normaler Sprache zusammen Platz, ohne dass Discord übersteuert.
fn gain(d: &Dest) -> f32 {
    if *d == Dest::RakuMic { 0.5 } else { 1.0 }
}

fn stream(sink: Option<String>, gain: f32, channels: u8, rate: u32, samples: Arc<Vec<f32>>, stop: Arc<AtomicU64>, epoch: u64) -> Result<(), String> {
    let spec = Spec { format: Format::F32le, channels, rate };
    let s = Simple::new(None, "Raku Deck", Direction::Playback, sink.as_deref(), "Soundboard", &spec, None, None)
        .map_err(|e| format!("Soundausgabe: {e}"))?;
    // 20-ms-Happen, damit ein Stopp sofort greift.
    let chunk = (rate as usize / 50) * channels as usize;
    for part in samples.chunks(chunk) {
        if stop.load(SeqCst) != epoch {
            let _ = s.flush();
            return Ok(());
        }
        let bytes: Vec<u8> = part.iter().flat_map(|x| (x * gain).to_le_bytes()).collect();
        s.write(&bytes).map_err(|e| format!("Soundausgabe: {e}"))?;
    }
    let _ = s.drain();
    Ok(())
}

fn decode(dir: &Path, file: &str) -> Result<(u8, u32, Vec<f32>), String> {
    // Nur Dateien aus dem Sounds-Ordner, keine Pfade nach außen.
    if !list_sounds(dir).iter().any(|f| f == file) {
        return Err(format!("Sound \"{file}\" nicht gefunden"));
    }
    let data = std::fs::read(dir.join(file)).map_err(|e| e.to_string())?;
    let source = Decoder::try_from(Cursor::new(data)).map_err(|e| format!("{file}: {e}"))?;
    let (channels, rate) = (source.channels().get() as u8, source.sample_rate().get());
    Ok((channels, rate, source.collect()))
}

struct Sounds {
    dir: PathBuf,
    pulse: Option<Pulse>,
    extra: Option<String>,
    mic: bool,
    monitor: bool,
    /// Zählt Stopps: Ströme mit älterer Nummer hören auf.
    stops: Arc<AtomicU64>,
    tones: Arc<AtomicU64>,
    errors: broadcast::Sender<String>,
}

impl Sounds {
    fn sink_for(&self, d: &Dest) -> Result<Option<String>, String> {
        Ok(match d {
            Dest::RakuMic => Some(rakumic::SINK.into()),
            Dest::Default => None,
            Dest::Device(name) => {
                let p = self.pulse.as_ref().ok_or("Kein Audio-Server")?;
                let sinks = p.sinks()?;
                Some(sinks.into_iter().find(|n| &n.description == name).ok_or_else(|| format!("Zweitgerät \"{name}\" nicht gefunden"))?.name)
            }
        })
    }

    fn mic_ready(&self) -> bool {
        self.pulse.as_ref().and_then(|p| p.sources().ok()).is_some_and(|s| s.iter().any(|n| n.name == rakumic::SOURCE))
    }

    fn play(&self, file: &str) -> Result<(), String> {
        let (channels, rate, samples) = decode(&self.dir, file)?;
        let samples = Arc::new(samples);
        let mut dests = targets(self.mic, self.monitor, self.mic && self.mic_ready(), self.extra.as_deref());
        // Ist das Zweitgerät der Standardausgang, nicht doppelt spielen.
        if let (Some(p), Some(extra)) = (&self.pulse, &self.extra) {
            let default = p.defaults().ok().map(|d| d.0);
            let same = p.sinks().ok().and_then(|s| s.into_iter().find(|n| &n.description == extra)).is_some_and(|n| Some(n.name) == default);
            if same {
                dests.retain(|d| !matches!(d, Dest::Device(_)));
            }
        }
        let epoch = self.stops.load(SeqCst);
        for d in dests {
            let (sink, gain) = (self.sink_for(&d)?, gain(&d));
            let (samples, stop, errors) = (samples.clone(), self.stops.clone(), self.errors.clone());
            std::thread::spawn(move || {
                if let Err(e) = stream(sink, gain, channels, rate, samples, stop, epoch) {
                    let _ = errors.send(e);
                }
            });
        }
        Ok(())
    }

    /// Piep auf dem Standardausgang, bis der nächste Tone-Befehl kommt.
    fn tone(&self, t: Option<(Tone, u32, f32)>) {
        let epoch = self.tones.fetch_add(1, SeqCst) + 1;
        let Some((kind, pitch, level)) = t else { return };
        let tones = self.tones.clone();
        std::thread::spawn(move || {
            let spec = Spec { format: Format::F32le, channels: 1, rate: RATE };
            let Ok(s) = Simple::new(None, "Raku Deck", Direction::Playback, None, "Piep", &spec, None, None) else { return };
            let mut wave = tone(kind, pitch, level);
            while tones.load(SeqCst) == epoch {
                let bytes: Vec<u8> = (&mut wave).take(RATE as usize / 50).flat_map(|x| x.to_le_bytes()).collect();
                if s.write(&bytes).is_err() {
                    return;
                }
            }
            let _ = s.flush();
        });
    }
}

pub fn start_sounds(dir: PathBuf, extra: Option<String>, pulse: Option<Pulse>, routes: (bool, bool), errors: broadcast::Sender<String>) -> Sender<SoundCmd> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut s = Sounds {
            dir,
            pulse,
            extra,
            mic: routes.0,
            monitor: routes.1,
            stops: Arc::new(AtomicU64::new(0)),
            tones: Arc::new(AtomicU64::new(0)),
            errors,
        };
        while let Ok(cmd) = rx.recv() {
            match cmd {
                SoundCmd::Play(file) => {
                    if let Err(e) = s.play(&file) {
                        let _ = s.errors.send(e);
                    }
                }
                SoundCmd::Stop => drop(s.stops.fetch_add(1, SeqCst)),
                SoundCmd::Tone(t) => s.tone(t),
                SoundCmd::Device(d) => {
                    s.stops.fetch_add(1, SeqCst);
                    s.extra = d;
                }
                SoundCmd::Routes { mic, monitor } => (s.mic, s.monitor) = (mic, monitor),
            }
        }
    });
    tx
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
    fn sounds_into_the_mic_leave_headroom() {
        assert_eq!(gain(&Dest::RakuMic), 0.5);
        assert_eq!(gain(&Dest::Default), 1.0);
        assert_eq!(gain(&Dest::Device("x".into())), 1.0);
    }

    #[test]
    fn sound_targets() {
        use Dest::*;
        assert_eq!(targets(true, true, true, None), [RakuMic, Default]);
        assert_eq!(targets(true, false, true, None), [RakuMic]);
        // Raku-Mikrofon fehlt: wenigstens selbst hören
        assert_eq!(targets(true, false, false, None), [Default]);
        assert_eq!(targets(false, false, true, Some("X")), [Default, Device("X".into())]);
        assert_eq!(targets(true, true, true, Some("X")), [RakuMic, Default, Device("X".into())]);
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
        let tx = start_sounds(std::env::temp_dir(), None, crate::pulse::connect().ok(), (false, true), errors);
        for _ in 0..3 {
            tx.send(SoundCmd::Tone(Some((Tone::Beep, 1000, 0.002)))).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            tx.send(SoundCmd::Tone(None)).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(failed.try_recv().is_err());
    }

    #[test]
    #[ignore = "braucht PipeWire, legt kurz das Raku-Mikrofon an"]
    fn sound_reaches_raku_mic_only() {
        let p = crate::pulse::connect().unwrap();
        crate::rakumic::ensure(&p).unwrap();
        struct Cleanup(Pulse);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                crate::rakumic::remove(&self.0);
            }
        }
        let _c = Cleanup(p.clone());
        let dir = std::env::temp_dir().join("raku_sounds_test");
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("ton a.wav");
        // Voll ausgesteuert, wie normalisierte MP3s: Im Raku-Mikrofon braucht die Stimme daneben Platz.
        crate::tools::run("ffmpeg", &["-y", "-v", "error", "-f", "lavfi", "-i", "aevalsrc=0.99*sin(2*PI*440*t):d=1:s=44100", &wav.to_string_lossy()]).unwrap();
        let errors = broadcast::channel(4).0;
        let mut failed = errors.subscribe();
        // Nur ins Mikrofon, nicht selbst hören: Der Test bleibt still.
        let tx = start_sounds(dir, None, Some(p.clone()), (true, false), errors);
        let peak = p.peak(crate::rakumic::SOURCE, None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        tx.send(SoundCmd::Play("ton a.wav".into())).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        let heard = peak.level();
        tx.send(SoundCmd::Stop).unwrap();
        assert!(failed.try_recv().is_err());
        assert!((0.4..=0.52).contains(&heard), "Sound mit 6 dB Reserve: {heard}");
        tx.send(SoundCmd::Play("../etc/passwd".into())).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(failed.try_recv().unwrap().contains("nicht gefunden"));
    }
}
