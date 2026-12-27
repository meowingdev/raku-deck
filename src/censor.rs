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
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{E_ACCESSDENIED, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW};
use windows::core::{HSTRING, Result, w};

/// Teil des Gerätenamens; davor steht je nach Sprache "Speakers", "Lautsprecher", "Mikrofon" …
pub const CABLE: &str = "(Steam Streaming Microphone)";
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
        com_init();
        supervise(&s, &state, &errors)
    });
    Handle { shared, supervisor: thread.thread().clone() }
}

fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/* ---------- Aufsicht ---------- */

/// Warum gerade nichts läuft. Der Text geht an die Oberfläche.
#[derive(Clone, PartialEq, Debug)]
struct Fault(Status, String);

impl Fault {
    fn cable(e: windows::core::Error) -> Self {
        match e.code() {
            AUDCLNT_E_DEVICE_IN_USE => {
                Fault(Status::Busy, "Piepser: Ein anderes Programm belegt das Steam-Mikrofon exklusiv".into())
            }
            AUDCLNT_E_DEVICE_INVALIDATED => no_cable(),
            AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => Fault(
                Status::Error,
                "Piepser: Windows erlaubt für das Steam-Mikrofon keinen exklusiven Zugriff (Geräteeigenschaften, Erweitert)".into(),
            ),
            _ => Fault(Status::Error, format!("Piepser: Steam-Mikrofon lässt sich nicht öffnen: {e}")),
        }
    }
    fn mic(e: windows::core::Error) -> Self {
        match e.code() {
            AUDCLNT_E_DEVICE_INVALIDATED => no_mic(),
            AUDCLNT_E_DEVICE_IN_USE => {
                Fault(Status::Error, "Piepser: Ein anderes Programm belegt das Mikrofon exklusiv".into())
            }
            E_ACCESSDENIED => {
                Fault(Status::Error, "Piepser: Windows verweigert den Zugriff aufs Mikrofon (Datenschutz-Einstellungen)".into())
            }
            _ => Fault(Status::Error, format!("Piepser: Mikrofon lässt sich nicht öffnen: {e}")),
        }
    }
}

fn no_cable() -> Fault {
    Fault(Status::NoCable, "Piepser: Steam Streaming Microphone fehlt".into())
}

fn no_mic() -> Fault {
    Fault(Status::NoMic, "Piepser: Mikrofon nicht gefunden".into())
}

/// Woraus eine laufende Verbindung besteht. Ändert sich etwas daran, wird neu aufgebaut.
#[derive(Clone, PartialEq, Debug)]
struct Plan {
    mic: String,
    speaker: String,
    listener: String,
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
    let (p, s, supervisor) = (plan.clone(), stop.clone(), std::thread::current());
    let thread = std::thread::spawn(move || {
        com_init();
        let _mm = ProAudio::enter();
        let mic = p.mic.clone();
        let result = session(&shared, &p, &s, &supervisor, |rate| {
            Ok(Box::new(Capture::open(&mic, rate).map_err(Fault::mic)?) as Box<dyn Input>)
        });
        shared.running.store(false, SeqCst);
        shared.active.store(false, SeqCst);
        // Weckt die Aufsicht; ist der Thread dann noch nicht ganz fertig, greift ihr Takt.
        supervisor.unpark();
        result
    });
    Running { plan, stop, thread }
}

