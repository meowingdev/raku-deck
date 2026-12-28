//! Mischpult: Lautstärke, Mute und Pegel der Geräte und Apps über pipewire-pulse.
//!
//! Ein Thread: Er sucht im Sekundentakt nach Geräten und Apps, setzt Fader sofort und
//! misst Pegel nur, solange jemand hinsieht.

use crate::appinfo::{self, Icon};
use crate::pulse::{PeakStream, Pulse, Target};
use crate::rakumic;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

const TICK: Duration = Duration::from_millis(33);
const RESCAN: Duration = Duration::from_secs(1);

pub enum Cmd {
    Volume(String, f32),
    Mute(String, bool),
    ToggleMute(String),
    /// Mikrofon stumm, solange gehalten; danach wieder wie vorher.
    Censor(bool),
}

type Topic = watch::Sender<Arc<str>>;

/// Ausdrücklich gewählte Geräte (Pulse-Namen); None = Standardgerät.
#[derive(Clone, Default)]
pub struct Selection {
    pub mic: Option<String>,
    pub out: Option<String>,
}

#[derive(Serialize, Clone, PartialEq)]
struct Strip {
    id: String,
    name: String,
    v: f32,
    m: bool,
}

/// Eine Zeile im Mischpult. Eine App kann mehrere Ströme haben.
struct Channel {
    id: String,
    name: String,
    targets: Vec<Target>,
    /// Woran sich der Pegel messen lässt: Quelle und gegebenenfalls Strom
    peaks: Vec<(String, Option<u32>)>,
    v: f32,
    m: bool,
}

#[derive(Serialize)]
struct Device {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct Devices {
    mics: Vec<Device>,
    outs: Vec<Device>,
    /// Programme, die gerade am Raku-Mikrofon zuhören
    listeners: Vec<String>,
}

pub fn start(pulse: Option<Pulse>, select: Arc<Mutex<Selection>>, mixer: Topic, meters: Topic, icons: Topic, devices: Topic) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    std::thread::Builder::new()
        .name("mixer".into())
        .spawn(move || match pulse {
            Some(p) => run(&p, rx, &select, &mixer, &meters, &icons, &devices),
            // Ohne Server kein Mischpult; Befehle verfallen.
            None => while rx.recv().is_ok() {},
        })
        .expect("Mischpult-Thread");
    tx
}

/// Deck-eigene Ströme gehören nicht ins Mischpult.
fn internal(s: &crate::pulse::StreamInfo, raku_sink: Option<u32>) -> bool {
    s.pid == Some(std::process::id()) || s.media_name.starts_with("raku_deck_") || Some(s.target) == raku_sink
}

fn scan(p: &Pulse, chosen: &Selection) -> Result<Vec<Channel>, String> {
    let (sinks, sources, inputs) = (p.sinks()?, p.sources()?, p.sink_inputs()?);
    let (default_sink, default_source) = p.defaults()?;
    let mut out = vec![];
    // Kein Mikrofon angeschlossen ist kein Fehler.
    // Ein gewähltes Gerät, das fehlt, wird nicht heimlich durch ein anderes ersetzt.
    let out_name = chosen.out.clone().unwrap_or(default_sink);
    if let Some(n) = sinks.iter().find(|n| n.name == out_name) {
        out.push(Channel {
            id: "master".into(),
            name: "Master".into(),
            targets: vec![Target::Sink(n.name.clone(), n.channels)],
            peaks: n.monitor.clone().map(|m| (m, None)).into_iter().collect(),
            v: n.volume,
            m: n.mute,
        });
    }
    let mic_name = chosen.mic.clone().unwrap_or(default_source);
    if let Some(n) = sources.iter().find(|n| n.name == mic_name) {
        out.push(Channel {
            id: "mic".into(),
            name: "Mikrofon".into(),
            targets: vec![Target::Source(n.name.clone(), n.channels)],
            peaks: vec![(n.name.clone(), None)],
            v: n.volume,
            m: n.mute,
        });
    }
    let raku_sink = sinks.iter().find(|n| n.name == rakumic::SINK).map(|n| n.index);
    let mut apps: BTreeMap<String, Channel> = BTreeMap::new();
    for s in inputs.iter().filter(|s| !internal(s, raku_sink)) {
        let app = appinfo::describe_stream(s);
        let ch = apps.entry(app.id.clone()).or_insert_with(|| Channel {
            id: app.id,
            name: app.name,
            targets: vec![],
            peaks: vec![],
            v: s.volume,
            m: s.mute,
        });
        ch.targets.push(Target::SinkInput(s.index, s.channels));
        let monitor = sinks.iter().find(|n| n.index == s.target).and_then(|n| n.monitor.clone());
        ch.peaks.extend(monitor.map(|m| (m, Some(s.index))));
        // Stumm erst, wenn alle Ströme stumm sind; die Lautstärke des lautesten.
        ch.m &= s.mute;
        ch.v = ch.v.max(s.volume);
    }
    out.extend(apps.into_values());
    Ok(out)
}

