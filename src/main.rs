//! Raku Deck: Mischpult und Streaming-Deck fürs Tablet.

mod actions;
mod appinfo;
mod audio;
mod autostart;
mod censor;
mod clip;
mod clipboard;
mod discovery;
mod images;
mod monitor;
mod nextcloud;
mod obs;
mod pairing;
mod pulse;
mod rakumic;
mod shot;
mod sysmon;
mod tools;
mod video;

use actions::{Action, SoundCmd};
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::serve::ListenerExt;
use base64::prelude::{BASE64_STANDARD, Engine};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::{IpAddr, SocketAddr};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc as tmpsc, watch};

#[derive(Serialize, Deserialize, Clone)]
struct Button {
    id: String,
    label: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    color: String,
    /// Dateiname im Ordner `images`, leer = kein Bild.
    #[serde(default)]
    image: String,
    #[serde(default)]
    page: String,
    /// Ausgeblendet, aber nicht gelöscht
    #[serde(default)]
    hidden: bool,
    /// Id des Ordners, in dem die Taste liegt; leer = direkt auf der Seite
    #[serde(default)]
    folder: String,
    /// Platz im Raster; ohne Angabe rückt die Taste auf den ersten freien
    #[serde(default)]
    slot: Option<u32>,
    action: Action,
}

/// Neuer Ort einer Taste.
#[derive(Deserialize)]
struct Place {
    id: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    page: String,
    #[serde(default)]
    slot: Option<u32>,
}

const MAX_SLOT: u32 = 199;

/// Verschiebt Tasten. Ändert nie, was sie tun, und ist deshalb auch vom Tablet aus erlaubt.
fn arrange(buttons: &mut [Button], places: &[Place]) -> Result<(), String> {
    for p in places {
        if !p.folder.is_empty() && !buttons.iter().any(|b| b.id == p.folder && b.action == Action::Folder) {
            return Err("Diesen Ordner gibt es nicht mehr".into());
        }
        let b = buttons.iter_mut().find(|b| b.id == p.id).ok_or("Diese Taste gibt es nicht mehr")?;
        b.folder = p.folder.clone();
        b.page = p.page.clone();
        b.slot = p.slot.map(|s| s.min(MAX_SLOT));
    }
    // Von jeder Taste aus muss der Weg nach oben enden.
    for start in buttons.iter() {
        let mut at = &start.folder;
        for _ in 0..buttons.len() {
            match buttons.iter().find(|b| &b.id == at) {
                Some(parent) => at = &parent.folder,
                None => break,
            }
        }
        if buttons.iter().any(|b| &b.id == at) {
            return Err("Ein Ordner kann nicht in sich selbst liegen".into());
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Clone)]
struct Config {
    token: String,
    port: u16,
    #[serde(default)]
    sound_device: Option<String>,
    /// Sounds auch ins Raku-Mikrofon spielen
    #[serde(default = "yes")]
    sound_mic: bool,
    /// Dabei selbst mithören
    #[serde(default = "yes")]
    sound_monitor: bool,
    #[serde(default)]
    settings: Settings,
    /// Lädt Aufnahmen und Clips hoch: Programm samt Argumenten, die Datei kommt als letztes Argument.
    /// Nur am PC änderbar, siehe ClientMsg::pc_only.
    #[serde(default)]
    upload_command: String,
    /// Nextcloud-Konto; hat Vorrang vor dem Upload-Befehl. Nur am PC änderbar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nextcloud: Option<nextcloud::Account>,
    /// Welche mitgelieferten Tasten dieses Deck schon bekommen hat, siehe upgrade_deck()
    #[serde(default)]
    revision: u32,
    buttons: Vec<Button>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
struct Settings {
    /// Endpunkt-IDs; None = Standardgerät
    mic: Option<String>,
    out: Option<String>,
    open_browser: bool,
    /// Raku-Mikrofon: verzögerte Stimme mit rückwirkendem Piep
    censor: bool,
    censor_delay: u32,
    censor_tone: censor::Tone,
    censor_pitch: u32,
    censor_level: f32,
    /// Den Piep auch selbst hören
    censor_monitor: bool,
    /// Sich selbst hören: Ausgabegerät und Lautstärke (1 = unverändert)
    monitor_out: Option<String>,
    monitor_level: f32,
    /// Hintergrundbild im Ordner `images`, leer = keins
    background: String,
    /// Prozent
    background_dim: u32,
    /// Pixel
    background_blur: u32,
    /// Spalten im Deck, 0 = so viele wie passen
    columns: u32,
    /// Clips danach mit dem Upload-Befehl hochladen
    clip_upload: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mic: None,
            out: None,
            open_browser: true,
            censor: false,
            censor_delay: 800,
            censor_tone: censor::Tone::Beep,
            censor_pitch: 1000,
            censor_level: 0.25,
            censor_monitor: true,
            monitor_out: None,
            monitor_level: 1.0,
            background: String::new(),
            background_dim: 50,
            background_blur: 0,
            columns: 5,
            clip_upload: true,
        }
    }
}

impl Settings {
    fn tidy(mut self) -> Self {
        self.censor_delay = self.censor_delay.min(3000);
        self.censor_pitch = self.censor_pitch.clamp(200, 4000);
        self.censor_level = if self.censor_level.is_finite() { self.censor_level.clamp(0.0, 1.0) } else { 0.25 };
        self.monitor_level = if self.monitor_level.is_finite() { self.monitor_level.clamp(0.0, 3.0) } else { 1.0 };
        self.background_dim = self.background_dim.min(95);
        self.background_blur = self.background_blur.min(40);
        self.columns = self.columns.min(8);
        // Kennungen aus der Windows-Fassung ({0.0.1.00000000}.{…}) gibt es hier nicht.
        for id in [&mut self.mic, &mut self.out, &mut self.monitor_out] {
            if id.as_deref().is_some_and(|i| i.starts_with('{')) {
                *id = None;
            }
        }
        if !images::valid_name(&self.background) {
            self.background.clear();
        }
        self
    }
    fn selection(&self) -> audio::Selection {
        audio::Selection { mic: self.mic.clone(), out: self.out.clone() }
    }
    fn monitor(&self) -> monitor::Options {
        monitor::Options {
            mic: self.mic.clone(),
            out: self.monitor_out.clone(),
            gain: self.monitor_level,
            censored: self.censor,
        }
    }
    fn censor(&self) -> censor::Options {
        censor::Options {
            enabled: self.censor,
            source: self.mic.clone(),
            delay_ms: self.censor_delay,
            tone: self.censor_tone,
            pitch: self.censor_pitch,
            level: self.censor_level,
        }
    }
}

fn publish_settings(topic: &Topic, s: &Settings) {
    let mut v = json!(s);
    // Fragt systemctl: nicht den Async-Worker blockieren. Außerhalb von tokio (eigener Thread) direkt.
    let on = match tokio::runtime::Handle::try_current() {
        Ok(_) => tokio::task::block_in_place(autostart::enabled),
        Err(_) => autostart::enabled(),
    };
    v["autostart"] = on.into();
    audio::publish(topic, &v);
}

fn yes() -> bool {
    true
}

const APK: &str = "/raku-deck.apk";
/// Schreibt android/build.mjs zusammen mit dem APK.
const APK_VERSION: &str = include_str!("../android/version.json");

type Topic = watch::Sender<Arc<str>>;

