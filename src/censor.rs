//! Piepser: zensiert Gesagtes rückwirkend.
//!
//! Mikrofon -> Verzögerung im Speicher -> Ersatzton -> "Speakers (Steam Streaming
//! Microphone)". In Discord oder OBS wählt man dessen Mikrofonseite. Weil die Stimme
//! verzögert läuft, verschwindet beim Drücken auch das bereits Gesagte.
//!
//! Der Steam-Treiber hat zwei Eigenheiten, die alles Weitere bestimmen:
//! - Er rechnet nicht um. Die Ausgabe muss exklusiv in der Rate der Mikrofonseite laufen.
//! - Seine Ausgabeuhr läuft gemessen 0,15 % zu langsam. Die Mikrofonseite läuft dann leer
//!   und bekommt mehrmals pro Sekunde Nullen eingesetzt. Deshalb läuft die Ausgabe nominell
//!   etwas zu schnell und macht winzige Pausen, sobald genug Vorrat im Treiber liegt. Den
//!   Vorrat zeigt eine eigene Aufnahme der (virtuellen) Mikrofonseite; sie wird nur gezählt.

use crate::audio::publish;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};
const TICK: Duration = Duration::from_millis(4);
/// So oft werden Geräte geprüft und Fehlversuche wiederholt.
const POLL: Duration = Duration::from_secs(1);
/// Ausgabe gegenüber der Mikrofonseite: gleicht die langsame Treiberuhr mit Reserve aus.
const OVERFEED: f64 = 44_500.0 / 44_100.0;
/// So viel liegt höchstens im Ausgabepuffer.
const QUEUE_MS: u32 = 20;
/// Zielvorrat im Treiber. Ist er überschritten, pausiert die Ausgabe kurz.
const RESERVE_MS: u32 = 25;
/// Der Vorrat ändert sich langsam, jeder vierte Takt genügt.
const RESERVE_EVERY: u32 = 4;
const PAUSE: Duration = Duration::from_millis(5);
/// Ohne Mikrofondaten gilt die Quelle nach dieser Zeit als verstummt …
const SILENT: Duration = Duration::from_millis(200);
/// … und nach dieser als verloren. Bluetooth braucht beim Start so lange.
const LOST: Duration = Duration::from_secs(3);

/* ---------- Schnittstelle ---------- */

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Beep,
    Noise,
    Silence,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Options {
    pub enabled: bool,
    /// Endpunkt-ID des Mikrofons, None = Standard-Kommunikationsmikrofon
    pub source: Option<String>,
    pub delay_ms: u32,
    pub tone: Tone,
    /// Tonhöhe in Hz
    pub pitch: u32,
    /// Spitzenwert des Ersatztons, 0 bis 1
    pub level: f32,
}