fn list_devices(p: &Pulse) -> Result<Devices, String> {
    let sources = p.sources()?;
    let listeners = match sources.iter().find(|n| n.name == rakumic::SOURCE) {
        Some(raku) => {
            let mut names: Vec<String> = p
                .source_outputs()?
                .iter()
                .filter(|s| s.target == raku.index && !internal(s, None))
                .map(|s| appinfo::describe_stream(s).name)
                .collect();
            names.sort();
            names.dedup();
            names
        }
        None => vec![],
    };
    let device = |n: &crate::pulse::Node| Device { id: n.name.clone(), name: n.description.clone() };
    Ok(Devices {
        // Das Raku-Mikrofon als Quelle wäre eine Schleife.
        mics: sources.iter().filter(|n| n.name != rakumic::SOURCE).map(device).collect(),
        outs: p.sinks()?.iter().filter(|n| n.name != rakumic::SINK).map(device).collect(),
        listeners,
    })
}

fn strip(c: &Channel) -> Strip {
    Strip { id: c.id.clone(), name: c.name.clone(), v: (c.v * 1000.0).round() / 1000.0, m: c.m }
}

fn set_mute(p: &Pulse, channels: &mut [Channel], id: &str, m: bool) {
    for c in channels.iter_mut().filter(|c| c.id == id) {
        c.m = m;
        for t in &c.targets {
            let _ = p.set_mute(t, m);
        }
    }
}

fn run(p: &Pulse, rx: Receiver<Cmd>, select: &Mutex<Selection>, mixer: &Topic, meters: &Topic, icons: &Topic, devices: &Topic) {
    let mut channels: Vec<Channel> = vec![];
    let mut found: BTreeMap<String, Option<Icon>> = BTreeMap::new();
    let mut gauges: HashMap<(String, Option<u32>), PeakStream> = HashMap::new();
    let mut before_censor: Option<bool> = None;
    let mut next_scan = Instant::now();
    let mut last_meter = Instant::now();
    let mut generation = p.generation();
    loop {
        // Neue Verbindung zum Server: Die alten Pegel-Ströme gibt es dort nicht mehr.
        if p.generation() != generation {
            generation = p.generation();
            gauges.clear();
        }
        // Beim Auspiepen dasselbe Gerät behalten, sonst bliebe nach einem Wechsel das alte stumm.
        if Instant::now() >= next_scan && before_censor.is_none() {
            next_scan = Instant::now() + RESCAN;
            let chosen = select.lock().unwrap().clone();
            match scan(p, &chosen) {
                Ok(c) => channels = c,
                Err(e) => eprintln!("Audio-Suche fehlgeschlagen: {e}"),
            }
            publish(mixer, &channels.iter().map(strip).collect::<Vec<_>>());
            if let Ok(d) = list_devices(p) {
                publish(devices, &d);
            }
            // Symbole erst nach den Fadern: Sie dürfen den Start nicht bremsen.
            let mut new_icon = false;
            for c in channels.iter().filter(|c| c.id.starts_with("app:")) {
                if !found.contains_key(&c.id) {
                    let name = p.sink_inputs().ok().and_then(|all| {
                        all.iter().find(|s| appinfo::describe_stream(s).id == c.id).map(|s| appinfo::describe_stream(s).icon)
                    });
                    found.insert(c.id.clone(), name.and_then(|n| appinfo::icon(&n)));
                    new_icon = true;
                }
            }
            if new_icon {
                publish(icons, &found);
            }
        }

        let first = match rx.recv_timeout(TICK) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Alles Wartende abholen; pro Kanal zählt nur die letzte Faderposition.
        let mut volumes: HashMap<String, f32> = HashMap::new();
        for cmd in first.into_iter().chain(rx.try_iter()) {
            match cmd {
                Cmd::Volume(id, v) if v.is_finite() => drop(volumes.insert(id, v.clamp(0.0, 1.0))),
                Cmd::Volume(..) => {}
                Cmd::Mute(id, m) => set_mute(p, &mut channels, &id, m),
                Cmd::ToggleMute(id) => {
                    if let Some(m) = channels.iter().find(|c| c.id == id).map(|c| !c.m) {
                        set_mute(p, &mut channels, &id, m);
                    }
                }
                Cmd::Censor(true) => {
                    if before_censor.is_none() {
                        before_censor = Some(channels.iter().any(|c| c.id == "mic" && c.m));
                        set_mute(p, &mut channels, "mic", true);
                    }
                }
                Cmd::Censor(false) => {
                    if let Some(muted) = before_censor.take() {
                        set_mute(p, &mut channels, "mic", muted);
                    }
                }
            }
        }
        for (id, v) in volumes {
            for c in channels.iter_mut().filter(|c| c.id == id) {
                c.v = v;
                for t in &c.targets {
                    let _ = p.set_volume(t, v);
                }
            }
        }
        publish(mixer, &channels.iter().map(strip).collect::<Vec<_>>());

        // Pegel nur messen, solange jemand zusieht.
        if meters.receiver_count() == 0 {
            gauges.clear();
            continue;
        }
        let wanted: Vec<(String, Option<u32>)> = channels.iter().flat_map(|c| c.peaks.iter().cloned()).collect();
        gauges.retain(|k, _| wanted.contains(k));
        for k in wanted {
            if !gauges.contains_key(&k)
                && let Ok(g) = p.peak(&k.0, k.1) {
                    gauges.insert(k, g);
                }
        }
        let peaks: BTreeMap<&str, f32> = channels
            .iter()
            .map(|c| {
                let v = c.peaks.iter().filter_map(|k| gauges.get(k)).map(PeakStream::level).fold(0.0, f32::max);
                (c.id.as_str(), (v * 1000.0).round() / 1000.0)
            })
            .collect();
        let now = Instant::now();
        if publish(meters, &peaks) {
            last_meter = now;
        } else if now - last_meter > Duration::from_secs(1) {
            meters.send_modify(|_| {});
            last_meter = now;
        }
    }
}