/// Sucht die Geräte. Öffnet nichts. Solange das bekannte Kabel da ist, entfällt die teure Suche.
fn resolve(o: &Options, known: Option<&Plan>) -> std::result::Result<Plan, Fault> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| Fault(Status::Error, format!("Piepser: {e}")))?;
        let present = |id: &String| {
            let state = devices.GetDevice(&HSTRING::from(id.as_str())).and_then(|d| d.GetState());
            state.is_ok_and(|s| s == DEVICE_STATE_ACTIVE)
        };
        let known = known.filter(|p| present(&p.speaker) && present(&p.listener));
        let (speaker, listener) = match known {
            Some(p) => (p.speaker.clone(), p.listener.clone()),
            None => (
                find_cable(&devices, eRender).ok_or_else(no_cable)?,
                find_cable(&devices, eCapture).ok_or_else(no_cable)?,
            ),
        };
        let mic = match &o.source {
            Some(id) => devices.GetDevice(&HSTRING::from(id.as_str())),
            None => devices.GetDefaultAudioEndpoint(eCapture, eCommunications),
        }
        .ok()
        .filter(|d| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE))
        .ok_or_else(no_mic)?;
        let mic_id = device_id(&mic).ok_or_else(no_mic)?;
        // Das virtuelle Mikrofon als Quelle wäre eine Schleife. Auch andere Endpunkte
        // desselben Geräts und Ausgabegeräte scheiden aus.
        let looped = mic_id == listener || mic_id == speaker || device_name(&mic).contains(CABLE);
        if (looped && !loop_allowed()) || !mic_id.starts_with("{0.0.1.") {
            return Err(Fault(Status::NoMic, "Piepser: Bitte ein echtes Mikrofon als Quelle wählen".into()));
        }
        Ok(Plan { mic: mic_id, speaker, listener, delay_ms: o.delay_ms })
    }
}

/// Nur der Gerätetest darf das virtuelle Mikrofon als Quelle nehmen.
fn loop_allowed() -> bool {
    #[cfg(test)]
    return tests::LOOP.load(SeqCst);
    #[cfg(not(test))]
    false
}

fn find_cable(devices: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    unsafe {
        let list = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE).ok()?;
        (0..list.GetCount().ok()?)
            .filter_map(|i| list.Item(i).ok())
            .find(|d| device_name(d).contains(CABLE))
            .and_then(|d| device_id(&d))
    }
}

fn device_name(d: &IMMDevice) -> String {
    unsafe {
        d.OpenPropertyStore(STGM_READ)
            .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName))
            .map(|v| v.to_string())
            .unwrap_or_default()
    }
}

fn device_id(d: &IMMDevice) -> Option<String> {
    unsafe {
        let p = d.GetId().ok()?;
        let id = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        id
    }
}

/* ---------- Geräte ---------- */

/// Meldet den Thread beim Windows-Multimediadienst an, damit Last ihn nicht verdrängt.
struct ProAudio(Option<HANDLE>);

impl ProAudio {
    fn enter() -> Self {
        let mut task = 0;
        ProAudio(unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task).ok() })
    }
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
        }
    }
}

/// Aktuelle Zeit in 100 ns, dieselbe Uhr wie die Zeitstempel von WASAPI.
fn now_100ns() -> i64 {
    let (mut t, mut f) = (0, 1);
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (t as i128 * 10_000_000 / f.max(1) as i128) as i64
}

fn format(rate: u32, channels: u16, float: bool) -> WAVEFORMATEX {
    let bits = if float { 32 } else { 16 };
    let align = channels * bits / 8;
    WAVEFORMATEX {
        wFormatTag: if float { 3 } else { 1 },
        nChannels: channels,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * align as u32,
        nBlockAlign: align,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

/// Bewusst über die ID geöffnet, nicht über die Rolle "Kommunikation":
/// Sonst würde Windows während der Aufnahme andere Programme leiser stellen.
fn client(id: &str) -> Result<IAudioClient> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)
    }
}

/// Rate der Mikrofonseite, sie gibt für alles den Takt vor.
fn mix_rate(id: &str) -> Result<u32> {
    unsafe {
        let mix = client(id)?.GetMixFormat()?;
        let rate = (*mix).nSamplesPerSec;
        CoTaskMemFree(Some(mix as *const _));
        Ok(rate)
    }
}

trait Input {
    /// Schiebt alles Neue in den Kern und liefert die Anzahl der Samples.
    fn read(&mut self, core: &mut Core) -> Result<usize>;
    /// Alter des neuesten gelieferten Samples
    fn lag(&self) -> Duration;
}

