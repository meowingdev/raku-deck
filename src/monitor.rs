//! Sich selbst hören: spielt das Mikrofon auf den eigenen Kopfhörern ab.
//! Läuft das Raku-Mikrofon, wird dessen Ausgang abgehört, also genau das, was
//! die anderen bekommen, samt Verzögerung und Piep. Nichts wird gespeichert.

use crate::audio::publish;
use crate::censor;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{self, Device, Stream};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Clone, PartialEq, Debug)]
pub struct Options {
    /// Endpunkt-IDs; None = Standardgerät
    pub mic: Option<String>,
    pub out: Option<String>,
    pub gain: f32,
    /// Soll über das Raku-Mikrofon gehört werden?
    pub censored: bool,
}

enum Msg {
    Options(Options),
    Toggle(Option<bool>),
}

#[derive(Clone)]
pub struct Handle {
    tx: Sender<Msg>,
    on: Arc<AtomicBool>,
}

impl Handle {
    pub fn options(&self, o: Options) {
        let _ = self.tx.send(Msg::Options(o));
    }
    /// None schaltet um.
    pub fn set(&self, on: Option<bool>) {
        let _ = self.tx.send(Msg::Toggle(on));
    }
    pub fn on(&self) -> bool {
        self.on.load(Relaxed)
    }
}

/// Welche Geräte offen sein sollen. Ändert sich das, wird neu verbunden.
#[derive(Clone, PartialEq)]
struct Route {
    cable: bool,
    mic: Option<String>,
    out: Option<String>,
}