struct App {
    dir: PathBuf,
    config: Mutex<Config>,
    mixer: Topic,
    meters: Topic,
    icons: Topic,
    obs: Topic,
    deck: Topic,
    sounds: Topic,
    devices: Topic,
    settings: Topic,
    censor: Topic,
    monitor: Topic,
    system: Topic,
    /// Kennungen der belegten Merkplätze, nie deren Inhalt
    clips: Topic,
    kept: Mutex<HashMap<String, String>>,
    system_tx: sysmon::Handle,
    errors: broadcast::Sender<String>,
    audio_tx: mpsc::Sender<audio::Cmd>,
    /// Ein Clip wird gerade gespeichert
    clipping: AtomicBool,
    pairing: pairing::Pairing,
    /// Offene PC-Seiten; ohne sie öffnet eine Anfrage aus dem WLAN den Browser
    local_clients: AtomicUsize,
    /// Adresse der PC-Seite samt Schlüssel
    local_url: String,
    obs_tx: tmpsc::UnboundedSender<obs::Cmd>,
    sound_tx: mpsc::Sender<SoundCmd>,
    selection: Arc<Mutex<audio::Selection>>,
    censor_tx: censor::Handle,
    monitor_tx: monitor::Handle,
    raku_mic: rakumic::RakuMic,
    /// Nextcloud-Konto für die PC-Seite, ohne Passwort
    nextcloud: Topic,
    /// Eine Anmeldung bei Nextcloud läuft gerade
    nextcloud_login: AtomicBool,
    pulse: Option<pulse::Pulse>,
    holds: Mutex<Holds>,
}

/// Wer gerade auspiept. Jeder Eintrag läuft ab, damit nach einem
/// Verbindungsabbruch nichts hängen bleibt.
#[derive(Default)]
struct Holds {
    by_client: HashMap<u64, Hold>,
    on: bool,
}

struct Hold {
    since: Instant,
    until: Instant,
}

impl Holds {
    fn press(&mut self, client: u64, now: Instant, keep: Duration) {
        let since = self.by_client.get(&client).map_or(now, |h| h.since);
        self.by_client.insert(client, Hold { since, until: now + keep });
    }
    /// Auch ein kurzer Tipp piept mindestens TAP lang.
    fn release(&mut self, client: u64) {
        if let Some(h) = self.by_client.get_mut(&client) {
            h.until = h.since + TAP;
        }
    }
    /// Some(an/aus), wenn sich etwas ändert.
    fn change(&mut self, now: Instant) -> Option<bool> {
        self.by_client.retain(|_, h| h.until > now);
        let on = !self.by_client.is_empty();
        (on != self.on).then(|| {
            self.on = on;
            on
        })
    }
}

const TAP: Duration = Duration::from_millis(400);
/// Das Gerät meldet sich beim Halten alle 400 ms.
const HOLD_KEEP: Duration = Duration::from_millis(1500);

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum ClientMsg {
    Vol { id: String, v: f32 },
    Mute { id: String, m: bool },
    Press { id: String },
    /// Merkplatz belegen: das gerade am PC Kopierte
    Keep { id: String },
    Do { action: Action },
    EqPreamp {},
    /// Auspiepen: beim Halten wiederholt mit true, beim Loslassen false
    Censor { down: bool },
    Hide { id: String, hidden: bool },
    Settings { d: Settings },
    Autostart { on: bool },
    /// Sich selbst hören
    Monitor { on: bool },
    /// Der System-Monitor ist gerade zu sehen
    WatchSystem,
    Quit,
    DeckSave { buttons: Vec<Button> },
    Arrange { places: Vec<Place> },
    /// Bild als Base64; `id` vergibt der Absender und bekommt sie in der Antwort zurück.
    ImageUpload {
        id: String,
        data: String,
        #[serde(default)]
        background: bool,
    },
    SoundDevice { name: Option<String> },
    SoundMic { mic: bool, monitor: bool },
    /// Programm zum Hochladen von Aufnahmen und Clips
    UploadCommand { cmd: String },
    /// Anmelden bei Nextcloud im Browser
    NextcloudConnect { server: String },
    NextcloudFolder { folder: String },
    NextcloudDisconnect,
    /// WebSocket-Server in den OBS-Einstellungen einschalten
    ObsEnable,
    OpenSounds,
    /// Antwort auf eine Anfrage aus dem WLAN, siehe `pairing`
    PairAnswer { id: u64, allow: bool },
}

impl ClientMsg {
    /// Vom Tablet aus gesperrt: alles, womit man beliebige Programme starten könnte.
    fn pc_only(&self) -> bool {
        match self {
            ClientMsg::DeckSave { .. } | ClientMsg::SoundDevice { .. } | ClientMsg::OpenSounds => true,
            ClientMsg::SoundMic { .. } | ClientMsg::UploadCommand { .. } => true,
            ClientMsg::NextcloudConnect { .. } | ClientMsg::NextcloudFolder { .. } | ClientMsg::NextcloudDisconnect => true,
            ClientMsg::ObsEnable => true,
            ClientMsg::ImageUpload { .. } | ClientMsg::Autostart { .. } | ClientMsg::Quit => true,
            ClientMsg::PairAnswer { .. } => true,
            ClientMsg::Do { action } => action.needs_saved_button(),
            _ => false,
        }
    }
}

fn default_buttons() -> Vec<Button> {
    let b = |id: &str, label: &str, icon: &str, color: &str, action| Button {
        id: id.into(),
        label: label.into(),
        icon: icon.into(),
        color: color.into(),
        image: String::new(),
        page: String::new(),
        hidden: false,
        folder: String::new(),
        slot: None,
        action,
    };
    let media = |k: &str| Action::Media { key: k.into() };
    vec![
        b("prev", "Zurück", "prev", "ash", media("prev")),
        b("play", "Play / Pause", "playpause", "teal", media("play")),
        b("next", "Weiter", "next", "ash", media("next")),
        b("mic", "Mikrofon", "mic", "copper", Action::AppMute { id: "mic".into() }),
        b("rec", "Aufnahme", "record", "red", Action::ObsRecord),
        b("live", "Stream", "stream", "cobalt", Action::ObsStream),
        censor_button(),
        b("hush", "Sounds stoppen", "mute", "ash", Action::SoundStop),
    ]
}

fn censor_button() -> Button {
    Button {
        id: "bleep".into(),
        label: "Auspiepen".into(),
        icon: "bleep".into(),
        color: "soot".into(),
        image: String::new(),
        page: String::new(),
        hidden: false,
        folder: String::new(),
        slot: None,
        action: Action::Censor,
    }
}

const REVISION: u32 = 1;

/// Gibt älteren Decks einmalig die neuen Tasten; wer sie löscht, bekommt sie nicht wieder.
fn upgrade_deck(c: &mut Config) -> bool {
    if c.revision >= REVISION {
        return false;
    }
    if !c.buttons.iter().any(|b| b.action == Action::Censor) {
        c.buttons.push(censor_button());
    }
    c.revision = REVISION;
    true
}

fn data_dir() -> PathBuf {
    let var = |k| std::env::var_os(k).map(PathBuf::from);
    data_dir_from(var("RAKU_DATA"), var("XDG_DATA_HOME"), &home())
}