impl Options {
    fn clamped(mut self) -> Self {
        self.delay_ms = self.delay_ms.min(3000);
        self.pitch = self.pitch.clamp(200, 4000);
        self.level = if self.level.is_finite() { self.level.clamp(0.0, 1.0) } else { 0.0 };
        self
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Off,
    NoCable,
    NoMic,
    Busy,
    Error,
    Running,
}

#[derive(Serialize)]
struct State {
    status: Status,
    active: bool,
}

/// Alles, was zwischen den Threads geteilt wird. Der Audio-Thread liest nur Atomics.
struct Shared {
    options: Mutex<Options>,
    /// Ton gepackt: Pegel (f32-Bits) << 32 | Tonhöhe << 8 | Art
    tone: AtomicU64,
    /// Anzahl der Drücke << 1 | gerade gedrückt. So geht auch kurzes Antippen nie verloren.
    hold: AtomicU64,
    /// Zuletzt vom Audio-Thread verarbeiteter Wert von `hold`
    seen: AtomicU64,
    running: AtomicBool,
    active: AtomicBool,
}

impl Shared {
    fn new(o: Options) -> Self {
        let o = o.clamped();
        Shared {
            tone: AtomicU64::new(pack(&o)),
            options: Mutex::new(o),
            hold: AtomicU64::new(0),
            seen: AtomicU64::new(0),
            running: AtomicBool::new(false),
            active: AtomicBool::new(false),
        }
    }
    fn set(&self, o: Options) {
        let o = o.clamped();
        let mut slot = self.options.lock().unwrap();
        self.tone.store(pack(&o), SeqCst);
        *slot = o;
    }
    fn press(&self, down: bool) {
        let _ = self.hold.try_update(SeqCst, SeqCst, |h| Some(if down { ((h >> 1) + 1) << 1 | 1 } else { h & !1 }));
    }
}

fn pack(o: &Options) -> u64 {
    (o.level.to_bits() as u64) << 32 | (o.pitch as u64) << 8 | o.tone as u64
}

fn unpack(v: u64) -> (Tone, f32, f32) {
    let tone = match v & 0xff {
        0 => Tone::Beep,
        1 => Tone::Noise,
        _ => Tone::Silence,
    };
    (tone, (v >> 8 & 0xff_ffff) as f32, f32::from_bits((v >> 32) as u32))
}

#[derive(Clone)]
pub struct Handle {
    shared: Arc<Shared>,
    supervisor: Thread,
}

impl Handle {
    pub fn options(&self, o: Options) {
        self.shared.set(o);
        self.supervisor.unpark();
    }
    /// Kehrt sofort zurück. Es zählt der letzte Aufruf, nicht die Anzahl der Drücke:
    /// Ein verlorenes Loslassen kann so nicht ewig weiterpiepen, wenn erneut getippt wird.
    pub fn hold(&self, down: bool) {
        self.shared.press(down);
    }
    pub fn running(&self) -> bool {
        self.shared.running.load(SeqCst)
    }
}

pub fn start(options: Options, state: watch::Sender<Arc<str>>, errors: broadcast::Sender<String>) -> Handle {
    let shared = Arc::new(Shared::new(options));
    let s = shared.clone();
    let thread = std::thread::spawn(move || {
        supervise(&s, &state, &errors)
    });
    Handle { shared, supervisor: thread.thread().clone() }
}

/* ---------- Aufsicht ---------- */

/// Warum gerade nichts läuft. Der Text geht an die Oberfläche.
#[derive(Clone, PartialEq, Debug)]
struct Fault(Status, String);

fn no_cable() -> Fault {
    Fault(Status::NoCable, "Piepser: Raku-Mikrofon ließ sich nicht anlegen".into())
}

fn no_mic() -> Fault {
    Fault(Status::NoMic, "Piepser: Mikrofon nicht gefunden".into())
}

/// Woraus eine laufende Verbindung besteht. Ändert sich etwas daran, wird neu aufgebaut.
#[derive(Clone, PartialEq, Debug)]
struct Plan {
    mic: String,
    delay_ms: u32,
}

struct Running {
    plan: Plan,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<std::result::Result<(), Fault>>,
}

fn supervise(shared: &Arc<Shared>, state: &watch::Sender<Arc<str>>, errors: &broadcast::Sender<String>) {
    let mut run: Option<Running> = None;
    let mut fault: Option<Fault> = None;
    let mut next = Instant::now();
    let mut last: Option<Options> = None;
    loop {
        let o = shared.options.lock().unwrap().clone();
        let rebuild = last.as_ref().is_none_or(|l| {
            (l.enabled, &l.source, l.delay_ms) != (o.enabled, &o.source, o.delay_ms)
        });
        if last.as_ref().is_none_or(|l| !l.enabled) && o.enabled {
            // Tippen bei ausgeschaltetem Piepser soll nicht nachträglich piepen.
            shared.seen.store(shared.hold.load(SeqCst) & !1, SeqCst);
        }
        last = Some(o.clone());
        let ended = run.as_ref().is_some_and(|r| r.thread.is_finished());
        if rebuild || ended || Instant::now() >= next {
            next = Instant::now() + POLL;
            let plan = if o.enabled { resolve(&o, run.as_ref().map(|r| &r.plan)).map(Some) } else { Ok(None) };
            let same = !ended && matches!((&plan, &run), (Ok(Some(p)), Some(r)) if *p == r.plan);
            if !same {
                let mut crashed = None;
                if let Some(r) = run.take() {
                    r.stop.store(true, SeqCst);
                    crashed = match r.thread.join() {
                        Ok(result) => result.err(),
                        Err(_) => Some(Fault(Status::Error, "Piepser: interner Fehler".into())),
                    };
                    shared.running.store(false, SeqCst);
                    shared.active.store(false, SeqCst);
                }
                let before = fault.take();
                match plan {
                    Ok(None) => {}
                    Err(f) => fault = Some(f),
                    // Nach einem Fehler erst beim nächsten Takt neu versuchen.
                    Ok(Some(_)) if crashed.is_some() && !rebuild => fault = crashed,
                    Ok(Some(plan)) => {
                        run = Some(launch(shared.clone(), plan));
                        // Bis die Geräte offen sind, bleibt der alte Stand stehen.
                        fault = before.clone();
                    }
                }
                if let Some(f) = fault.as_ref().filter(|f| before.as_ref() != Some(f)) {
                    let _ = errors.send(f.1.clone());
                }
            }
        }
        let running = shared.running.load(SeqCst);
        if running {
            fault = None;
        }
        let status = match &fault {
            Some(f) => f.0,
            None if running => Status::Running,
            // Der Aufbau dauert nur Bruchteile einer Sekunde, dafür lohnt kein eigener Zustand.
            None => Status::Off,
        };
        publish(state, &State { status, active: running && shared.active.load(SeqCst) });
        if run.is_none() && !o.enabled {
            std::thread::park();
        } else {
            std::thread::park_timeout(next.saturating_duration_since(Instant::now()));
        }
    }
}

fn launch(shared: Arc<Shared>, plan: Plan) -> Running {
    let stop = Arc::new(AtomicBool::new(false));
    let supervisor = std::thread::current();
    let thread = std::thread::spawn(move || {
        drop(shared);
        supervisor.unpark();
        Err(no_cable())
    });
    Running { plan, stop, thread }
}

/// Sucht die Geräte. Öffnet nichts.
fn resolve(o: &Options, _known: Option<&Plan>) -> std::result::Result<Plan, Fault> {
    let _ = o;
    Err(Fault(Status::NoCable, "Piepser: Noch nicht portiert".into()))
}

/* ---------- Geräte ---------- */

trait Input {
    /// Schiebt alles Neue in den Kern und liefert die Anzahl der Samples.
    fn read(&mut self, core: &mut Core) -> Result<usize, Fault>;
    /// Alter des neuesten gelieferten Samples
    #[allow(dead_code)]
    fn lag(&self) -> Duration;
}

/* ---------- Kern: Verzögerung, Zensur, Uhrenausgleich ---------- */

/// Stützstellen der Interpolation: HALF - 1 vor und HALF nach der Leseposition
const HALF: usize = 8;
const PHASES: usize = 128;
/// Blende an den Rändern
const FADE_MS: f32 = 4.0;
/// Kürzeste Zensur beim Antippen
const TAP_MS: u32 = 400;
/// Zusätzliche Verzögerung: fängt Paketschwankungen ab, und die Blende beim Drücken
/// liegt damit vollständig vor dem Bereich, der verschwinden muss.
const CUSHION_MS: u32 = 30;
/// Nachlauf beim Loslassen, zusätzlich zum Alter des letzten Samples
const TAIL_MS: u32 = 30;
/// Größte Abweichung der Lesegeschwindigkeit, 0,2 % sind 3,5 Cent
const MAX_SLEW: f64 = 0.002;

/// Rechnet blockweise und kennt keine Geräte. Alle Positionen sind fortlaufende Nummern
/// aufgenommener Samples, deshalb kann kein Sprung im Puffer die Zensur verschieben.
struct Core {
    rate: u32,
    line: Box<[f32]>,
    sinc: Box<[[f32; HALF * 2]]>,
    /// Nächste Schreibposition
    w: u64,
    /// Leseposition, ganzer Teil und Bruchteil
    r: u64,
    frac: f64,
    ratio: f64,
    delay: u64,
    target: u64,
    /// Geglätteter Füllstand
    level: f64,
    /// Es fehlen Daten: Ausgabe schweigt, bis der Soll-Vorrat wieder da ist.
    starved: bool,
    /// Zu viel Vorrat: nach dem Ausblenden vorspringen.
    skip: bool,
    lost: bool,