/// Serialisiert und sendet nur bei echter Änderung.
pub fn publish<T: Serialize + ?Sized>(tx: &watch::Sender<Arc<str>>, value: &T) -> bool {
    let json = serde_json::to_string(value).expect("serialisierbar");
    tx.send_if_modified(|old| {
        let changed = **old != *json;
        if changed {
            *old = json.into();
        }
        changed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "braucht PipeWire, spielt kurz einen stillen Ton"]
    fn scan_finds_master_mic_and_apps() {
        let p = crate::pulse::connect().unwrap();
        let wav = std::env::temp_dir().join("raku_mixer_test.wav");
        crate::tools::run("ffmpeg", &["-y", "-v", "error", "-f", "lavfi", "-i", "anullsrc=d=2:r=48000", &wav.to_string_lossy()]).unwrap();
        let mut play = std::process::Command::new("paplay").arg(&wav).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let ch = scan(&p, &Selection::default()).unwrap();
        let _ = play.kill();
        let _ = play.wait();
        for c in &ch {
            println!("{} | {} | v={} m={} ströme={}", c.id, c.name, c.v, c.m, c.targets.len());
        }
        assert_eq!(ch[0].id, "master");
        assert!(ch.iter().any(|c| c.id == "mic"));
        let app = ch.iter().find(|c| c.id == "app:pacat").expect("paplay (Programm pacat) als App");
        assert!(!app.targets.is_empty() && app.peaks.len() == app.targets.len());
        // Ein gewähltes Gerät, das fehlt, wird nicht heimlich ersetzt.
        let gone = Selection { mic: None, out: Some("gibt_es_nicht".into()) };
        assert!(scan(&p, &gone).unwrap().iter().all(|c| c.id != "master"));
    }

    #[test]
    fn strips_round_volume() {
        let c = Channel { id: "master".into(), name: "Master".into(), targets: vec![], peaks: vec![], v: 0.123456, m: true };
        assert_eq!(serde_json::to_string(&strip(&c)).unwrap(), r#"{"id":"master","name":"Master","v":0.123,"m":true}"#);
    }
}