/// Aufnahme im geteilten Modus, mono, Windows rechnet auf die gewünschte Rate um.
struct Capture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    rate: u32,
    /// Geräteposition und Zeit (100 ns) am Ende des letzten Pakets
    end: Option<(u64, i64)>,
}

impl Capture {
    fn open(id: &str, rate: u32) -> Result<Self> {
        unsafe {
            let client = client(id)?;
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            // Eine halbe Sekunde Puffer: So geht nichts verloren, wenn der Thread einmal hängt.
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 5_000_000, 0, &format(rate, 1, true), None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Capture { client, capture, rate, end: None })
        }
    }

    fn packets(&mut self, mut take: impl FnMut(&[f32])) -> Result<usize> {
        let mut total = 0;
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut flags, mut pos, mut time) = (std::ptr::null_mut(), 0, 0, 0, 0);
                self.capture.GetBuffer(&mut data, &mut n, &mut flags, Some(&mut pos), Some(&mut time))?;
                if n == 0 {
                    break;
                }
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    for _ in 0..n {
                        take(&[0.0]);
                    }
                } else {
                    take(std::slice::from_raw_parts(data as *const f32, n as usize));
                }
                self.capture.ReleaseBuffer(n)?;
                if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 {
                    self.end = Some((pos + n as u64, time as i64 + n as i64 * 10_000_000 / self.rate as i64));
                }
                total += n as usize;
            }
        }
        Ok(total)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

impl Input for Capture {
    fn read(&mut self, core: &mut Core) -> Result<usize> {
        self.packets(|s| core.push(s))
    }
    fn lag(&self) -> Duration {
        self.end.map_or(Duration::ZERO, |(_, t)| Duration::from_nanos((now_100ns() - t).max(0) as u64 * 100))
    }
}

/// Exklusive Ausgabe ins virtuelle Mikrofon.
struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    clock_rate: f64,
    rate: f64,
    size: u32,
    queue: u32,
}

impl Output {
    fn open(id: &str, rate: u32) -> Result<Self> {
        unsafe {
            let client = client(id)?;
            let nominal = (rate as f64 * OVERFEED).round() as u32;
            let (mut period, mut least) = (0, 0);
            client.GetDevicePeriod(Some(&mut period), Some(&mut least))?;
            let wave = format(nominal, 2, false);
            client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, 0, period * 4, 0, &wave, None)?;
            let (size, render, clock): (_, _, IAudioClock) =
                (client.GetBufferSize()?, client.GetService()?, client.GetService()?);
            let clock_rate = clock.GetFrequency()? as f64;
            let queue = (rate * QUEUE_MS / 1000).min(size);
            let mut out = Output { client, render, clock, clock_rate, rate: nominal as f64, size, queue };
            out.feed(|b| b.fill([0; 2]))?;
            out.client.Start()?;
            Ok(out)
        }
    }

    /// Füllt den Puffer bis zur gewünschten Höhe. Der Rest des Ringpuffers wird jedes Mal
    /// genullt: Kommt der Thread zu spät, spielt der Treiber Stille statt alter Sprache.
    fn feed(&mut self, fill: impl FnOnce(&mut [[i16; 2]])) -> Result<()> {
        unsafe {
            let queued = self.client.GetCurrentPadding()?;
            if queued >= self.queue {
                return Ok(());
            }
            let free = self.size - queued;
            let data = self.render.GetBuffer(free)? as *mut [i16; 2];
            let all = std::slice::from_raw_parts_mut(data, free as usize);
            let (now, rest) = all.split_at_mut((self.queue - queued) as usize);
            fill(now);
            rest.fill([0; 2]);
            self.render.ReleaseBuffer(now.len() as u32, 0)
        }
    }

    /// Gespielte Frames und Zeitpunkt der Messung
    fn position(&self) -> Result<(f64, i64)> {
        let (mut pos, mut time) = (0, 0);
        unsafe { self.clock.GetPosition(&mut pos, Some(&mut time))? };
        Ok((pos as f64 / self.clock_rate * self.rate, time as i64))
    }

    fn pause(&self) -> Result<()> {
        unsafe {
            self.client.Stop()?;
            std::thread::sleep(PAUSE);
            self.client.Start()
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = self.client.Reset();
        }
    }
}