    /// Alles vor dieser Position wird ersetzt. u64::MAX = noch gedrückt
    until: u64,
    /// So viele Samples muss der Ersatz mindestens noch laufen.
    least: u32,
    fade: f32,
    /// Anteil der Stimme und des Ersatzes. Die Summe ist nie größer als 1.
    voice: f32,
    cover: f32,
    sound: Sound,
}

impl Core {
    fn new(rate: u32, delay_ms: u32) -> Self {
        let ms = |n: u32| (rate * n / 1000) as u64;
        let target = ms(delay_ms) + ms(CUSHION_MS);
        let size = (target as usize + rate as usize).next_power_of_two();
        Core {
            rate,
            line: vec![0.0; size].into(),
            sinc: sinc_table(),
            // Nicht bei 0 beginnen, die Interpolation schaut ein paar Samples zurück.
            w: HALF as u64,
            r: HALF as u64,
            frac: 0.0,
            ratio: 1.0,
            delay: ms(delay_ms),
            target,
            level: target as f64,
            starved: true,
            skip: false,
            lost: false,
            until: 0,
            least: 0,
            fade: 1000.0 / (FADE_MS * rate as f32),
            voice: 0.0,
            cover: 0.0,
            sound: Sound::new(rate),
        }
    }

    fn push(&mut self, samples: &[f32]) {
        self.lost = false;
        let mask = self.line.len() - 1;
        for &s in samples {
            self.line[self.w as usize & mask] = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
            self.w += 1;
        }
        // Die Ausgabe steht schon lange. Alte Sprache verwerfen, bevor sie überschrieben wird.
        if self.w - self.r > (self.line.len() - 4 * HALF) as u64 {
            self.voice = 0.0;
            self.catch_up();
        }
    }