/// RAKU_DATA gilt wie angegeben; XDG_DATA_HOME nur als absoluter Pfad, so will es die Spezifikation.
fn data_dir_from(raku: Option<PathBuf>, xdg: Option<PathBuf>, home: &Path) -> PathBuf {
    if let Some(d) = raku {
        return d;
    }
    xdg.filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".local/share")).join("raku-deck")
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).expect("HOME fehlt")
}

fn load_config(dir: &Path) -> Result<Config, String> {
    let file = dir.join("deck.json");
    match std::fs::read(&file) {
        Ok(b) => {
            let mut c: Config =
                serde_json::from_slice(&b).map_err(|e| format!("{} ist beschädigt: {e}", file.display()))?;
            if upgrade_deck(&mut c) {
                save_config(dir, &c)?;
            }
            Ok(c)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut raw = [0u8; 16];
            getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
            let token = raw.iter().map(|b| format!("{b:02x}")).collect();
            let c = Config { token, port: 7270, sound_device: None, sound_mic: true, sound_monitor: true, settings: Settings::default(), upload_command: String::new(), nextcloud: None, revision: REVISION, buttons: default_buttons() };
            save_config(dir, &c)?;
            Ok(c)
        }
        Err(e) => Err(e.to_string()),
    }
}

fn save_config(dir: &Path, c: &Config) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = dir.join("deck.json.tmp");
    let json = serde_json::to_vec_pretty(c).map_err(|e| e.to_string())?;
    // Schlüssel und Zugangsdaten: nur für dich lesbar.
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
    f.write_all(&json).and_then(|_| f.sync_all()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("deck.json")).map_err(|e| e.to_string())
}

/// Wohin Aufnahmen und Clips hochgeladen werden.
fn upload_target(c: &Config) -> shot::Upload {
    match (&c.nextcloud, c.upload_command.trim()) {
        (Some(a), _) => shot::Upload::Nextcloud(a.clone()),
        (None, "") => shot::Upload::None,
        (None, cmd) => shot::Upload::Command(cmd.to_string()),
    }
}

/// Zielordner in der Nextcloud; nie nach oben heraus.
fn clean_folder(raw: &str) -> Result<String, String> {
    let parts: Vec<&str> = raw.split('/').map(str::trim).filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| *p == "." || *p == "..") {
        return Err("Ungültiger Ordner".into());
    }
    Ok(parts.join("/"))
}

/// Adressen, unter denen das Tablet den PC erreicht; die Hauptverbindung zuerst.
fn lan_ips() -> Vec<IpAddr> {
    // connect() auf UDP schickt nichts, es fragt nur die Routingtabelle ab.
    let primary = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .map(|a| a.ip())
        .ok();
    let mut ips: Vec<IpAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback() && !i.is_link_local())
        .map(|i| i.ip())
        .filter(IpAddr::is_ipv4)
        .collect();
    ips.sort_by_key(|ip| Some(*ip) != primary);
    ips
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("Fehler: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let dir = data_dir();
    let sounds_dir = dir.join("sounds");
    std::fs::create_dir_all(&sounds_dir).map_err(|e| e.to_string())?;
    let config = load_config(&dir)?;
    let (port, token) = (config.port, config.token.clone());
    let used = config.buttons.iter().map(|b| b.image.clone()).chain([config.settings.background.clone()]).collect();
    let images_dir = dir.join("images");

    // Zuerst den Port: Läuft Raku Deck schon, darf dieser Start nichts anfassen,
    // auch nicht das Raku-Mikrofon der laufenden Instanz.
    let host = std::env::var("RAKU_BIND").unwrap_or_else(|_| "0.0.0.0".into());
    let listener = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .map_err(|e| format!("Port {port} nicht verfügbar ({e}). Läuft Raku Deck schon?"))?
        // Ohne das bündelt TCP kleine Pakete und Fader ruckeln.
        .tap_io(|s| {
            let _ = s.set_nodelay(true);
        });

    let topic = || watch::channel::<Arc<str>>("null".into()).0;
    let (mixer, meters, icons, obs_state, deck, sounds) = (topic(), topic(), topic(), topic(), topic(), topic());
    let errors = broadcast::channel(16).0;
    audio::publish(&deck, &config.buttons);
    let pulse = match pulse::connect() {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("Audio: {e}");
            None
        }
    };
    let routes = (config.sound_mic, config.sound_monitor);
    let sound_tx = actions::start_sounds(sounds_dir.clone(), config.sound_device.clone(), pulse.clone(), routes, errors.clone());
    let (devices, settings, censor) = (topic(), topic(), topic());
    publish_settings(&settings, &config.settings);
    let selection = Arc::new(Mutex::new(config.settings.selection()));
    let open_browser = config.settings.open_browser;

    let (monitor, system) = (topic(), topic());
    let kept: HashMap<String, String> = std::fs::read(dir.join("clips.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let clips = topic();
    audio::publish(&clips, &kept.keys().collect::<Vec<_>>());
    let censor_tx = censor::start(config.settings.censor(), pulse.clone(), censor.clone(), errors.clone());
    let raku_mic = rakumic::RakuMic::new(pulse.clone());
    let app = Arc::new(App {
        monitor_tx: monitor::start(config.settings.monitor(), censor_tx.clone(), pulse.clone(), monitor.clone()),
        monitor,
        system_tx: sysmon::start(system.clone()),
        system,
        clips,
        kept: Mutex::new(kept),
        audio_tx: audio::start(pulse.clone(), selection.clone(), mixer.clone(), meters.clone(), icons.clone(), devices.clone()),
        clipping: AtomicBool::new(false),
        pairing: pairing::Pairing::new(topic()),
        local_clients: AtomicUsize::new(0),
        local_url: format!("http://127.0.0.1:{port}/#{token}"),
        obs_tx: {
            let tx = obs::start(obs_state.clone(), errors.clone());
            let _ = tx.send(obs::Cmd::WantReplay(wants_replay(&config.buttons)));
            tx
        },
        sound_tx,
        censor_tx,
        raku_mic,
        nextcloud: {
            let t = topic();
            audio::publish(&t, &config.nextcloud.as_ref().map(nextcloud::Account::public));
            t
        },
        nextcloud_login: AtomicBool::new(false),
        pulse,
        holds: Mutex::default(),
        selection,
        devices,
        settings,
        censor,
        config: Mutex::new(config),
        obs: obs_state,
        sounds: sounds.clone(),
        dir,
        mixer,
        meters,
        icons,
        deck,
        errors,
    });
    // Reste eines Absturzes weg, auch wenn das Raku-Mikrofon gerade nicht gewünscht ist.
    if let Some(p) = &app.pulse {
        tokio::task::block_in_place(|| rakumic::remove_all(p));
    }
    apply_mic_route(&app);
    let checking = app.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            check_mic_route(&checking);
        }
    });
    let quitting = app.clone();
    tokio::spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
        quit(&quitting);
    });
    let converting = app.clone();
    let ticking = app.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            apply_holds(&ticking);
        }
    });
    std::thread::spawn(move || {
        loop {
            audio::publish(&sounds, &actions::list_sounds(&sounds_dir));
            std::thread::sleep(Duration::from_secs(2));
        }
    });

    let router = Router::new()
        .route("/", get(|| asset("text/html; charset=utf-8", include_bytes!("../web/index.html"))))
        .route("/app.js", get(|| asset("text/javascript; charset=utf-8", include_bytes!("../web/app.js"))))
        .route("/i18n.js", get(|| asset("text/javascript; charset=utf-8", include_bytes!("../web/i18n.js"))))
        .route("/font-ext.woff2", get(|| asset("font/woff2", include_bytes!("../web/font-ext.woff2"))))
        .route("/style.css", get(|| asset("text/css; charset=utf-8", include_bytes!("../web/style.css"))))
        .route("/font.woff2", get(|| asset("font/woff2", include_bytes!("../web/font.woff2"))))
        // Offen abrufbar, enthält keine Geheimnisse.
        .route(APK, get(|| asset("application/vnd.android.package-archive", include_bytes!("../android/raku-deck.apk"))))
        .route("/images/{name}", get(image))
        .route("/ws", get(upgrade))
        .with_state(app);

    discovery::start(&host, port);
    // Der Port gehört uns (siehe oben): Ein zweiter Start darf der laufenden Instanz nichts löschen.
    images::clean(&images_dir, &used);
    std::thread::spawn(move || convert_old_background(&converting));

    let local = format!("http://127.0.0.1:{port}/#{token}");
    println!("Raku Deck läuft.\n\n  Am PC:  {local}\n  Tablet: auf der PC-Seite \"Verbinden\" antippen und den QR-Code scannen.\n");
    if !std::env::args().any(|a| a == autostart::FLAG) && open_browser && std::env::var_os("RAKU_NO_BROWSER").is_none() {
        let _ = actions::open(&local, "");
    }
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .map_err(|e| e.to_string())
}

