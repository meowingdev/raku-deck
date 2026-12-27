//! Was eine Taste tun kann, plus die Windows-Seite davon: Tasten, Programme, Sounds.

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use crate::censor::Tone;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source, cpal};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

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

fn virtual_key(name: &str) -> Option<u16> {
    let n = name.trim().to_lowercase();
    if let [c @ (b'a'..=b'z' | b'0'..=b'9')] = n.as_bytes() {
        return Some(c.to_ascii_uppercase() as u16);
    }
    if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
        return (1..=24).contains(&f).then(|| 0x6F + f);
    }
    if let Some(d) = n.strip_prefix("num").and_then(|d| d.parse::<u16>().ok()) {
        return (d <= 9).then(|| 0x60 + d);
    }
    let vk = match n.as_str() {
        "ctrl" | "strg" => VK_CONTROL,
        "shift" | "umschalt" => VK_SHIFT,
        "alt" => VK_MENU,
        "altgr" => VK_RMENU,
        "win" => VK_LWIN,
        "enter" => VK_RETURN,
        "space" | "leertaste" => VK_SPACE,
        "tab" => VK_TAB,
        "esc" | "escape" => VK_ESCAPE,
        "backspace" => VK_BACK,
        "delete" | "entf" => VK_DELETE,
        "insert" | "einfg" => VK_INSERT,
        "home" | "pos1" => VK_HOME,
        "end" | "ende" => VK_END,
        "pageup" | "bildauf" => VK_PRIOR,
        "pagedown" | "bildab" => VK_NEXT,
        "up" | "hoch" => VK_UP,
        "down" | "runter" => VK_DOWN,
        "left" | "links" => VK_LEFT,
        "right" | "rechts" => VK_RIGHT,
        "print" | "druck" => VK_SNAPSHOT,
        "pause" => VK_PAUSE,
        "plus" => VK_OEM_PLUS,
        "minus" => VK_OEM_MINUS,
        "comma" | "komma" => VK_OEM_COMMA,
        "period" | "punkt" => VK_OEM_PERIOD,
        _ => return None,
    };
    Some(vk.0)
}

pub fn parse_hotkey(keys: &str) -> Result<Vec<u16>, String> {
    keys.split('+')
        .map(|k| virtual_key(k).ok_or_else(|| format!("Unbekannte Taste: \"{}\"", k.trim())))
        .collect()
}

pub fn hotkey(keys: &str) -> Result<(), String> {
    send_keys(&parse_hotkey(keys)?)
}

pub fn media(key: &str) -> Result<(), String> {
    let vk = match key {
        "play" => VK_MEDIA_PLAY_PAUSE,
        "next" => VK_MEDIA_NEXT_TRACK,
        "prev" => VK_MEDIA_PREV_TRACK,
        "stop" => VK_MEDIA_STOP,
        _ => return Err(format!("Unbekannte Medientaste: {key}")),
    };
    send_keys(&[vk.0])
}

fn key_input(vk: u16, up: bool) -> INPUT {
    // Spiele lesen oft nur Scancodes, deshalb werden beide mitgeschickt.
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC_EX) };
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if scan & 0xE000 != 0 || (0xA6..=0xB7).contains(&vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan as u8 as u16, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn send_keys(vks: &[u16]) -> Result<(), String> {
    let send = |inputs: &[INPUT]| unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize == inputs.len() };
    let down: Vec<_> = vks.iter().map(|&k| key_input(k, false)).collect();
    let up: Vec<_> = vks.iter().rev().map(|&k| key_input(k, true)).collect();
    let pressed = send(&down);
    // Kurz halten: Spiele fragen Tasten nur einmal pro Bild ab.
    std::thread::sleep(Duration::from_millis(30));
    let released = send(&up);
    if pressed && released { Ok(()) } else { Err("Windows hat die Tasteneingabe blockiert".into()) }
}

pub fn open(target: &str, args: &str) -> Result<(), String> {
    // Programme erwarten oft ihren eigenen Ordner als Arbeitsverzeichnis.
    let dir = Path::new(target).parent().filter(|p| p.is_dir()).map(HSTRING::from);
    let dir_ptr = dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr()));
    let code = unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), &HSTRING::from(args), dir_ptr, SW_SHOWNORMAL)
    };
    // Laut Windows-Doku bedeutet alles über 32 Erfolg.
    if code.0 as usize > 32 { Ok(()) } else { Err(format!("Konnte \"{target}\" nicht öffnen")) }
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
        assert_eq!(parse_hotkey("Strg + Shift+m").unwrap(), [0x11, 0x10, 0x4D]);
        assert_eq!(parse_hotkey("F13").unwrap(), [0x7C]);
        assert_eq!(parse_hotkey("num5").unwrap(), [0x65]);
        assert!(parse_hotkey("ctrl+quatsch").is_err());
        assert!(parse_hotkey("f25").is_err());
        assert!(parse_hotkey("").is_err());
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