pub fn start(mut options: Options, engine: censor::Handle, state: watch::Sender<Arc<str>>) -> Handle {
    let (tx, rx) = channel();
    let on = Arc::new(AtomicBool::new(false));
    let handle = Handle { tx, on: on.clone() };
    std::thread::spawn(move || {
        let gain = Arc::new(AtomicU32::new(options.gain.to_bits()));
        let mut open: Option<(Route, Streams)> = None;
        loop {
            let active = on.load(Relaxed);
            let status = if !active {
                open = None;
                "off"
            } else if options.censored && !engine.running() {
                // Nicht aufs direkte Mikrofon ausweichen: Das klänge, als wäre alles in Ordnung.
                open = None;
                "waiting"
            } else {
                let route = Route { cable: options.censored, mic: options.mic.clone(), out: options.out.clone() };
                if open.as_ref().is_some_and(|(r, s)| *r != route || s.broken.load(Relaxed)) {
                    open = None;
                }
                match &open {
                    Some(_) => "running",
                    None => match connect(&route, gain.clone()) {
                        Ok(s) => {
                            open = Some((route, s));
                            "running"
                        }
                        Err(why) => why,
                    },
                }
            };
            publish(&state, &json!({ "on": active, "status": status }));
            let wait = if active { Duration::from_millis(500) } else { Duration::from_secs(3600) };
            match rx.recv_timeout(wait) {
                Ok(Msg::Options(o)) => {
                    gain.store(o.gain.to_bits(), Relaxed);
                    options = o;
                }
                Ok(Msg::Toggle(v)) => on.store(v.unwrap_or(!active), Relaxed),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    handle
}

struct Streams {
    _input: Stream,
    _output: Stream,
    broken: Arc<AtomicBool>,
}

fn name(d: &Device) -> String {
    d.description().map(|x| x.name().to_string()).unwrap_or_default()
}

fn pick(all: impl Iterator<Item = Device>, id: &str) -> Option<Device> {
    all.into_iter().find(|d| d.id().is_ok_and(|x| x.to_string().contains(id)))
}

fn connect(route: &Route, gain: Arc<AtomicU32>) -> Result<Streams, &'static str> {
    const CABLE: &str = "Steam Streaming Microphone";
    let host = cpal::default_host();
    let mics = || host.input_devices().ok();
    let mic = if route.cable {
        mics().and_then(|mut l| l.find(|d| name(d).contains(CABLE)))
    } else {
        match &route.mic {
            Some(id) => mics().and_then(|l| pick(l, id)),
            None => host.default_input_device(),
        }
    }
    .ok_or("no_mic")?;
    let out = match &route.out {
        Some(id) => host.output_devices().ok().and_then(|l| pick(l, id)),
        None => host.default_output_device(),
    }
    // Ins virtuelle Mikrofon zurückgespielt gäbe es eine Endlosschleife.
    .filter(|d| !name(d).contains(CABLE))
    .ok_or("no_out")?;

    let from = mic.default_input_config().map_err(|_| "no_mic")?;
    let to = out.default_output_config().map_err(|_| "no_out")?;
    let (in_channels, out_channels) = (from.channels() as usize, to.channels() as usize);
    let (in_rate, out_rate) = (from.config().sample_rate, to.config().sample_rate);
    let tap = Arc::new(Mutex::new(Tap::new(in_rate, out_rate)));
    let broken = Arc::new(AtomicBool::new(false));

    let (t, b) = (tap.clone(), broken.clone());
    let input = mic
        .build_input_stream(
            from.config(),
            move |d: &[f32], _: &_| {
                let mut t = t.lock().unwrap();
                d.chunks_exact(in_channels).for_each(|f| t.push(f.iter().sum::<f32>() / in_channels as f32));
            },
            move |_| b.store(true, Relaxed),
            None,
        )
        .map_err(|_| "no_mic")?;
    let b = broken.clone();
    let output = out
        .build_output_stream(
            to.config(),
            move |d: &mut [f32], _: &_| {
                let gain = f32::from_bits(gain.load(Relaxed));
                let mut t = tap.lock().unwrap();
                t.adapt();
                d.chunks_exact_mut(out_channels).for_each(|f| f.fill((t.pull() * gain).clamp(-1.0, 1.0)));
            },
            move |_| b.store(true, Relaxed),
            None,
        )
        .map_err(|_| "no_out")?;
    input.play().map_err(|_| "no_mic")?;
    output.play().map_err(|_| "no_out")?;
    Ok(Streams { _input: input, _output: output, broken })
}

/// Puffer zwischen zwei Geräten mit eigenen Uhren. Das Lesetempo passt sich
/// unhörbar an, damit der Vorrat weder leerläuft noch wächst.
struct Tap {
    queue: VecDeque<f32>,
    /// Lesestelle zwischen den ersten beiden Samples
    at: f64,
    ratio: f64,
    step: f64,
    target: usize,
    playing: bool,
}

impl Tap {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        let ratio = in_rate as f64 / out_rate as f64;
        Tap { queue: VecDeque::new(), at: 0.0, ratio, step: ratio, target: in_rate as usize * 40 / 1000, playing: false }
    }
    fn push(&mut self, v: f32) {
        self.queue.push_back(v);
        // Nach einem Hänger nicht dauerhaft hinterherlaufen
        if self.queue.len() > self.target * 5 {
            self.queue.drain(..self.target * 4);
        }
    }
    fn adapt(&mut self) {
        let off = (self.queue.len() as f64 - self.target as f64) / self.target as f64;
        self.step = self.ratio * (1.0 + (off * 0.004).clamp(-0.004, 0.004));
    }
    fn pull(&mut self) -> f32 {
        if !self.playing {
            if self.queue.len() < self.target {
                return 0.0;
            }
            self.playing = true;
        }
        if self.queue.len() < 3 {
            self.playing = false;
            return 0.0;
        }
        let (a, b) = (self.queue[0], self.queue[1]);
        let v = a + (b - a) * self.at as f32;
        self.at += self.step;
        while self.at >= 1.0 && self.queue.len() > 1 {
            self.queue.pop_front();
            self.at -= 1.0;
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Eine Minute in 10-ms-Blöcken; `drift` verstellt die Uhr des Mikrofons.
    fn run(in_rate: u32, out_rate: u32, drift: f64) -> (Vec<f32>, usize) {
        let (mut t, mut out, mut n, mut due, mut most) = (Tap::new(in_rate, out_rate), vec![], 0u64, 0.0, 0);
        for _ in 0..6000 {
            due += in_rate as f64 / 100.0 * (1.0 + drift);
            while (n as f64) < due {
                t.push((n as f64 * 440.0 / in_rate as f64 * std::f64::consts::TAU).sin() as f32 * 0.5);
                n += 1;
            }
            t.adapt();
            out.extend((0..out_rate / 100).map(|_| t.pull()));
            most = most.max(t.queue.len());
        }
        (out, most)
    }

    #[test]
    fn stays_clean_with_drifting_clocks() {
        for (i, o) in [(44100, 48000), (48000, 44100), (48000, 48000)] {
            for drift in [-0.0015, 0.0, 0.0015] {
                let (v, most) = run(i, o, drift);
                let v = &v[o as usize..];
                let steepest = v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
                assert!(steepest < 0.034, "Knackser {steepest} bei {i}/{o} {drift}");
                assert!(most < i as usize / 10, "Vorrat wächst: {most}");
            }
        }
    }

    #[test]
    fn silent_when_starved_and_catches_up() {
        let mut t = Tap::new(48000, 48000);
        t.push(1.0);
        assert_eq!(t.pull(), 0.0);
        (0..48000).for_each(|_| t.push(0.5));
        assert!(t.queue.len() <= t.target * 5);
        let heard = (0..48000).filter(|_| t.pull() != 0.0).count();
        assert!(heard > 0 && heard <= t.target * 5);
        assert_eq!(t.pull(), 0.0);
    }
}