async fn asset(kind: &'static str, body: &'static [u8]) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")], body)
}

/// Ohne Schlüssel abrufbar: Die Namen sind Hashes und damit nicht zu erraten.
async fn image(State(app): State<Arc<App>>, axum::extract::Path(name): axum::extract::Path<String>) -> Response {
    images::serve(app.dir.join("images"), name).await
}

async fn upgrade(ws: WebSocketUpgrade, ConnectInfo(peer): ConnectInfo<SocketAddr>, State(app): State<Arc<App>>) -> Response {
    let local = peer.ip().is_loopback();
    // Nur vom PC kommen Bilder: bis 20 MB, als Base64 ein Drittel mehr.
    let limit = if local { 28 << 20 } else { 1 << 20 };
    ws.max_message_size(limit).on_upgrade(move |s| client(s, app, local, peer.ip()))
}

type Out = SplitSink<WebSocket, Message>;

async fn send(tx: &mut Out, topic: &str, json: &str) -> Result<(), axum::Error> {
    tx.send(Message::text(format!("{{\"t\":\"{topic}\",\"d\":{json}}}"))).await
}

async fn client(ws: WebSocket, app: Arc<App>, local: bool, ip: IpAddr) {
    let (mut tx, mut rx) = ws.split();
    // Die erste Nachricht muss der Schlüssel aus dem QR-Code sein, oder eine Anfrage zum Verbinden.
    let first = tokio::time::timeout(Duration::from_secs(5), rx.next()).await;
    let token = app.config.lock().unwrap().token.clone();
    if let Ok(Some(Ok(Message::Text(t)))) = &first
        && let Some(name) = t.as_str().strip_prefix("pair:")
        && !local
    {
        return pair(&app, &mut tx, &mut rx, name, ip).await;
    }
    if !matches!(&first, Ok(Some(Ok(Message::Text(t)))) if t.as_str() == token) {
        let _ = send(&mut tx, "denied", "null").await;
        return;
    }
    if send(&mut tx, "hello", &hello(&app, local).to_string()).await.is_err() {
        return;
    }
    // Zählt offene PC-Seiten, solange diese Verbindung steht.
    struct Seen<'a>(Option<&'a AtomicUsize>);
    impl Drop for Seen<'_> {
        fn drop(&mut self) {
            if let Some(n) = self.0 {
                n.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
    let _seen = Seen(local.then(|| {
        app.local_clients.fetch_add(1, Ordering::Relaxed);
        &app.local_clients
    }));

    static CLIENTS: AtomicU64 = AtomicU64::new(1);
    let me = CLIENTS.fetch_add(1, Ordering::Relaxed);
    let (reply, replies) = tmpsc::unbounded_channel();
    let writer = tokio::spawn(writer(tx, app.clone(), replies, local));
    while let Some(Ok(msg)) = rx.next().await {
        let Message::Text(text) = msg else { continue };
        let res = match serde_json::from_str(&text) {
            Ok(m) => handle(&app, m, local, me, &reply),
            Err(e) => Err(format!("Ungültige Nachricht: {e}")),
        };
        if let Err(e) = res {
            let _ = app.errors.send(e);
        }
    }
    app.holds.lock().unwrap().release(me);
    writer.abort();
}

/// Anfrage aus dem WLAN: Am PC wird erlaubt oder abgelehnt, erst dann bekommt das Gerät den Schlüssel.
async fn pair(app: &Arc<App>, tx: &mut Out, rx: &mut futures_util::stream::SplitStream<WebSocket>, name: &str, ip: IpAddr) {
    let say = |v: Value| v.to_string();
    let (id, answer) = match app.pairing.request(name, ip, Instant::now()) {
        Ok(r) => r,
        Err(why) => return drop(send(tx, "pair", &say(json!({ "result": why.code() }))).await),
    };
    if app.local_clients.load(Ordering::Relaxed) == 0 {
        let _ = actions::open(&app.local_url, "");
    }
    let _ = send(tx, "pair", &say(json!({ "result": "waiting" }))).await;
    // Endet mit der Antwort, nach einer Minute oder wenn das Gerät auflegt.
    let gone = async { while let Some(Ok(_)) = rx.next().await {} };
    let allowed = tokio::select! {
        a = tokio::time::timeout(pairing::TIMEOUT, answer) => matches!(a, Ok(Ok(true))),
        _ = gone => false,
    };
    app.pairing.expire(id, Instant::now());
    let reply = if allowed {
        json!({ "result": "ok", "token": app.config.lock().unwrap().token })
    } else {
        json!({ "result": "denied" })
    };
    let _ = send(tx, "pair", &say(reply)).await;
}

/// Das Raku-Mikrofon gibt es, solange Auspiepen oder Sounds ins Mikrofon an sind.
/// Ohne Auspiepen kommt die Stimme direkt hinein, damit Discord nicht verstummt.
fn apply_mic_route(app: &App) {
    check_mic_route(app);
    app.censor_tx.options(app.config.lock().unwrap().settings.censor());
}

/// Stellt den Soll-Zustand her; läuft auch im Takt, damit ein Neustart von PipeWire das
/// Raku-Mikrofon nicht dauerhaft verschwinden lässt. Dieselbe Meldung kommt nur einmal.
fn check_mic_route(app: &App) {
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    let (censor, sound_mic, mic) = {
        let c = app.config.lock().unwrap();
        (c.settings.censor, c.sound_mic, c.settings.mic.clone())
    };
    let passthrough = (!censor).then_some(mic);
    let res = tokio::task::block_in_place(|| app.raku_mic.apply(censor || sound_mic, passthrough));
    let mut last = LAST.lock().unwrap();
    match res {
        Err(e) if last.as_ref() != Some(&e) => {
            let _ = app.errors.send(format!("Raku-Mikrofon: {e}"));
            *last = Some(e);
        }
        Err(_) => {}
        Ok(()) => *last = None,
    }
}

/// Nie mit stummem Mikrofon oder liegengebliebenem Raku-Mikrofon verschwinden.
fn quit(app: &App) -> ! {
    let _ = app.audio_tx.send(audio::Cmd::Censor(false));
    app.raku_mic.shutdown();
    shot::stop_all();
    std::thread::sleep(Duration::from_millis(100));
    std::process::exit(0)
}

/// Mit Raku-Mikrofon piept es rückwirkend, ohne wird das Mikrofon so lange stumm.
fn apply_holds(app: &App) {
    let mut holds = app.holds.lock().unwrap();
    let Some(on) = holds.change(Instant::now()) else { return };
    if !on || app.censor_tx.running() {
        app.censor_tx.hold(on);
        let s = app.config.lock().unwrap().settings.clone();
        // Wer sich selbst hört, bekommt den Piep schon darüber.
        let tone = (on && s.censor_monitor && !app.monitor_tx.on()).then_some((s.censor_tone, s.censor_pitch, s.censor_level));
        let _ = app.sound_tx.send(SoundCmd::Tone(tone));
    }
    if !on || !app.censor_tx.running() {
        let _ = app.audio_tx.send(audio::Cmd::Censor(on));
    }
}

/// Jedes Thema ist ein `watch`-Kanal: Bei langsamem WLAN wird Veraltetes
/// übersprungen statt aufgestaut, das Tablet hinkt also nie hinterher.
async fn writer(mut tx: Out, app: Arc<App>, mut replies: tmpsc::UnboundedReceiver<Value>, local: bool) {
    let mut errors = app.errors.subscribe();
    let mut pair = app.pairing.subscribe();
    pair.mark_changed();
    let mut cloud = app.nextcloud.subscribe();
    cloud.mark_changed();
    let topics = [&app.devices, &app.settings, &app.censor, &app.monitor, &app.system, &app.clips];
    let [mut devices, mut settings, mut censor, mut monitor, mut system, mut clips] = topics.map(|t| {
        let mut r = t.subscribe();
        r.mark_changed();
        r
    });
    let [mut deck, mut mixer, mut icons, mut obs, mut sounds, mut meters] =
        [&app.deck, &app.mixer, &app.icons, &app.obs, &app.sounds, &app.meters].map(|t| {
            let mut r = t.subscribe();
            r.mark_changed();
            r
        });
    loop {
        let (topic, json): (&str, Arc<str>) = tokio::select! {
            biased;
            Ok(_) = mixer.changed() => ("mixer", mixer.borrow_and_update().clone()),
            Ok(_) = deck.changed() => {
                let full = deck.borrow_and_update().clone();
                ("deck", if local { full } else { without_texts(&full) })
            }
            Ok(_) = clips.changed() => ("clips", clips.borrow_and_update().clone()),
            Ok(_) = icons.changed() => ("icons", icons.borrow_and_update().clone()),
            Ok(_) = obs.changed() => ("obs", obs.borrow_and_update().clone()),
            Ok(_) = sounds.changed() => ("sounds", sounds.borrow_and_update().clone()),
            Ok(_) = censor.changed() => ("censor", censor.borrow_and_update().clone()),
            Ok(_) = system.changed() => ("system", system.borrow_and_update().clone()),
            Ok(_) = monitor.changed() => ("monitor", monitor.borrow_and_update().clone()),
            Ok(_) = settings.changed() => ("settings", settings.borrow_and_update().clone()),
            Ok(_) = devices.changed() => ("devices", devices.borrow_and_update().clone()),
            // Anfragen zum Verbinden sieht nur der PC.
            Ok(_) = pair.changed(), if local => ("pair_request", pair.borrow_and_update().clone()),
            // Konto und Ordner sieht nur der PC.
            Ok(_) = cloud.changed(), if local => ("nextcloud", cloud.borrow_and_update().clone()),
            Some(r) = replies.recv() => ("image", r.to_string().into()),
            Ok(e) = errors.recv() => ("error", Value::from(e).to_string().into()),
            Ok(_) = meters.changed() => ("meters", meters.borrow_and_update().clone()),
            else => return,
        };
        if send(&mut tx, topic, &json).await.is_err() {
            return;
        }
    }
}

/// Gespeicherte Texte bleiben am PC: Die Verbindung zum Tablet ist unverschlüsselt.
fn without_texts(deck: &str) -> Arc<str> {
    let mut v: Value = serde_json::from_str(deck).unwrap_or_default();
    for b in v.as_array_mut().into_iter().flatten() {
        if b["action"]["type"] == "paste" {
            b["action"]["text"] = "".into();
        }
    }
    v.to_string().into()
}

fn qr(text: &str) -> Option<String> {
    Some(qrcode::QrCode::new(text).ok()?.render::<qrcode::render::svg::Color>().build())
}

fn hello(app: &App, local: bool) -> Value {
    let version: Value = serde_json::from_str(APK_VERSION).unwrap_or_default();
    if !local {
        return json!({ "local": false, "app": version, "platform": "linux", "eq": false });
    }
    let c = app.config.lock().unwrap().clone();
    let links: Vec<Value> = lan_ips()
        .iter()
        .filter_map(|ip| {
            let base = format!("http://{ip}:{}", c.port);
            let (url, apk) = (format!("{base}/#{}", c.token), format!("{base}{APK}"));
            Some(json!({ "ip": ip, "url": url, "svg": qr(&url)?, "apk": apk, "apkSvg": qr(&apk)? }))
        })
        .collect();
    json!({
        "local": true,
        "app": version,
        "platform": "linux",
        "eq": false,
        "uploadCommand": c.upload_command,
        "links": links,
        "soundDevice": c.sound_device,
        "soundMic": c.sound_mic,
        "soundMonitor": c.sound_monitor,
        "soundDevices": actions::sound_devices(app.pulse.as_ref()),
    })
}

fn handle(app: &Arc<App>, msg: ClientMsg, local: bool, me: u64, reply: &tmpsc::UnboundedSender<Value>) -> Result<(), String> {
    if !local && msg.pc_only() {
        return Err("Das geht nur direkt am PC".into());
    }
    match msg {
        ClientMsg::Vol { id, v } => drop(app.audio_tx.send(audio::Cmd::Volume(id, v))),
        ClientMsg::Mute { id, m } => drop(app.audio_tx.send(audio::Cmd::Mute(id, m))),
        // Den Equalizer gibt es unter Linux noch nicht.
        ClientMsg::EqPreamp {} => {}
        ClientMsg::Press { id } => {
            let action = app.config.lock().unwrap().buttons.iter().find(|b| b.id == id).map(|b| b.action.clone());
            match action.ok_or("Diese Taste gibt es nicht mehr")? {
                Action::Clip => {
                    let text = app.kept.lock().unwrap().get(&id).cloned();
                    let text = text.ok_or("Dieser Merkplatz ist leer. Halte die Taste, um das Kopierte zu merken.")?;
                    blocking(app, move || clipboard::paste(&text));
                }
                action => perform(app, action),
            }
        }
        ClientMsg::Keep { id } => {
            if !app.config.lock().unwrap().buttons.iter().any(|b| b.id == id && b.action == Action::Clip) {
                return Err("Diese Taste gibt es nicht mehr".into());
            }
            let app_ = app.clone();
            blocking(app, move || {
                let text = clipboard::read()?.filter(|t| !t.is_empty()).ok_or("In der Zwischenablage liegt kein Text")?;
                if text.chars().count() > clipboard::MAX_CHARS {
                    return Err("Der kopierte Text ist zu lang".into());
                }
                let mut kept = app_.kept.lock().unwrap();
                kept.insert(id, text);
                save_clips(&app_, &kept)
            });
        }
        ClientMsg::Do { action } => perform(app, action),
        ClientMsg::Censor { down } => {
            let mut holds = app.holds.lock().unwrap();
            if down { holds.press(me, Instant::now(), HOLD_KEEP) } else { holds.release(me) }
            drop(holds);
            apply_holds(app);
        }
        ClientMsg::Hide { id, hidden } => change_config(app, |c| {
            c.buttons.iter_mut().filter(|b| b.id == id).for_each(|b| b.hidden = hidden);
        })?,
        ClientMsg::Arrange { places } => {
            let mut c = app.config.lock().unwrap();
            let mut new = c.clone();
            arrange(&mut new.buttons, &places)?;
            save_config(&app.dir, &new)?;
            *c = new;
            audio::publish(&app.deck, &c.buttons);
        }
        ClientMsg::Settings { d } => {
            let d = d.tidy();
            change_config(app, |c| c.settings = d.clone())?;
            *app.selection.lock().unwrap() = d.selection();
            app.censor_tx.options(d.censor());
            app.monitor_tx.options(d.monitor());
            publish_settings(&app.settings, &d);
            apply_mic_route(app);
        }
        ClientMsg::WatchSystem => app.system_tx.watch(),
        ClientMsg::Monitor { on } => app.monitor_tx.set(Some(on)),
        ClientMsg::Autostart { on } => {
            autostart::set(on)?;
            publish_settings(&app.settings, &app.config.lock().unwrap().settings);
        }
        ClientMsg::Quit => {
            let app = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                quit(&app)
            });
        }
        ClientMsg::DeckSave { buttons } => {
            for b in &buttons {
                if let Action::Hotkey { keys } = &b.action {
                    actions::parse_hotkey(keys)?;
                }
                if !b.image.is_empty() && !images::valid_name(&b.image) {
                    return Err(format!("Ungültiges Bild bei „{}“", b.label));
                }
            }
            let mut c = app.config.lock().unwrap();
            let new = Config { buttons, ..c.clone() };
            save_config(&app.dir, &new)?;
            *c = new;
            audio::publish(&app.deck, &c.buttons);
            let _ = app.obs_tx.send(obs::Cmd::WantReplay(wants_replay(&c.buttons)));
            // Mit der Taste verschwindet auch, was sie sich gemerkt hat.
            let mut kept = app.kept.lock().unwrap();
            let had = kept.len();
            kept.retain(|id, _| c.buttons.iter().any(|b| &b.id == id && b.action == Action::Clip));
            if kept.len() != had {
                save_clips(app, &kept)?;
            }
        }
        ClientMsg::ImageUpload { id, data, background } => {
            let (dir, reply) = (app.dir.join("images"), reply.clone());
            tokio::task::spawn_blocking(move || {
                let raw = BASE64_STANDARD.decode(data).map_err(|_| "Das Bild kam beschädigt an".to_string());
                let _ = reply.send(match raw.and_then(|raw| if background { images::store_background(&dir, &raw) } else { images::store(&dir, &raw) }) {
                    Ok(name) => json!({ "id": id, "name": name }),
                    Err(e) => json!({ "id": id, "error": e }),
                });
            });
        }
        ClientMsg::SoundDevice { name } => {
            let mut c = app.config.lock().unwrap();
            let new = Config { sound_device: name.clone(), ..c.clone() };
            save_config(&app.dir, &new)?;
            *c = new;
            let _ = app.sound_tx.send(SoundCmd::Device(name));
        }
        ClientMsg::SoundMic { mic, monitor } => {
            let mut c = app.config.lock().unwrap();
            let new = Config { sound_mic: mic, sound_monitor: monitor, ..c.clone() };
            save_config(&app.dir, &new)?;
            *c = new;
            drop(c);
            let _ = app.sound_tx.send(SoundCmd::Routes { mic, monitor });
            apply_mic_route(app);
        }
        ClientMsg::NextcloudConnect { server } => {
            let server = nextcloud::normalize_server(&server)?;
            if app.nextcloud_login.swap(true, Ordering::SeqCst) {
                return Err("Die Anmeldung bei Nextcloud läuft schon".into());
            }
            let app = app.clone();
            tokio::task::spawn_blocking(move || {
                let say = |m: String| drop(app.errors.send(m));
                let res = (|| -> Result<nextcloud::Account, String> {
                    let start = nextcloud::start_login(&server)?;
                    tools::spawn_detached("xdg-open", &[&start.login])?;
                    say("Im Browser bei Nextcloud anmelden und Zugriff gewähren …".into());
                    let mut a = nextcloud::finish_login(&server, &start, Duration::from_secs(2), Duration::from_secs(20 * 60))?;
                    // Im Schlüsselbund, wenn einer läuft; sonst in deck.json, nur für dich lesbar.
                    if let Some(p) = a.password.clone()
                        && nextcloud::store_secret(&a, &p)? {
                            a.password = None;
                        }
                    Ok(a)
                })();
                app.nextcloud_login.store(false, Ordering::SeqCst);
                match res {
                    Ok(a) => {
                        let user = a.user.clone();
                        let public = serde_json::to_value(a.public()).unwrap_or_default();
                        match change_config(&app, |c| c.nextcloud = Some(a)) {
                            Ok(()) => {
                                audio::publish(&app.nextcloud, &public);
                                say(format!("Nextcloud verbunden: {user}"));
                            }
                            Err(e) => say(e),
                        }
                    }
                    Err(e) => say(e),
                }
            });
        }
        ClientMsg::NextcloudFolder { folder } => {
            let folder = clean_folder(&folder)?;
            change_config(app, |c| {
                if let Some(a) = &mut c.nextcloud {
                    a.folder = folder;
                }
            })?;
            let c = app.config.lock().unwrap();
            audio::publish(&app.nextcloud, &c.nextcloud.as_ref().map(nextcloud::Account::public));
        }
        ClientMsg::NextcloudDisconnect => {
            let old = app.config.lock().unwrap().nextcloud.clone();
            change_config(app, |c| c.nextcloud = None)?;
            audio::publish(&app.nextcloud, &None::<()>);
            if let Some(a) = old {
                let errors = app.errors.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = errors.send(match nextcloud::disconnect(&a) {
                        Ok(()) => "Nextcloud getrennt".into(),
                        Err(e) => e,
                    });
                });
            }
        }
        ClientMsg::ObsEnable => {
            let errors = app.errors.clone();
            blocking(app, move || {
                let _ = errors.send(obs::enable()?);
                Ok(())
            });
        }
        ClientMsg::UploadCommand { cmd } => change_config(app, |c| c.upload_command = cmd.trim().to_string())?,
        ClientMsg::OpenSounds => actions::open(&app.dir.join("sounds").to_string_lossy(), "")?,
        ClientMsg::PairAnswer { id, allow } => drop(app.pairing.answer(id, allow)),
    }
    Ok(())
}

