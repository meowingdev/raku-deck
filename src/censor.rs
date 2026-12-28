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
use crate::pulse::Pulse;
use crate::rakumic;
use libpulse_binding::def::BufferAttr;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;
use tokio::sync::{broadcast, watch};
/// So oft werden Geräte geprüft und Fehlversuche wiederholt.
const POLL: Duration = Duration::from_secs(1);
/// Takt der Engine: so viel wird je Runde gelesen und geschrieben.
const BLOCK_MS: u32 = 10;
/// Höchstens so viel liegt im Ausgabepuffer des Servers.
const QUEUE_MS: u32 = 30;
const RATE: u32 = 48_000;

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

pub fn start(options: Options, pulse: Option<Pulse>, state: watch::Sender<Arc<str>>, errors: broadcast::Sender<String>) -> Handle {
    let shared = Arc::new(Shared::new(options));
    let s = shared.clone();
    let thread = std::thread::spawn(move || supervise(&s, pulse.as_ref(), &state, &errors));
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

fn supervise(shared: &Arc<Shared>, pulse: Option<&Pulse>, state: &watch::Sender<Arc<str>>, errors: &broadcast::Sender<String>) {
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
            let plan = if o.enabled { resolve(&o, pulse).map(Some) } else { Ok(None) };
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
    let (p, s, supervisor) = (plan.clone(), stop.clone(), std::thread::current());
    let thread = std::thread::spawn(move || {
        let mic = p.mic.clone();
        let result = session(&shared, &p, &s, &supervisor, move |rate| {
            Ok(Box::new(Capture::open(&mic, rate)?) as Box<dyn Input>)
        });
        shared.running.store(false, SeqCst);
        shared.active.store(false, SeqCst);
        // Weckt die Aufsicht; ist der Thread dann noch nicht ganz fertig, greift ihr Takt.
        supervisor.unpark();
        result
    });
    Running { plan, stop, thread }
}

/// Sucht die Geräte. Öffnet nichts.
fn resolve(o: &Options, pulse: Option<&Pulse>) -> std::result::Result<Plan, Fault> {
    let p = pulse.ok_or_else(|| Fault(Status::Error, "Piepser: Kein Audio-Server. Läuft pipewire-pulse?".into()))?;
    let err = |e: String| Fault(Status::Error, format!("Piepser: {e}"));
    let sources = p.sources().map_err(err)?;
    if !sources.iter().any(|n| n.name == rakumic::SOURCE) {
        return Err(no_cable());
    }
    let mic = match &o.source {
        Some(m) => m.clone(),
        None => p.defaults().map_err(err)?.1,
    };
    // Das Raku-Mikrofon als Quelle wäre eine Schleife.
    if mic == rakumic::SOURCE || mic.starts_with(rakumic::SINK) {
        return Err(Fault(Status::NoMic, "Piepser: Bitte ein echtes Mikrofon als Quelle wählen".into()));
    }
    if !sources.iter().any(|n| n.name == mic) {
        return Err(no_mic());
    }
    Ok(Plan { mic, delay_ms: o.delay_ms })
}

/* ---------- Geräte ---------- */

trait Input {
    /// Wartet auf den nächsten Block und liefert ihn.
    fn read(&mut self) -> Result<Vec<f32>, Fault>;
    /// Alter des neuesten gelieferten Samples
    fn lag(&self) -> Duration;
}

fn bytes(rate: u32, ms: u32, frame: u32) -> u32 {
    rate * ms / 1000 * frame
}

/// Aufnahme vom Mikrofon, mono, der Server rechnet auf die gewünschte Rate um.
struct Capture {
    pulse: Simple,
    buf: Vec<u8>,
}

impl Capture {
    fn open(source: &str, rate: u32) -> Result<Self, Fault> {
        let spec = Spec { format: Format::F32le, channels: 1, rate };
        let block = bytes(rate, BLOCK_MS, 4);
        let attr = BufferAttr { maxlength: u32::MAX, tlength: u32::MAX, prebuf: u32::MAX, minreq: u32::MAX, fragsize: block };
        let pulse = Simple::new(None, "Raku Deck", Direction::Record, Some(source), "Raku Deck Mikrofon", &spec, None, Some(&attr))
            .map_err(|e| Fault(Status::Error, format!("Piepser: Mikrofon lässt sich nicht öffnen: {e}")))?;
        Ok(Capture { pulse, buf: vec![0; block as usize] })
    }
}

impl Input for Capture {
    fn read(&mut self) -> Result<Vec<f32>, Fault> {
        self.pulse.read(&mut self.buf).map_err(|_| no_mic())?;
        Ok(self.buf.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
    }
    fn lag(&self) -> Duration {
        self.pulse.get_latency().map_or(Duration::ZERO, |l| Duration::from_micros(l.0))
    }
}

/// Wiedergabe ins Raku-Mikrofon, Stereo, 16 Bit.
struct Output {
    pulse: Simple,
}

impl Output {
    fn open(rate: u32) -> Result<Self, Fault> {
        let spec = Spec { format: Format::S16le, channels: 2, rate };
        let block = bytes(rate, BLOCK_MS, 4);
        let attr = BufferAttr { maxlength: u32::MAX, tlength: bytes(rate, QUEUE_MS, 4), prebuf: block, minreq: block, fragsize: u32::MAX };
        let pulse = Simple::new(None, "Raku Deck", Direction::Playback, Some(rakumic::SINK), "Raku Deck Stimme", &spec, None, Some(&attr))
            .map_err(|_| no_cable())?;
        Ok(Output { pulse })
    }
    fn write(&self, frames: &[[i16; 2]]) -> Result<(), Fault> {
        let data: Vec<u8> = frames.iter().flat_map(|f| f.iter().flat_map(|s| s.to_le_bytes())).collect();
        self.pulse.write(&data).map_err(|_| no_cable())
    }
}

/// Eine Verbindung vom Mikrofon zum Raku-Mikrofon, bis `stop` oder ein Gerät ausfällt.
/// Mikrofon und Raku-Mikrofon laufen in PipeWire oft an verschiedenen Uhren. Deshalb liest
/// ein eigener Thread das Mikrofon, und der Ausgang holt im eigenen Takt feste Blöcke: Der
/// Füllstand des Kerns zeigt so den Uhrenunterschied, und der Kern gleicht ihn unhörbar aus.
fn session(
    shared: &Shared,
    plan: &Plan,
    stop: &AtomicBool,
    supervisor: &Thread,
    input: impl FnOnce(u32) -> std::result::Result<Box<dyn Input>, Fault> + Send + 'static,
) -> std::result::Result<(), Fault> {
    // Erst das Raku-Mikrofon: Fehlt es, wird das echte gar nicht angefasst.
    let output = Output::open(RATE)?;
    run_session(shared, plan, stop, supervisor, input, move |b| output.write(b))
}

/// Der Ablauf ohne Geräte, damit ihn ein Test mit künstlichen Uhren treiben kann.
fn run_session(
    shared: &Shared,
    plan: &Plan,
    stop: &AtomicBool,
    supervisor: &Thread,
    input: impl FnOnce(u32) -> std::result::Result<Box<dyn Input>, Fault> + Send + 'static,
    mut write: impl FnMut(&[[i16; 2]]) -> std::result::Result<(), Fault>,
) -> std::result::Result<(), Fault> {
    let core = Arc::new(Mutex::new(Core::new(RATE, plan.delay_ms)));
    let lag = Arc::new(AtomicU64::new(0));
    let ended = Arc::new(AtomicBool::new(false));
    let (opened_tx, opened) = std::sync::mpsc::channel::<()>();
    let (c, l, e) = (core.clone(), lag.clone(), ended.clone());
    // Das Mikrofon wird im lesenden Thread geöffnet; der Pulse-Strom bleibt so in einem Thread.
    let reader = std::thread::spawn(move || -> std::result::Result<(), Fault> {
        let res = (|| {
            let mut input = input(RATE)?;
            let _ = opened_tx.send(());
            while !e.load(SeqCst) {
                let samples = input.read()?;
                c.lock().unwrap().push(&samples);
                l.store(input.lag().as_micros() as u64, SeqCst);
            }
            Ok(())
        })();
        e.store(true, SeqCst);
        res
    });
    let finish = |reader: JoinHandle<std::result::Result<(), Fault>>| {
        ended.store(true, SeqCst);
        reader.join().unwrap_or_else(|_| Err(Fault(Status::Error, "Piepser: interner Fehler".into())))
    };
    // Scheitert das Öffnen, endet der Thread ohne Meldung; sein Ergebnis sagt warum.
    if opened.recv().is_err() {
        return finish(reader);
    }
    let mut seen = shared.seen.load(SeqCst);
    shared.running.store(true, SeqCst);
    supervisor.unpark();
    let mut block = vec![[0i16; 2]; (RATE * BLOCK_MS / 1000) as usize];
    while !stop.load(SeqCst) && !ended.load(SeqCst) {
        {
            let mut core = core.lock().unwrap();
            let hold = shared.hold.load(SeqCst);
            core.hold(hold >> 1 != seen >> 1, hold & 1 == 1, Duration::from_micros(lag.load(SeqCst)));
            seen = hold;
            shared.seen.store(hold, SeqCst);
            let (tone, pitch, level) = unpack(shared.tone.load(SeqCst));
            core.tone(tone, pitch, level);
            core.render(&mut block);
            if core.active() != shared.active.load(SeqCst) {
                shared.active.store(core.active(), SeqCst);
                supervisor.unpark();
            }
        }
        // Blockiert, bis im Ausgang Platz ist: Das ist der Takt des Raku-Mikrofons.
        if let Err(f) = write(&block) {
            let _ = finish(reader);
            return Err(f);
        }
    }
    finish(reader)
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
    /// Unter Linux blockiert das Lesen stattdessen; der Kern kann es weiter.
    #[cfg_attr(not(test), allow(dead_code))]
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


    /// Mikrofon mit eigener Uhr: liefert alle `every` 480 Samples eines Tons.
    struct SlowMic {
        every: Duration,
        n: usize,
    }

    impl Input for SlowMic {
        fn read(&mut self) -> std::result::Result<Vec<f32>, Fault> {
            std::thread::sleep(self.every);
            let block = (0..480).map(|i| ((self.n + i) as f32 * 0.06).sin() * 0.5).collect();
            self.n += 480;
            Ok(block)
        }
        fn lag(&self) -> Duration {
            Duration::ZERO
        }
    }

    #[test]
    fn output_keeps_its_own_clock() {
        let shared = Shared::new(Options { enabled: true, source: None, delay_ms: 100, tone: Tone::Beep, pitch: 1000, level: 0.5 });
        let plan = Plan { mic: String::new(), delay_ms: 100 };
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1000));
            s.store(true, SeqCst);
        });
        // Das Mikrofon liefert nur halb so schnell, wie der Ausgang abholt.
        let mut writes = 0;
        let res = run_session(&shared, &plan, &stop, &std::thread::current(), |_| Ok(Box::new(SlowMic { every: Duration::from_millis(20), n: 0 }) as Box<dyn Input>), |b| {
            assert_eq!(b.len(), 480);
            writes += 1;
            std::thread::sleep(Duration::from_millis(10));
            Ok(())
        });
        assert!(res.is_ok());
        // Gleichschritt mit dem Mikrofon ergäbe etwa 50; der Ausgang bestimmt den Takt.
        assert!((85..=105).contains(&writes), "{writes} Blöcke");
    }

    #[test]
    fn broken_mic_ends_the_session_with_its_fault() {
        let shared = Shared::new(Options { enabled: true, source: None, delay_ms: 100, tone: Tone::Beep, pitch: 1000, level: 0.5 });
        let plan = Plan { mic: String::new(), delay_ms: 100 };
        let stop = AtomicBool::new(false);
        let res = run_session(&shared, &plan, &stop, &std::thread::current(), |_| Err(no_mic()), |_| Ok(()));
        assert_eq!(res.unwrap_err().0, Status::NoMic);
        assert!(!shared.running.load(SeqCst));
    }

    /* ---------- Am echten Audio-Server: cargo test censor -- --ignored --test-threads=1 ---------- */

    /// Nimmt eine Quelle mono in 48 kHz auf, nur in den Speicher.
    fn record(source: &str, secs: f64) -> std::thread::JoinHandle<Vec<i16>> {
        let source = source.to_string();
        std::thread::spawn(move || {
            use libpulse_binding::sample::{Format, Spec};
            use libpulse_binding::stream::Direction;
            let spec = Spec { format: Format::S16le, channels: 1, rate: 48_000 };
            let s = libpulse_simple_binding::Simple::new(None, "Raku Test", Direction::Record, Some(&source), "Test", &spec, None, None).unwrap();
            let mut buf = vec![0u8; (secs * 48_000.0) as usize * 2];
            s.read(&mut buf).unwrap();
            buf.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
        })
    }

    /// Amplitude einer Frequenz je 10-ms-Fenster bei 48 kHz
    fn band48(v: &[i16], hz: f64) -> Vec<f64> {
        v.as_chunks::<480>().0.iter()
            .map(|c| {
                let (mut a, mut b) = (0.0, 0.0);
                for (i, &x) in c.iter().enumerate() {
                    let p = TAU * hz * i as f64 / 48_000.0;
                    a += x as f64 * p.cos();
                    b += x as f64 * p.sin();
                }
                a.hypot(b) * 2.0 / 480.0 / 32767.0
            })
            .collect()
    }

    fn first_above(v: &[f64], limit: f64) -> Option<usize> {
        v.iter().position(|&x| x > limit)
    }

    #[test]
    #[ignore = "braucht PipeWire, legt kurz Test-Geräte und das Raku-Mikrofon an"]
    fn device_full_engine() {
        let p = crate::pulse::connect().unwrap();
        for (i, _, a) in p.modules().unwrap() {
            if a.contains("raku_deck_test=1") {
                p.unload_module(i).unwrap();
            }
        }
        // Künstliches Mikrofon: ein Sink, dessen Mithörquelle als echtes Mikrofon erscheint.
        let speaker = p.load_module("module-null-sink", "sink_name=raku_test_voice rate=48000 raku_deck_test=1").unwrap();
        let mic = p.load_module("module-remap-source", "master=raku_test_voice.monitor source_name=raku_test_mic raku_deck_test=1").unwrap();
        crate::rakumic::ensure(&p).unwrap();
        // Räumt auch auf, wenn eine Prüfung unten scheitert.
        struct Cleanup(crate::pulse::Pulse);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                crate::rakumic::remove(&self.0);
                for (i, _, a) in self.0.modules().unwrap_or_default() {
                    if a.contains("raku_deck_test=1") {
                        let _ = self.0.unload_module(i);
                    }
                }
            }
        }
        let _cleanup = Cleanup(p.clone());

        let (state, errors) = (watch::channel::<Arc<str>>("null".into()).0, broadcast::channel(8).0);
        let o = Options { enabled: true, source: Some("raku_test_mic".into()), delay_ms: 500, tone: Tone::Beep, pitch: 1000, level: 0.5 };
        let o2 = o.clone();
        let h = start(o, Some(p.clone()), state, errors);
        let t0 = Instant::now();
        while !h.running() {
            assert!(t0.elapsed() < Duration::from_secs(5), "Engine startet nicht");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(600));

        // 440 Hz für 2 s ins künstliche Mikrofon; beide Seiten gleichzeitig aufnehmen.
        let wav = std::env::temp_dir().join("raku_test_voice.wav");
        crate::tools::run("ffmpeg", &["-y", "-v", "error", "-f", "lavfi", "-i", "aevalsrc=0.5*sin(2*PI*440*t):d=2:s=48000", &wav.to_string_lossy()]).unwrap();
        let direct = record("raku_test_mic", 3.5);
        let censored = record(crate::rakumic::SOURCE, 3.5);
        std::thread::sleep(Duration::from_millis(200));
        let mut play = std::process::Command::new("paplay").args(["--volume=65536", "-d", "raku_test_voice", &wav.to_string_lossy()]).spawn().unwrap();
        // Bei 1,0 s des Tons kurz drücken: Ein Tipp ersetzt mindestens 400 ms.
        std::thread::sleep(Duration::from_millis(1000));
        h.hold(true);
        std::thread::sleep(Duration::from_millis(50));
        h.hold(false);
        let _ = play.wait();
        let (direct, censored) = (direct.join().unwrap(), censored.join().unwrap());

        let (d440, c440, c1k) = (band48(&direct, 440.0), band48(&censored, 440.0), band48(&censored, 1000.0));
        let on_direct = first_above(&d440, 0.1).expect("Ton am Test-Mikrofon");
        let on_censored = first_above(&c440, 0.1).expect("Stimme kommt im Raku-Mikrofon an");
        let lag_ms = (on_censored as i64 - on_direct as i64) * 10;
        assert!((440..=640).contains(&lag_ms), "Verzögerung {lag_ms} ms");
        let beep = first_above(&c1k, 0.1).expect("Piep kommt an");
        let beep_len = c1k[beep..].iter().take_while(|&&x| x > 0.1).count() * 10;
        assert!(beep_len >= 380, "Piep nur {beep_len} ms");
        // Während des Pieps ist die Stimme (0,5) weg. Bei 10-ms-Fenstern streut der Piep
        // selbst mit etwa 0,04 ins 440-Hz-Band.
        assert!(c440[beep + 2..beep + beep_len / 10 - 2].iter().all(|&x| x < 0.1), "Stimme leckt durch");

        h.options(Options { enabled: false, ..o2 });
        std::thread::sleep(Duration::from_millis(200));
        let _ = (mic, speaker);
    }
}