    /// Stand der Taste. `pressed`: seit dem letzten Aufruf wurde (auch kurz) gedrückt.
    fn hold(&mut self, pressed: bool, down: bool, lag: Duration) {
        if pressed || (down && self.until != u64::MAX) {
            self.until = u64::MAX;
            self.least = self.rate * TAP_MS / 1000;
            // Normalerweise passt die Blende in die Reserve. Sonst lieber hart schneiden.
            if self.w - self.r < self.delay + (1.0 / self.fade) as u64 + HALF as u64 + 1 {
                self.voice = 0.0;
            }
        }
        if !down && self.until == u64::MAX {
            // Gesagtes, das vor dem Loslassen lag, kann noch unterwegs sein.
            let late = lag.min(Duration::from_millis(500)).as_secs_f64() + TAIL_MS as f64 / 1000.0;
            self.until = self.w + (late * self.rate as f64) as u64;
        }
    }

    fn tone(&mut self, tone: Tone, pitch: f32, level: f32) {
        self.sound.set(tone, pitch, level);
    }

    /// Die Quelle liefert nichts mehr: Vorrat verwerfen und schweigen.
    fn source_lost(&mut self) {
        self.lost = true;
        self.starved = true;
        self.voice = 0.0;
        self.r = self.w;
        self.frac = 0.0;
    }

    /// Hört der Zuhörer gerade den Ersatz?
    fn active(&self) -> bool {
        self.cover > 0.0
    }

    fn catch_up(&mut self) {
        self.r = self.w - self.target;
        self.frac = 0.0;
        self.level = self.target as f64;
        self.starved = false;
        self.skip = false;
    }

    /// Beide Uhren laufen verschieden schnell. Statt Samples auszulassen, liest der Kern
    /// unhörbar schneller oder langsamer, bis der Füllstand wieder stimmt.
    fn adjust(&mut self, frames: usize) {
        if self.starved {
            self.ratio = 1.0;
            return;
        }
        let (rate, target) = (self.rate as f64, self.target as f64);
        let fill = (self.w - self.r) as f64;
        self.level += (fill - self.level) * (frames as f64 / rate).min(1.0);
        let error = self.level - target;
        self.ratio = 1.0 + (error / rate * 0.1).clamp(-MAX_SLEW, MAX_SLEW);
        // Zu weit weg (Aussetzer, Ruhezustand): einmal ausblenden und neu ansetzen.
        if fill > target + rate * 0.15 || error > rate * 0.04 {
            self.skip = true;
        } else if error < -rate * 0.02 {
            self.starved = true;
        }
    }