/// Hintergründe aus Version 1.5 sind noch GIFs.
fn convert_old_background(app: &App) {
    let dir = app.dir.join("images");
    let old = app.config.lock().unwrap().settings.background.clone();
    if !old.ends_with(".gif") {
        return;
    }
    let new = std::fs::read(dir.join(&old)).map_err(|e| e.to_string()).and_then(|gif| images::store_background(&dir, &gif));
    match new {
        Ok(new) if new != old => {
            // Inzwischen könnte jemand ein anderes Bild gewählt haben.
            let swap = |c: &mut Config| {
                if c.settings.background == old {
                    c.settings.background = new;
                }
            };
            if change_config(app, swap).is_ok() {
                publish_settings(&app.settings, &app.config.lock().unwrap().settings);
            }
        }
        Ok(_) => {}
        Err(e) => eprintln!("Hintergrund: {e}"),
    }
}

fn change_config(app: &App, f: impl FnOnce(&mut Config)) -> Result<(), String> {
    let mut c = app.config.lock().unwrap();
    let mut new = c.clone();
    f(&mut new);
    save_config(&app.dir, &new)?;
    *c = new;
    audio::publish(&app.deck, &c.buttons);
    Ok(())
}

fn perform(app: &Arc<App>, action: Action) {
    match action {
        Action::AppMute { id } => drop(app.audio_tx.send(audio::Cmd::ToggleMute(id))),
        Action::ObsScene { scene } => drop(app.obs_tx.send(obs::Cmd::Scene(scene))),
        Action::ObsStream => drop(app.obs_tx.send(obs::Cmd::Stream)),
        Action::ObsRecord => drop(app.obs_tx.send(obs::Cmd::Record)),
        Action::ObsVirtualcam => drop(app.obs_tx.send(obs::Cmd::VirtualCam)),
        Action::ObsMute { input } => drop(app.obs_tx.send(obs::Cmd::Mute(input))),
        Action::ObsClip { seconds } => drop(tokio::spawn(make_clip(app.clone(), seconds))),
        Action::EqSolo { .. } | Action::EqToggle { .. } => {
            let _ = app.errors.send("Equalizer gibt es unter Linux noch nicht".into());
        }
        Action::Sound { file } => drop(app.sound_tx.send(SoundCmd::Play(file))),
        Action::SoundpadSound { .. } => drop(app.errors.send("Soundpad gibt es unter Linux nicht".into())),
        Action::Monitor => app.monitor_tx.set(None),
        Action::Folder => {}
        // Braucht die Kennung der Taste, siehe ClientMsg::Press.
        Action::Clip => {}
        Action::Paste { text } => blocking(app, move || clipboard::paste(&text)),
        Action::Sharex { task } => {
            let (target, errors) = (upload_target(&app.config.lock().unwrap()), app.errors.clone());
            blocking(app, move || {
                if let Some(msg) = shot::run(&task, &target)? {
                    let _ = errors.send(msg);
                }
                Ok(())
            })
        }
        Action::Censor => {
            app.holds.lock().unwrap().press(0, Instant::now(), TAP);
            apply_holds(app);
        }
        Action::SoundStop => drop(app.sound_tx.send(SoundCmd::Stop)),
        // Diese drei können blockieren und dürfen die Verbindung nicht aufhalten.
        Action::Hotkey { keys } => blocking(app, move || actions::hotkey(&keys)),
        Action::Media { key } => blocking(app, move || actions::media(&key)),
        Action::Open { target, args } => blocking(app, move || actions::open(&target, &args)),
    }
}

