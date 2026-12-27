//! Mischpult: Lautstärke, Mute und Pegel aller Windows-Apps über WASAPI.
//!
//! Zwei Threads: Der Scanner sucht im Sekundentakt nach Sessions (dauert mehrere
//! Millisekunden), der Mixer-Thread wendet Fader-Befehle sofort an und liest Pegel.
//! So blockiert die Suche nie eine Faderbewegung.

use crate::appinfo::{self, AppInfo, Icon};
use crate::censor;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::core::{HSTRING, Interface, Result};

const TICK: Duration = Duration::from_millis(33);
const RESCAN: Duration = Duration::from_secs(1);

pub enum Cmd {
    Volume(String, f32),
    Mute(String, bool),
    ToggleMute(String),
    /// Mikrofon stumm, solange gehalten; danach wieder wie vorher.
    Censor(bool),
    Rescanned(Scan),
}

#[derive(Serialize, Clone, PartialEq)]
struct Strip {
    id: String,
    name: String,
    v: f32,
    m: bool,
}

enum Control {
    Endpoint(IAudioEndpointVolume),
    Session(ISimpleAudioVolume),
}

impl Control {
    fn set_volume(&self, v: f32) -> Result<()> {
        unsafe {
            match self {
                Control::Endpoint(c) => c.SetMasterVolumeLevelScalar(v, std::ptr::null()),
                Control::Session(c) => c.SetMasterVolume(v, std::ptr::null()),
            }
        }
    }
    fn set_mute(&self, m: bool) -> Result<()> {
        unsafe {
            match self {
                Control::Endpoint(c) => c.SetMute(m, std::ptr::null()),
                Control::Session(c) => c.SetMute(m, std::ptr::null()),
            }
        }
    }
    fn read(&self) -> Result<(f32, bool)> {
        unsafe {
            Ok(match self {
                Control::Endpoint(c) => (c.GetMasterVolumeLevelScalar()?, c.GetMute()?.as_bool()),
                Control::Session(c) => (c.GetMasterVolume()?, c.GetMute()?.as_bool()),
            })
        }
    }
}

struct Channel {
    id: String,
    name: String,
    controls: Vec<Control>,
    meters: Vec<IAudioMeterInformation>,
}

pub struct Scan(Vec<Channel>);
// SAFETY: Beide Threads laufen im selben Multithreaded Apartment (COINIT_MULTITHREADED);
// dort dürfen WASAPI-Zeiger ohne Marshalling zwischen Threads wandern.
unsafe impl Send for Scan {}

type Topic = watch::Sender<Arc<str>>;

/// Ausdrücklich gewählte Geräte (Endpunkt-IDs); None = Standardgerät von Windows.
#[derive(Clone, Default)]
pub struct Selection {
    pub mic: Option<String>,
    pub out: Option<String>,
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

pub fn start(select: Arc<Mutex<Selection>>, mixer: Topic, meters: Topic, icons: Topic, devices: Topic) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let scan_tx = tx.clone();
    std::thread::spawn(move || {
        com_init();
        let mut known = HashMap::new();
        let mut found: BTreeMap<String, Option<Icon>> = BTreeMap::new();
        loop {
            let chosen = select.lock().unwrap().clone();
            match scan(&mut known, &chosen) {
                Ok(s) => {
                    if scan_tx.send(Cmd::Rescanned(s)).is_err() {
                        return;
                    }
                    // Symbole erst nach den Fadern: Sie dürfen den Start nicht bremsen.
                    for app in known.values() {
                        found.entry(app.id.clone()).or_insert_with(|| appinfo::icon(&app.path));
                    }
                    publish(&icons, &found);
                    if let Ok(d) = list_devices() {
                        publish(&devices, &d);
                    }
                }
                Err(e) => eprintln!("Audio-Suche fehlgeschlagen: {e}"),
            }
            std::thread::sleep(RESCAN);
        }
    });
    std::thread::spawn(move || {
        com_init();
        run(rx, mixer, meters)
    });
    tx
}

fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn run(rx: Receiver<Cmd>, mixer: Topic, meters: Topic) {
    let mut channels: Vec<Channel> = Vec::new();
    let mut strips: Vec<Strip> = Vec::new();
    let mut next = Instant::now() + TICK;
    let mut last_meter = Instant::now();
    let mut before_censor: Option<bool> = None;
    loop {
        let first = match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Alles Wartende abholen; pro Kanal zählt nur die letzte Faderposition.
        let mut volumes: HashMap<String, f32> = HashMap::new();
        for cmd in first.into_iter().chain(rx.try_iter()) {
            match cmd {
                Cmd::Volume(id, v) if v.is_finite() => {
                    volumes.insert(id, v.clamp(0.0, 1.0));
                }
                Cmd::Volume(..) => {}
                Cmd::Mute(id, m) => set_mute(&channels, &id, m),
                Cmd::ToggleMute(id) => {
                    if let Some(s) = strips.iter().find(|s| s.id == id) {
                        set_mute(&channels, &id, !s.m);
                    }
                }
                Cmd::Censor(true) => {
                    if before_censor.is_none() {
                        before_censor = Some(strips.iter().any(|s| s.id == "mic" && s.m));
                        set_mute(&channels, "mic", true);
                    }
                }
                Cmd::Censor(false) => {
                    if let Some(muted) = before_censor.take() {
                        set_mute(&channels, "mic", muted);
                    }
                }
                // Beim Auspiepen dasselbe Gerät behalten, sonst bliebe nach einem Wechsel das alte stumm.
                Cmd::Rescanned(_) if before_censor.is_some() => {}
                Cmd::Rescanned(s) => channels = s.0,
            }
        }
        for (id, v) in volumes {
            for c in channels.iter().filter(|c| c.id == id).flat_map(|c| &c.controls) {
                let _ = c.set_volume(v);
            }
        }

        // Auch Änderungen von außen (Windows-Mixer, Tastatur) landen hier.
        strips = channels.iter().filter_map(strip).collect();
        publish(&mixer, &strips);

        let now = Instant::now();
        if now >= next {
            next = now + TICK;
            let peaks: BTreeMap<&str, f32> = channels
                .iter()
                .map(|c| (c.id.as_str(), (peak(c) * 1000.0).round() / 1000.0))
                .collect();
            let heartbeat = now - last_meter > Duration::from_secs(1);
            if publish(&meters, &peaks) {
                last_meter = now;
            } else if heartbeat {
                meters.send_modify(|_| {});
                last_meter = now;
            }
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

fn set_mute(channels: &[Channel], id: &str, m: bool) {
    for c in channels.iter().filter(|c| c.id == id).flat_map(|c| &c.controls) {
        let _ = c.set_mute(m);
    }
}

fn strip(c: &Channel) -> Option<Strip> {
    let (v, m) = c.controls.iter().find_map(|x| x.read().ok())?;
    Some(Strip { id: c.id.clone(), name: c.name.clone(), v: (v * 1000.0).round() / 1000.0, m })
}

fn peak(c: &Channel) -> f32 {
    c.meters
        .iter()
        .filter_map(|m| unsafe { m.GetPeakValue().ok() })
        .fold(0.0, f32::max)
}

fn list_devices() -> Result<Devices> {
    let list = |flow| -> Result<Vec<Device>> {
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let found = all.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            Ok((0..found.GetCount()?).filter_map(|i| describe_device(&found.Item(i).ok()?)).collect())
        }
    };
    let mics = list(eCapture)?;
    let listeners = mics.iter().find(|d| d.name.contains(censor::CABLE)).map(|d| listeners(&d.id));
    Ok(Devices { listeners: listeners.and_then(Result::ok).unwrap_or_default(), mics, outs: list(eRender)? })
}

fn listeners(mic: &str) -> Result<Vec<String>> {
    let mut names = std::collections::BTreeSet::new();
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let manager: IAudioSessionManager2 = all.GetDevice(&HSTRING::from(mic))?.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        for i in 0..sessions.GetCount()? {
            let s: IAudioSessionControl2 = sessions.GetSession(i)?.cast()?;
            let pid = s.GetProcessId().unwrap_or(0);
            // Raku Deck hört selbst mit, um den Füllstand des Treibers zu kennen.
            if s.GetState()? == AudioSessionStateActive && pid != std::process::id() {
                names.extend(appinfo::describe(pid).map(|a| a.name));
            }
        }
    }
    Ok(names.into_iter().collect())
}

fn describe_device(d: &IMMDevice) -> Option<Device> {
    unsafe {
        let raw = d.GetId().ok()?;
        let id = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        let name = d.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_Device_FriendlyName).ok()?.to_string();
        Some(Device { id: id?, name })
    }
}

fn scan(known: &mut HashMap<u32, AppInfo>, chosen: &Selection) -> Result<Scan> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let mut out = Vec::new();
        for (flow, role, pick, id, name) in [
            (eRender, eConsole, &chosen.out, "master", "Master"),
            (eCapture, eCommunications, &chosen.mic, "mic", "Mikrofon"),
        ] {
            // Kein Mikrofon angeschlossen ist kein Fehler.
            // Ein gewähltes Gerät, das fehlt, wird nicht heimlich durch ein anderes ersetzt.
            let dev = match pick {
                Some(id) => devices.GetDevice(&HSTRING::from(id.as_str())).and_then(|d| match d.GetState()? {
                    DEVICE_STATE_ACTIVE => Ok(d),
                    _ => Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL)),
                }),
                None => devices.GetDefaultAudioEndpoint(flow, role),
            };
            let Ok(dev) = dev else { continue };
            out.push(Channel {
                id: id.into(),
                name: name.into(),
                controls: vec![Control::Endpoint(dev.Activate(CLSCTX_ALL, None)?)],
                meters: dev.Activate(CLSCTX_ALL, None).into_iter().collect(),
            });
        }

        // Alle Ausgänge abfragen: Sonar verteilt Apps auf mehrere virtuelle Geräte.
        let mut apps: BTreeMap<String, Channel> = BTreeMap::new();
        let mut seen = HashMap::new();
        let list = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..list.GetCount()? {
            let Ok(manager) = list.Item(i).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
            else {
                continue;
            };
            let sessions = manager.GetSessionEnumerator()?;
            for j in 0..sessions.GetCount()? {
                let Ok(ctl) = sessions.GetSession(j).and_then(|s| s.cast::<IAudioSessionControl2>()) else {
                    continue;
                };
                if ctl.GetState()? == AudioSessionStateExpired {
                    continue;
                }
                let (id, name) = if ctl.IsSystemSoundsSession() == S_OK {
                    ("app:systemklänge".to_string(), "Systemklänge".to_string())
                } else {
                    let pid = ctl.GetProcessId().unwrap_or(0);
                    let Some(app) = known.get(&pid).cloned().or_else(|| appinfo::describe(pid)) else { continue };
                    seen.insert(pid, app.clone());
                    (app.id, app.name)
                };
                let ch = apps.entry(id.clone()).or_insert_with(|| Channel {
                    id,
                    name,
                    controls: vec![],
                    meters: vec![],
                });
                ch.controls.push(Control::Session(ctl.cast()?));
                ch.meters.extend(ctl.cast::<IAudioMeterInformation>());
            }
        }
        // Nur lebende PIDs merken, Windows vergibt sie neu.
        *known = seen;
        out.extend(apps.into_values());
        Ok(Scan(out))
    }
}