    fn render(&mut self, out: &mut [[i16; 2]]) {
        self.adjust(out.len());
        if self.cover == 0.0 {
            self.sound.settle();
        }
        let need = (1.0 / self.fade) as u64 + 2 * HALF as u64;
        for frame in out {
            if self.w - self.r < need {
                self.starved = true;
            }
            if self.voice == 0.0 && !self.lost && (self.skip || self.starved) && self.w - self.r >= self.target {
                self.catch_up();
            }
            // Auch das früheste Sample, das die Interpolation anfasst, muss frei sein.
            let censor = self.least > 0 || self.r < self.until.saturating_add(HALF as u64);
            let speak = !censor && !self.starved && !self.skip && !self.lost;
            self.voice = ramp(self.voice, speak, self.fade);
            self.cover = ramp(self.cover, censor && !self.lost, self.fade);
            self.least = self.least.saturating_sub(1);

            let mut v = 0.0;
            if self.voice > 0.0 {
                v = self.sample() * self.voice;
            }
            if self.cover > 0.0 {
                v += self.sound.next() * self.cover;
            }
            *frame = [(v.clamp(-1.0, 1.0) * 32767.0).round() as i16; 2];

            // Bei Datenmangel nach dem Ausblenden stehen bleiben, bis Nachschub da ist.
            if !self.starved || self.voice > 0.0 {
                self.frac += self.ratio;
                let whole = self.frac as u64;
                self.frac -= whole as f64;
                self.r = (self.r + whole).min(self.w);
            }
        }
    }