/// Schätzt den Vorrat im Treiber: gespielte minus aufgenommene Frames, gemessen am
/// kleinsten je gesehenen Wert. Weniger als leer geht nicht, dort setzt der Treiber Nullen ein.
#[derive(Default)]
struct Reserve {
    smooth: Option<f64>,
    least: f64,
}

impl Reserve {
    fn update(&mut self, difference: f64) -> f64 {
        let s = self.smooth.map_or(difference, |s| s + (difference - s) * 0.2);
        self.least = if self.smooth.is_none() { s } else { self.least.min(s) };
        self.smooth = Some(s);
        s - self.least
    }
    fn paused(&mut self, frames: f64) {
        if let Some(s) = &mut self.smooth {
            *s -= frames;
        }
    }
}

/// Eine Verbindung vom Mikrofon zum virtuellen Mikrofon, bis `stop` oder ein Gerät ausfällt.
/// Alles läuft in diesem einen Thread, dadurch braucht der Audiopfad keine Sperren.
fn session(
    shared: &Shared,
    plan: &Plan,
    stop: &AtomicBool,
    supervisor: &Thread,
    input: impl FnOnce(u32) -> std::result::Result<Box<dyn Input>, Fault>,
) -> std::result::Result<(), Fault> {
    let rate = mix_rate(&plan.listener).map_err(Fault::cable)?;
    let mut core = Core::new(rate, plan.delay_ms);
    // Erst das Kabel: Ist es belegt, wird das Mikrofon gar nicht angefasst.
    let mut output = Output::open(&plan.speaker, rate).map_err(Fault::cable)?;
    // Hält zugleich den Treiber in Gang, auch wenn sonst niemand zuhört.
    let mut listener = Capture::open(&plan.listener, rate).map_err(Fault::cable)?;
    let mut input = input(rate)?;
    let limit = (rate * RESERVE_MS / 1000) as f64;
    let mut reserve = Reserve::default();
    let started = Instant::now();
    let mut heard = started;
    let mut seen = shared.seen.load(SeqCst);
    shared.running.store(true, SeqCst);
    supervisor.unpark();

    let mut tick = 0u32;
    while !stop.load(SeqCst) {
        // Reihenfolge ist wichtig: erst alles Gesagte holen, dann die Taste, dann ausgeben.
        if input.read(&mut core).map_err(Fault::mic)? > 0 {
            heard = Instant::now();
        } else if heard.elapsed() > LOST {
            return Err(no_mic());
        } else if heard.elapsed() > SILENT {
            core.source_lost();
        }
        let hold = shared.hold.load(SeqCst);
        core.hold(hold >> 1 != seen >> 1, hold & 1 == 1, input.lag());
        seen = hold;
        shared.seen.store(hold, SeqCst);
        let (tone, pitch, level) = unpack(shared.tone.load(SeqCst));
        core.tone(tone, pitch, level);
        output.feed(|b| core.render(b)).map_err(Fault::cable)?;

        if core.active() != shared.active.load(SeqCst) {
            shared.active.store(core.active(), SeqCst);
            supervisor.unpark();
        }

        tick = tick.wrapping_add(1);
        if !tick.is_multiple_of(RESERVE_EVERY) {
            std::thread::sleep(TICK);
            continue;
        }
        listener.packets(|_| {}).map_err(Fault::cable)?;
        if let Some((frames, time)) = listener.end.filter(|_| started.elapsed() > SILENT) {
            let (played, at) = output.position().map_err(Fault::cable)?;
            let recorded = frames as f64 + (at - time) as f64 * rate as f64 / 1e7;
            if reserve.update(played - recorded) > limit {
                output.pause().map_err(Fault::cable)?;
                reserve.paused(PAUSE.as_secs_f64() * rate as f64);
            }
        }
        std::thread::sleep(TICK);
    }
    Ok(())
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

    #[test]
    fn reserve_is_measured_from_the_lowest_point() {
        let mut r = Reserve::default();
        for _ in 0..200 {
            r.update(5000.0);
        }
        for _ in 0..200 {
            assert!(r.update(4000.0) < 1.0);
        }
        let mut v = 0.0;
        for _ in 0..200 {
            v = r.update(4500.0);
        }
        assert!((v - 500.0).abs() < 1.0);
    }

    /* ---------- Am echten Gerät: cargo test censor -- --ignored --nocapture ---------- */

    /// Künstliches Mikrofon mit eigener, leicht falscher Uhr.
    struct Synth<F: FnMut(f64) -> f64> {
        begin: Instant,
        rate: f64,
        sent: u64,
        wave: F,
        /// Zeitpunkt, zu dem der Audio-Thread einmal 300 ms hängt
        hang: Option<f64>,
    }

    impl<F: FnMut(f64) -> f64> Input for Synth<F> {
        fn read(&mut self, core: &mut Core) -> Result<usize> {
            let t = self.begin.elapsed().as_secs_f64();
            if self.hang.is_some_and(|h| t > h) {
                self.hang = None;
                std::thread::sleep(Duration::from_millis(300));
            }
            let due = (self.begin.elapsed().as_secs_f64() * self.rate) as u64 / 441 * 441;
            let n = due.saturating_sub(self.sent) as usize;
            for _ in 0..n {
                core.push(&[(self.wave)(self.sent as f64 / self.rate) as f32]);
                self.sent += 1;
            }
            Ok(n)
        }
        fn lag(&self) -> Duration {
            Duration::from_secs_f64((self.begin.elapsed().as_secs_f64() - self.sent as f64 / self.rate).max(0.0))
        }
    }

    /// Bricht ab, falls gerade ein Programm am virtuellen Mikrofon lauscht.
    fn cable() -> Plan {
        com_init();
        unsafe {
            let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let (speaker, listener) = (find_cable(&e, eRender).unwrap(), find_cable(&e, eCapture).unwrap());
            let m: IAudioSessionManager2 =
                e.GetDevice(&HSTRING::from(listener.as_str())).unwrap().Activate(CLSCTX_ALL, None).unwrap();
            let list = m.GetSessionEnumerator().unwrap();
            for i in 0..list.GetCount().unwrap() {
                let active = list.GetSession(i).unwrap().GetState().unwrap() == AudioSessionStateActive;
                assert!(!active, "Am Steam-Mikrofon hört gerade jemand zu, Test abgebrochen");
            }
            Plan { mic: String::new(), speaker, listener, delay_ms: 500 }
        }
    }

    /// Nimmt nur das virtuelle Mikrofon auf, nur in den Speicher.
    /// Liefert die Samples und den Zeitpunkt (100 ns) des ersten.
    fn record(id: String, secs: f64) -> JoinHandle<(Vec<i16>, i64)> {
        std::thread::spawn(move || {
            com_init();
            let mut c = Capture::open(&id, RATE).unwrap();
            let (mut v, mut start) = (Vec::with_capacity((secs * 45_000.0) as usize), 0);
            let begin = Instant::now();
            while begin.elapsed().as_secs_f64() < secs {
                c.packets(|s| v.extend(s.iter().map(|x| (x * 32767.0) as i16))).unwrap();
                if let (0, Some((_, t))) = (start, c.end) {
                    start = t - v.len() as i64 * 10_000_000 / RATE as i64;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            (v, start)
        })
    }

    /// Amplitude einer Frequenz je 10-ms-Fenster
    fn band(v: &[i16], hz: f64) -> Vec<f64> {
        v.chunks_exact(441)
            .map(|c| {
                let (mut a, mut b) = (0.0, 0.0);
                for (i, &x) in c.iter().enumerate() {
                    let p = TAU * hz * i as f64 / RATE as f64;
                    a += x as f64 * p.cos();
                    b += x as f64 * p.sin();
                }
                a.hypot(b) * 2.0 / 441.0 / 32767.0
            })
            .collect()
    }

    static DEVICE: Mutex<()> = Mutex::new(());

    #[test]
    #[ignore = "braucht das Steam Streaming Microphone"]
    fn device_continuity_and_retroactive_censoring() {
        let _one = DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let plan = cable();
        let shared = Arc::new(Shared::new(Options { level: 0.05, pitch: 600, ..options() }));
        let stop = Arc::new(AtomicBool::new(false));
        let secs: f64 = std::env::var("RAKU_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(40.0);
        let (mark, word, press, hang) = (secs + 1.0, secs + 3.0, secs + 3.3, secs + 6.0);
        let recorder = record(plan.listener.clone(), secs + 9.0);
        std::thread::sleep(Duration::from_millis(200));
        let (zero, begin) = (now_100ns(), Instant::now());
        let (s, p, x) = (shared.clone(), plan.clone(), stop.clone());
        let worker = std::thread::spawn(move || {
            com_init();
            let _mm = ProAudio::enter();
            let me = std::thread::current();
            session(&s, &p, &x, &me, |_| {
                let wave = move |t: f64| {
                    // Marke zur Laufzeitmessung und "Schimpfwort" liegen auf eigenen Frequenzen.
                    let hz = if (mark..mark + 0.1).contains(&t) {
                        3500.0
                    } else if (word..word + 0.2).contains(&t) {
                        2500.0
                    } else {
                        1000.0
                    };
                    (TAU * hz * t).sin() * 0.05
                };
                Ok(Box::new(Synth { begin, rate: 44_100.0 * 1.00015, sent: 0, wave, hang: Some(hang) }) as Box<dyn Input>)
            })
        });
        let wait = |t: f64| std::thread::sleep(Duration::from_secs_f64((t - begin.elapsed().as_secs_f64()).max(0.0)));
        wait(press);
        let pressed = now_100ns();
        shared.press(true);
        wait(press + 0.1);
        shared.press(false);
        wait(secs + 7.5);
        assert!(!worker.is_finished(), "{:?}", worker.join());
        stop.store(true, SeqCst);
        worker.join().unwrap().unwrap();
        let stopped = now_100ns();
        let (v, start) = recorder.join().unwrap();
        let at = |t: i64| ((t - start) as f64 / 1e7 * RATE as f64).max(0.0) as usize;
        let sec = |t: f64| at(zero + (t * 1e7) as i64);

        // Durchgehender Ton, ab dem Moment, in dem die Stimme einsetzt
        let first = v.iter().position(|x| x.abs() > 800).unwrap();
        let steady = &v[first + ms(50)..sec(mark)];
        let bad = clicks(steady, 0.05);
        let ups: Vec<usize> = (1..steady.len()).filter(|&i| steady[i - 1] < 0 && steady[i] >= 0).collect();
        let hz = (ups.len() - 1) as f64 * RATE as f64 / (ups[ups.len() - 1] - ups[0]) as f64;
        println!("Stimme ab {:.0} ms, {:.1} s geprüft, {hz:.2} Hz, Störstellen: {bad:?}",
            (first as f64 - sec(0.0) as f64) / 44.1, steady.len() as f64 / RATE as f64);

        // Laufzeit über die Marke
        let marks = band(&v[sec(mark)..sec(mark + 1.5)], 3500.0);
        let latency = marks.iter().position(|&a| a > 0.025).unwrap() * 10;
        // Schimpfwort und Piepton
        let from = sec(word);
        let curse = band(&v[from..sec(hang)], 2500.0).into_iter().fold(0.0, f64::max);
        let beep = band(&v[at(pressed)..sec(hang)], 600.0);
        let on = beep.iter().position(|&a| a > 0.025).unwrap() * 10;
        let len = beep.iter().filter(|&&a| a > 0.025).count() * 10;
        println!("Laufzeit {latency} ms (davon 500 eingestellt), Piepton nach {on} ms für {len} ms, Schimpfwort-Rest {curse:.5}");

        // Hängender Thread: kein Wiederholen alter Sprache
        println!("Hänger ab 0 ms: {:.3?}", band(&v[sec(hang)..sec(hang + 0.5)], 1000.0));
        let hung = band(&v[sec(hang + 0.1)..sec(hang + 0.22)], 1000.0).into_iter().fold(0.0, f64::max);
        let after = v[at(stopped) + ms(120)..].iter().map(|x| x.abs()).max().unwrap();
        println!("Rest bei hängendem Thread {hung:.5}, nach dem Stopp {after}");
        assert!(bad.is_empty());
        assert!((hz - 1000.0).abs() < 1.5);
        assert!(latency < 650 && on <= 100 && len >= 550);
        assert!(curse < 0.002);
        assert!(hung < 0.001 && after <= 1);
    }

    /// Der ganze Weg über `start`. Quelle ist das virtuelle Mikrofon selbst, kein echtes.
    #[test]
    #[ignore = "braucht das Steam Streaming Microphone"]
    fn device_full_engine() {
        let _one = DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let plan = cable();
        let (state, rx) = watch::channel::<Arc<str>>(Arc::from(""));
        let (errors, mut failed) = broadcast::channel(8);
        let until = |what: &str| {
            let t = Instant::now();
            while !rx.borrow().contains(what) {
                assert!(t.elapsed() < Duration::from_secs(4), "{what} erwartet, ist {}", *rx.borrow());
                std::thread::sleep(Duration::from_millis(2));
            }
            t.elapsed()
        };
        let looped = Options { source: Some(plan.listener.clone()), ..options() };
        let h = start(Options { enabled: false, ..looped.clone() }, state, errors);
        until("off");
        h.options(looped.clone());
        until("no_mic");
        assert!(failed.try_recv().unwrap().contains("echtes Mikrofon"));
        h.options(Options { source: Some("{0.0.1.00000000}.{gibt-es-nicht}".into()), ..options() });
        std::thread::sleep(Duration::from_millis(100));
        until("no_mic");
        assert!(!h.running());

        LOOP.store(true, SeqCst);
        h.options(looped.clone());
        println!("Läuft nach {:?}", until("running"));
        assert!(h.running());
        let recorder = record(plan.listener.clone(), 3.0);
        std::thread::sleep(Duration::from_millis(1000));
        h.hold(true);
        println!("Aktiv nach {:?}", until("\"active\":true"));
        h.options(Options { pitch: 2000, ..looped.clone() });
        h.hold(false);
        println!("Inaktiv nach {:?}", until("\"active\":false"));
        let (v, _) = recorder.join().unwrap();
        assert!(band(&v, 2000.0).into_iter().fold(0.0, f64::max) > 0.03);

        // Belegt: Zweiter Versuch, während der erste läuft.
        let busy = Output::open(&plan.speaker, RATE).err().map(Fault::cable);
        assert!(matches!(busy, Some(Fault(Status::Busy, _))), "{busy:?}");

        h.options(Options { delay_ms: 100, ..looped });
        std::thread::sleep(Duration::from_millis(1500));
        assert!(h.running());
        // Prozessorzeit im Betrieb
        let cpu = || unsafe {
            use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
            let mut t = [Default::default(); 4];
            let [a, b, c, d] = &mut t;
            GetProcessTimes(GetCurrentProcess(), a, b, c, d).unwrap();
            (t[2].dwLowDateTime as u64 + t[3].dwLowDateTime as u64) as f64 / 1e7
        };
        let before = cpu();
        std::thread::sleep(Duration::from_secs(5));
        println!("CPU: {:.2} % eines Kerns", (cpu() - before) / 5.0 * 100.0);
        h.options(Options { enabled: false, ..options() });
        until("off");
        assert!(!h.running());
        LOOP.store(false, SeqCst);
    }
}