fn save_clips(app: &App, kept: &HashMap<String, String>) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(kept).map_err(|e| e.to_string())?;
    std::fs::write(app.dir.join("clips.json"), json).map_err(|e| e.to_string())?;
    audio::publish(&app.clips, &kept.keys().collect::<Vec<_>>());
    Ok(())
}

/// Braucht das Deck den Replay-Puffer von OBS? Nur mit mindestens einer Clip-Taste.
fn wants_replay(buttons: &[Button]) -> bool {
    buttons.iter().any(|b| matches!(b.action, Action::ObsClip { .. }))
}

/// Clip speichern: OBS-Puffer sichern, zuschneiden, über ShareX hochladen.
async fn make_clip(app: Arc<App>, seconds: u32) {
    let say = |m: String| drop(app.errors.send(m));
    if !clip::valid_length(seconds) {
        return say("Ungültige Clip-Länge".into());
    }
    let Some(_busy) = clip::Busy::start(&app.clipping) else { return };
    say("Clip wird gespeichert …".into());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _ = app.obs_tx.send(obs::Cmd::SaveReplay(tx));
    let raw = match rx.await {
        Ok(Ok(path)) => path,
        Ok(Err(e)) => return say(e),
        Err(_) => return say("OBS ist nicht verbunden".into()),
    };
    let name = clip::clip_name(&clip::now_local(), seconds);
    let (upload, target) = {
        let c = app.config.lock().unwrap();
        (c.settings.clip_upload, upload_target(&c))
    };
    let errors = app.errors.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let say = |m: String| drop(errors.send(m));
        let (file, err) = clip::finish(&raw, seconds, &name);
        match err {
            Some(e) => say(e),
            None => say(format!("Clip gespeichert ({seconds} s)")),
        }
        if upload {
            say(match shot::upload(&file, &target) {
                Ok(Some(_)) => "Clip hochgeladen, Link in der Zwischenablage".into(),
                Ok(None) => "Kein Upload eingestellt (Nextcloud oder Upload-Befehl)".into(),
                Err(e) => e,
            });
        }
    })
    .await;
}