    fn sample(&self) -> f32 {
        let at = self.frac * PHASES as f64;
        let (i, t) = (at as usize, at.fract() as f32);
        let (a, b) = (&self.sinc[i], &self.sinc[i + 1]);
        let mask = self.line.len() - 1;
        let first = self.r as usize + 1 - HALF;
        let sum = (0..HALF * 2).map(|k| self.line[(first + k) & mask] * (a[k] + (b[k] - a[k]) * t)).sum::<f32>();
        sum.clamp(-1.0, 1.0)
    }
}

fn ramp(v: f32, up: bool, step: f32) -> f32 {
    if up { (v + step).min(1.0) } else { (v - step).max(0.0) }
}

/// Gefensterter Sinus Cardinalis. Linear oder kubisch würde beim langsamen Wandern
/// der Phase die Zischlaute hörbar an- und abschwellen lassen.
fn sinc_table() -> Box<[[f32; HALF * 2]]> {
    use std::f64::consts::PI;
    (0..=PHASES)
        .map(|p| {
            let mut row = [0f64; HALF * 2];
            for (k, c) in row.iter_mut().enumerate() {
                let x = k as f64 - (HALF - 1) as f64 - p as f64 / PHASES as f64;
                let window = 0.42 + 0.5 * (PI * x / HALF as f64).cos() + 0.08 * (2.0 * PI * x / HALF as f64).cos();
                *c = if x.abs() < 1e-9 { 1.0 } else { (PI * x).sin() / (PI * x) * window };
            }
            let sum: f64 = row.iter().sum();
            row.map(|c| (c / sum) as f32)
        })
        .collect()
}

/// Ersatzton. Änderungen an Art, Höhe und Pegel gleiten ohne Knacken.
struct Sound {
    rate: f32,
    tone: Tone,
    pitch: f32,
    level: f32,
    now: f32,
    beep: f32,
    noise: f32,
    phase: f32,
    seed: u32,
}

impl Sound {
    fn new(rate: u32) -> Self {
        Sound { rate: rate as f32, tone: Tone::Beep, pitch: 1000.0, level: 0.0, now: 0.0, beep: 1.0, noise: 0.0, phase: 0.0, seed: 0x9e37_79b9 }
    }
    fn set(&mut self, tone: Tone, pitch: f32, level: f32) {
        (self.tone, self.pitch, self.level) = (tone, pitch, level);
    }
    /// Übernimmt Änderungen sofort, solange der Ton nicht zu hören ist.
    fn settle(&mut self) {
        self.now = self.level;
        self.beep = (self.tone == Tone::Beep) as u8 as f32;
        self.noise = (self.tone == Tone::Noise) as u8 as f32;
    }
    fn next(&mut self) -> f32 {
        let step = 1000.0 / (FADE_MS * self.rate);
        self.now += (self.level - self.now).clamp(-step, step);
        self.beep = ramp(self.beep, self.tone == Tone::Beep, step);
        self.noise = ramp(self.noise, self.tone == Tone::Noise, step);
        self.phase = (self.phase + self.pitch / self.rate).fract();
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let white = self.seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
        ((self.phase * std::f32::consts::TAU).sin() * self.beep + white * self.noise) * self.now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATE: u32 = 44_100;
    const NOLAG: Duration = Duration::ZERO;
    pub static LOOP: AtomicBool = AtomicBool::new(false);

    fn ms(n: u32) -> usize {
        (RATE * n / 1000) as usize
    }

    /// Treibt den Kern in 10-ms-Blöcken; `source` liefert das Sample zu jeder Aufnahmeposition.
    struct Rig<F: Fn(usize) -> f32> {
        core: Core,
        source: F,
        fed: usize,
        out: Vec<i16>,
    }

    impl<F: Fn(usize) -> f32> Rig<F> {
        fn new(delay: u32, tone: Tone, source: F) -> Self {
            let mut core = Core::new(RATE, delay);
            core.tone(tone, 1000.0, 0.5);
            Rig { core, source, fed: 0, out: vec![] }
        }
        fn feed(&mut self, n: usize) {
            let block: Vec<f32> = (self.fed..self.fed + n).map(&self.source).collect();
            self.fed += n;
            self.core.push(&block);
        }
        fn play(&mut self, n: usize) {
            let mut b = vec![[0i16; 2]; n];
            self.core.render(&mut b);
            self.out.extend(b.iter().map(|f| f[0]));
        }
        fn run(&mut self, millis: u32) {
            for _ in 0..millis / 10 {
                self.feed(441);
                self.play(441);
            }
        }
        fn hold(&mut self, pressed: bool, down: bool) {
            self.core.hold(pressed, down, NOLAG);
        }
    }

    fn count(core: &mut Core, blocks: usize) -> usize {
        let mut b = vec![[0i16; 2]; 441];
        (0..blocks)
            .map(|_| {
                core.push(&[0.0; 441]);
                core.render(&mut b);
                b.iter().filter(|f| f[0] != 0).count()
            })
            .sum()
    }

    #[test]
    fn delays_and_passes_voice_unchanged() {
        let mut t = Rig::new(500, Tone::Beep, |n| if n >= 44_100 { 0.25 } else { 0.0 });
        t.run(3000);
        let first = t.out.iter().position(|&v| v > 4000).unwrap();
        let delay = (first - 44_100) as i32 - ms(530) as i32;
        assert!(delay.abs() < 450, "{delay}");
        assert!(t.out[first + 100..].iter().all(|&v| (v - 8192).abs() <= 1));
    }

    #[test]
    fn nothing_from_the_range_leaks() {
        // Verboten ist alles ab Druck - Verzögerung bis zum Loslassen; nur dort ist das Signal nicht 0.
        for delay in [0, 5, 100, 700, 3000] {
            for held in [0, 50, 1000] {
                let press = ms(delay) + 2 * RATE as usize;
                let press = press - press % 441;
                let release = press + ms(held);
                let from = press - ms(delay);
                let mut t = Rig::new(delay, Tone::Silence, |n| {
                    if (from..release).contains(&n) { 0.9 } else { 0.0 }
                });
                while t.fed < press {
                    t.run(10);
                }
                t.hold(true, held > 0);
                t.run(held);
                t.hold(false, false);
                t.run(delay + 1000);
                assert!(t.out.iter().all(|&v| v == 0), "Verzögerung {delay}, gedrückt {held}");
                assert!(!t.core.active());
            }
        }
    }

    #[test]
    fn voice_around_the_range_survives() {
        // Gegenprobe: Kurz vor und nach dem Bereich bleibt die Stimme hörbar.
        let press = 2 * 44_100;
        let mut t = Rig::new(500, Tone::Silence, |_| 0.5);
        t.run(2000);
        t.hold(true, true);
        t.run(300);
        t.hold(false, false);
        t.run(2000);
        let quiet = t.out[press..].iter().filter(|&&v| v == 0).count();
        let end = t.out[press..].iter().rposition(|&v| v == 0).unwrap();
        // 300 ms gedrückt + 500 ms Verzögerung + Reserve und Nachlauf
        assert!((ms(800)..ms(880)).contains(&quiet), "{quiet}");
        assert!((ms(800)..ms(880)).contains(&end), "{end}");
        assert!(t.out[press - 441..press].iter().all(|&v| v > 16_000));
        assert!(t.out[press + end + 300..].iter().all(|&v| v > 16_000));
        // Blende: kein Sprung größer als eine Stufe
        let jump = t.out[press - 441..].windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap();
        assert!(jump < 200, "{jump}");
    }

    #[test]
    fn switches_to_the_tone_immediately() {
        let mut t = Rig::new(1000, Tone::Beep, |_| 0.0);
        t.run(2000);
        t.hold(true, true);
        assert!(!t.core.active());
        t.play(441);
        assert!(t.core.active());
        let peak = t.out[2 * 44_100..].iter().map(|v| v.abs()).max().unwrap();
        assert!((16_000..=16_384).contains(&peak), "{peak}");
    }

    #[test]
    fn tap_lasts_at_least_400_ms() {
        let mut t = Rig::new(0, Tone::Noise, |_| 0.0);
        t.run(1000);
        t.hold(true, false);
        t.run(2000);
        let n = t.out.iter().filter(|&&v| v != 0).count();
        assert!((ms(395)..ms(420)).contains(&n), "{n}");
        // Auch vor dem ersten Ton aus dem Mikrofon.
        let mut t = Rig::new(0, Tone::Noise, |_| 0.0);
        t.hold(true, false);
        t.play(ms(600));
        assert!(t.out.iter().filter(|&&v| v != 0).count() > ms(395));
    }

    #[test]
    fn overlapping_presses_merge() {
        let mut t = Rig::new(500, Tone::Noise, |_| 0.0);
        t.run(1000);
        t.hold(true, true);
        t.run(100);
        t.hold(false, false);
        t.run(300);
        // Der erste Bereich läuft noch: darf nicht enden, sondern wird verlängert.
        t.hold(true, true);
        t.hold(true, true);
        t.run(200);
        t.hold(false, false);
        t.run(2000);
        let on: Vec<usize> = (0..t.out.len()).filter(|&i| t.out[i] != 0).collect();
        assert!((44_100..44_110).contains(&on[0]));
        assert!(on.windows(2).all(|w| w[1] - w[0] < 20), "Lücke");
        let len = on[on.len() - 1] - on[0];
        assert!((ms(1100)..ms(1180)).contains(&len), "{len}");
    }

    #[test]
    fn lag_extends_the_tail() {
        let mut t = Rig::new(0, Tone::Noise, |_| 0.0);
        t.run(1000);
        t.hold(true, true);
        t.run(1000);
        t.core.hold(false, false, Duration::from_millis(200));
        t.run(1000);
        let n = t.out.iter().filter(|&&v| v != 0).count();
        assert!(n > ms(1230), "{n}");
    }

    #[test]
    fn drift_is_compensated_inaudibly() {
        for ppm in [-400.0, -100.0, 100.0, 400.0] {
            let w = TAU * 1000.0 / RATE as f64;
            let mut t = Rig::new(300, Tone::Beep, |n| ((n as f64 * w).sin() * 0.5) as f32);
            t.run(1000);
            let (mut owed, mut worst) = (0.0, 0f64);
            for _ in 0..12_000 {
                owed += 441.0 * (1.0 + ppm / 1e6);
                let n = owed as usize;
                owed -= n as f64;
                t.feed(n);
                t.play(441);
                worst = worst.max((t.core.w as f64 - t.core.r as f64 - t.core.target as f64).abs());
            }
            assert!(worst < ms(15) as f64, "{ppm} ppm: Füllstand weicht um {worst} ab");
            assert!(clicks(&t.out[ms(1000)..], 0.5).is_empty(), "{ppm} ppm");
        }
    }

    /// Stellen, an denen ein 1000-Hz-Sinus nicht glatt weiterläuft.
    fn clicks(v: &[i16], amplitude: f64) -> Vec<usize> {
        let c = 2.0 * (TAU * 1000.0 / RATE as f64).cos();
        let mut found: Vec<usize> = vec![];
        for i in 2..v.len() {
            let x = |k: usize| v[k] as f64 / 32767.0;
            if (x(i) - c * x(i - 1) + x(i - 2)).abs() > amplitude * 0.01 && found.last().is_none_or(|l| i - l > 400) {
                found.push(i);
            }
        }
        found
    }

    #[test]
    fn stalls_do_not_change_the_delay() {
        let mut t = Rig::new(500, Tone::Beep, |_| 0.3);
        t.run(2000);
        // Ausgabe hängt, das Mikrofon läuft weiter: alte Sprache wird verworfen.
        t.feed(ms(400));
        t.run(3000);
        assert!((t.core.w - t.core.r).abs_diff(t.core.target) < ms(12) as u64);
        // Mikrofon hängt kurz, die Ausgabe läuft weiter: Verzögerung wird wieder aufgebaut.
        t.play(ms(150));
        t.run(3000);
        assert!((t.core.w - t.core.r).abs_diff(t.core.target) < ms(12) as u64);
        // Sehr langer Stillstand der Ausgabe darf den Ringpuffer nicht überlaufen lassen.
        for _ in 0..1000 {
            t.feed(441);
        }
        assert!(t.core.w - t.core.r <= t.core.line.len() as u64);
    }

    #[test]
    fn censoring_survives_stalls() {
        // Druck, dann Sprung nach vorn: der Rest des Bereichs bleibt trotzdem weg.
        let press = 2 * RATE as usize;
        let mut t = Rig::new(1000, Tone::Silence, |n| {
            if (press - 44_100..press + ms(1000)).contains(&n) { 0.9 } else { 0.0 }
        });
        t.run(2000);
        t.hold(true, true);
        t.run(300);
        t.feed(ms(700));
        t.hold(false, false);
        t.run(3000);
        assert!(t.out.iter().all(|&v| v == 0));
    }

    #[test]
    fn lost_source_is_silent_and_never_stale() {
        let lost = 2 * RATE as usize;
        let mut t = Rig::new(1000, Tone::Beep, |n| if n < lost { 0.5 } else { 0.1 });
        t.run(2000);
        t.core.source_lost();
        let from = t.out.len();
        t.play(ms(500));
        // Auch gedrückt bleibt es still.
        t.hold(true, true);
        t.play(ms(500));
        assert!(!t.core.active());
        assert!(t.out[from..].iter().all(|&v| v == 0));
        t.hold(false, false);
        let from = t.out.len();
        t.core.tone(Tone::Silence, 1000.0, 0.0);
        t.run(3000);
        assert!(t.out[from..].iter().all(|&v| v < 3400), "alte Sprache");
        assert!(t.out[t.out.len() - 100..].iter().all(|&v| v > 3200), "Quelle kommt nicht zurück");
    }

    #[test]
    fn tone_changes_live_and_never_clips() {
        let mut t = Rig::new(100, Tone::Beep, |n| if n % 2 == 0 { 5.0 } else { f32::NAN });
        t.run(1000);
        t.core.tone(Tone::Beep, 500.0, 1.0);
        t.hold(true, true);
        t.run(500);
        let crossings = |v: &[i16]| v.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
        let n = t.out.len();
        assert!((49..=51).contains(&crossings(&t.out[n - 4410..])));
        t.core.tone(Tone::Beep, 2000.0, 0.1);
        t.run(200);
        let n = t.out.len();
        assert!((198..=202).contains(&crossings(&t.out[n - 4410..])));
        assert!(t.out[n - 4410..].iter().all(|v| v.abs() <= 3277));
        t.core.tone(Tone::Silence, 2000.0, 1.0);
        t.run(100);
        let n = t.out.len();
        assert!(t.out[n - 441..].iter().all(|&v| v == 0));
        assert!(t.core.active());
        t.core.tone(Tone::Noise, 2000.0, 0.2);
        assert!(count(&mut t.core, 10) > 4000);
        assert!(t.out.iter().all(|&v| v > i16::MIN));
    }

    fn options() -> Options {
        Options { enabled: true, source: None, delay_ms: 300, tone: Tone::Beep, pitch: 1000, level: 0.05 }
    }

    #[test]
    fn options_and_presses_pack() {
        let s = Shared::new(Options { delay_ms: 9999, pitch: 1, level: f32::NAN, tone: Tone::Noise, ..options() });
        assert_eq!(s.options.lock().unwrap().delay_ms, 3000);
        assert_eq!(unpack(s.tone.load(SeqCst)), (Tone::Noise, 200.0, 0.0));
        s.set(Options { pitch: 9999, level: 7.0, tone: Tone::Silence, ..options() });
        assert_eq!(unpack(s.tone.load(SeqCst)), (Tone::Silence, 4000.0, 1.0));
        s.press(true);
        s.press(false);
        assert_eq!(s.hold.load(SeqCst), 2);
        s.press(false);
        s.press(true);
        assert_eq!(s.hold.load(SeqCst), 5);
    }

    #[test]
    fn state_json() {
        let json = |status, active| serde_json::to_string(&State { status, active }).unwrap();
        assert_eq!(json(Status::NoCable, false), r#"{"status":"no_cable","active":false}"#);
        assert_eq!(json(Status::NoMic, false), r#"{"status":"no_mic","active":false}"#);
        assert_eq!(json(Status::Running, true), r#"{"status":"running","active":true}"#);
    }

}