fn blocking(app: &Arc<App>, f: impl FnOnce() -> Result<(), String> + Send + 'static) {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = f() {
            let _ = app.errors.send(e);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn settings_publish_outside_tokio() {
        // So ruft es der Thread auf, der alte Hintergrundbilder umwandelt.
        let t = watch::channel::<Arc<str>>("null".into()).0;
        std::thread::spawn(move || publish_settings(&t, &Settings::default())).join().unwrap();
    }

    #[test]
    fn data_dir_follows_xdg() {
        let home = Path::new("/home/x");
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(data_dir_from(p("/tmp/raku"), p("/data"), home), PathBuf::from("/tmp/raku"));
        assert_eq!(data_dir_from(None, p("/data"), home), PathBuf::from("/data/raku-deck"));
        assert_eq!(data_dir_from(None, p("relativ"), home), PathBuf::from("/home/x/.local/share/raku-deck"));
        assert_eq!(data_dir_from(None, None, home), PathBuf::from("/home/x/.local/share/raku-deck"));
    }

    use super::*;

    fn pc_only(json: &str) -> bool {
        serde_json::from_str::<ClientMsg>(json).unwrap().pc_only()
    }

    #[test]
    fn tablet_cannot_touch_nextcloud() {
        assert!(pc_only(r#"{"t":"nextcloud_connect","server":"evil.example"}"#));
        assert!(pc_only(r#"{"t":"nextcloud_folder","folder":"x"}"#));
        assert!(pc_only(r#"{"t":"nextcloud_disconnect"}"#));
        // Schreibt in die OBS-Einstellungen dieses PCs
        assert!(pc_only(r#"{"t":"obs_enable"}"#));
    }

    #[test]
    fn nextcloud_wins_over_upload_command() {
        let mut c: Config = serde_json::from_str(r#"{"token":"x","port":1,"buttons":[]}"#).unwrap();
        assert!(matches!(upload_target(&c), shot::Upload::None));
        c.upload_command = "printf %s".into();
        assert!(matches!(upload_target(&c), shot::Upload::Command(ref s) if s == "printf %s"));
        c.nextcloud = Some(nextcloud::Account { server: "https://c".into(), user: "u".into(), folder: "f".into(), password: None });
        assert!(matches!(upload_target(&c), shot::Upload::Nextcloud(_)));
    }

    #[test]
    fn deck_json_is_only_readable_by_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("raku-perm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c: Config = serde_json::from_str(r#"{"token":"geheim","port":1,"buttons":[]}"#).unwrap();
        save_config(&dir, &c).unwrap();
        let mode = std::fs::metadata(dir.join("deck.json")).unwrap().permissions().mode() & 0o777;
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn nextcloud_folder_stays_inside() {
        assert_eq!(clean_folder(" /Raku Deck/clips/ "), Ok("Raku Deck/clips".into()));
        assert!(clean_folder("../x").is_err());
        assert!(clean_folder("a/../../b").is_err());
        assert_eq!(clean_folder(""), Ok(String::new()));
    }

    #[test]
    fn tablet_cannot_set_upload_command() {
        assert!(pc_only(r#"{"t":"upload_command","cmd":"rm -rf ~"}"#));
    }

    #[test]
    fn tablet_cannot_run_arbitrary_things() {
        assert!(pc_only(r#"{"t":"do","action":{"type":"open","target":"cmd.exe"}}"#));
        assert!(pc_only(r#"{"t":"do","action":{"type":"hotkey","keys":"win+r"}}"#));
        assert!(pc_only(r#"{"t":"deck_save","buttons":[]}"#));
        assert!(pc_only(r#"{"t":"open_sounds"}"#));
        assert!(pc_only(r#"{"t":"sound_mic","mic":false,"monitor":true}"#));
        assert!(pc_only(r#"{"t":"image_upload","id":"1","data":""}"#));
        assert!(!pc_only(r#"{"t":"press","id":"x"}"#));
        assert!(!pc_only(r#"{"t":"do","action":{"type":"eq_solo","preset":"a.txt"}}"#));
    }

    #[test]
    fn texts_stay_on_the_pc() {
        let out = without_texts(r#"[{"id":"a","action":{"type":"paste","text":"geheim"}}]"#);
        assert!(!out.contains("geheim") && out.contains("paste"));
        assert!(pc_only(r#"{"t":"do","action":{"type":"paste","text":"x"}}"#));
        assert!(pc_only(r#"{"t":"do","action":{"type":"sharex","task":"ClipboardUpload"}}"#));
    }

    #[test]
    fn obs_clip_parses_and_is_not_pc_only() {
        assert!(!pc_only(r#"{"t":"do","action":{"type":"obs_clip","seconds":30}}"#));
    }

    #[test]
    fn obs_virtualcam_parses_and_is_not_pc_only() {
        let a: Action = serde_json::from_str(r#"{"type":"obs_virtualcam"}"#).unwrap();
        assert_eq!(a, Action::ObsVirtualcam);
        assert!(!pc_only(r#"{"t":"do","action":{"type":"obs_virtualcam"}}"#));
    }

    #[test]
    fn deck_with_clip_button_wants_replay() {
        let button = |id: &str, folder: &str, action| Button { id: id.into(), folder: folder.into(), action, ..censor_button() };
        assert!(!wants_replay(&[button("a", "", Action::Censor), button("b", "", Action::Clip)]));
        assert!(wants_replay(&[button("f", "", Action::Folder), button("c", "f", Action::ObsClip { seconds: 30 })]));
    }

    #[test]
    fn only_the_pc_answers_pair_requests() {
        assert!(pc_only(r#"{"t":"pair_answer","id":1,"allow":true}"#));
    }

    #[test]
    fn tablet_may_arrange() {
        assert!(!pc_only(r#"{"t":"arrange","places":[{"id":"a","slot":3}]}"#));
    }

    #[test]
    fn arranging_keeps_folders_sane() {
        let button = |id: &str, action| Button { id: id.into(), action, ..censor_button() };
        let mut deck = vec![button("a", Action::Folder), button("b", Action::Folder), button("c", Action::Censor)];
        let place = |id: &str, folder: &str, slot| Place { id: id.into(), folder: folder.into(), page: String::new(), slot };
        arrange(&mut deck.clone(), &[place("c", "a", Some(4))]).unwrap();
        arrange(&mut deck, &[place("b", "a", Some(9999))]).unwrap();
        assert_eq!((deck[1].folder.as_str(), deck[1].slot), ("a", Some(MAX_SLOT)));
        assert!(arrange(&mut deck.clone(), &[place("a", "b", None)]).is_err());
        assert!(arrange(&mut deck.clone(), &[place("a", "a", None)]).is_err());
        assert!(arrange(&mut deck.clone(), &[place("a", "c", None)]).is_err());
        assert!(arrange(&mut deck.clone(), &[place("x", "", None)]).is_err());
    }

    #[test]
    fn old_config_gets_microphone_defaults() {
        let c: Config = serde_json::from_str(r#"{"token":"x","port":1,"buttons":[]}"#).unwrap();
        assert!(c.sound_mic && c.sound_monitor);
    }

    #[test]
    fn default_deck_survives_save_and_load() {
        let json = serde_json::to_string(&default_buttons()).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Button>>(&json).unwrap().len(), 8);
    }

    #[test]
    fn old_deck_gets_bleep_button_once() {
        let mut c: Config = serde_json::from_str(r#"{"token":"x","port":1,"buttons":[]}"#).unwrap();
        assert!(upgrade_deck(&mut c));
        assert_eq!(c.buttons.len(), 1);
        c.buttons.clear();
        assert!(!upgrade_deck(&mut c) && c.buttons.is_empty());
    }

    #[test]
    fn bleep_never_sticks() {
        let (mut h, t) = (Holds::default(), Instant::now());
        let ms = Duration::from_millis;
        h.press(1, t, HOLD_KEEP);
        assert_eq!(h.change(t), Some(true));
        // Weitergehalten: bleibt an, auch über die erste Frist hinaus
        h.press(1, t + ms(1400), HOLD_KEEP);
        assert_eq!(h.change(t + ms(2000)), None);
        // Verbindung weg, kein Loslassen: läuft ab
        assert_eq!(h.change(t + ms(2901)), Some(false));
        // Kurzer Tipp zählt 400 ms, ein zweites Gerät hält länger
        h.press(1, t, HOLD_KEEP);
        h.press(2, t, HOLD_KEEP);
        h.release(1);
        assert_eq!(h.change(t + ms(100)), Some(true));
        assert_eq!(h.change(t + ms(500)), None);
        h.release(2);
        assert_eq!(h.change(t + ms(501)), Some(false));
    }

    #[test]
    fn settings_are_tidied() {
        let s: Settings = serde_json::from_str(r#"{"censor_delay":99999,"censor_pitch":1}"#).unwrap();
        let s = s.tidy();
        assert_eq!((s.censor_delay, s.censor_pitch, s.open_browser), (3000, 200, true));
    }

    #[test]
    fn old_button_without_image_still_loads() {
        let json = r#"{"id":"a","label":"A","icon":"mic","color":"red","page":"","action":{"type":"sound_stop"}}"#;
        assert_eq!(serde_json::from_str::<Button>(json).unwrap().image, "");
    }
}
