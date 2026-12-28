//! OBS-Anbindung über das eingebaute obs-websocket (Protokoll v5).
//! Das Passwort kommt direkt aus der OBS-Konfiguration auf diesem PC.

use crate::audio::publish;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

pub enum Cmd {
    Scene(String),
    Stream,
    Record,
    VirtualCam,
    Mute(String),
    /// Hat das Deck Clip-Tasten? Dann richtet das Deck den Replay-Puffer ein.
    WantReplay(bool),
    /// Speichert den Replay-Puffer und liefert den Pfad der Datei.
    SaveReplay(oneshot::Sender<Result<PathBuf, String>>),
}

/// Länge des Replay-Puffers in Sekunden, die Clips brauchen.
const REPLAY_SECONDS: u32 = 180;
/// Mindestgröße des Puffers in MB.
const REPLAY_MB: u32 = 512;
const SAVE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize, Default)]
struct State {
    connected: bool,
    /// Warum keine Verbindung steht: no_config, disabled, not_running, auth; leer, wenn alles gut ist
    problem: &'static str,
    /// Ob der WebSocket-Server in OBS eingeschaltet ist.
    enabled: bool,
    scene: String,
    scenes: Vec<String>,
    streaming: bool,
    recording: bool,
    virtualcam: bool,
    /// Replay-Puffer läuft
    replay: bool,
    inputs: Vec<Input>,
}

#[derive(Serialize)]
struct Input {
    name: String,
    muted: bool,
}

struct Settings {
    /// Gibt es die Konfiguration von obs-websocket überhaupt?
    found: bool,
    enabled: bool,
    port: u64,
    password: String,
}

/// Wie eine Verbindung zu OBS endete
#[derive(Debug, PartialEq)]
enum Ended {
    Closed,
    AuthFailed,
}

/// Warum gerade keine Verbindung steht, für die Oberfläche.
fn problem(s: &Settings, end: &Result<Ended, tokio_tungstenite::tungstenite::Error>) -> &'static str {
    match end {
        _ if !s.found => "no_config",
        _ if !s.enabled => "disabled",
        Ok(Ended::AuthFailed) => "auth",
        _ => "not_running",
    }
}

/// Schaltet den WebSocket-Server in der Konfiguration ein; andere Einstellungen bleiben.
/// Ohne Passwort wird eines erzeugt, sonst könnte jedes Programm auf diesem PC OBS steuern.
fn enable_websocket(existing: Option<&str>) -> Result<(String, bool), String> {
    let mut v: Value = match existing {
        Some(text) => serde_json::from_str(text).map_err(|_| "Die OBS-Einstellungen sind beschädigt".to_string())?,
        None => json!({}),
    };
    let o = v.as_object_mut().ok_or("Die OBS-Einstellungen sind beschädigt")?;
    o.insert("server_enabled".into(), true.into());
    o.insert("auth_required".into(), true.into());
    o.insert("first_load".into(), false.into());
    o.entry("server_port").or_insert(4455.into());
    let has = o.get("server_password").and_then(Value::as_str).is_some_and(|p| !p.is_empty());
    if !has {
        let mut raw = [0u8; 12];
        getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
        o.insert("server_password".into(), raw.iter().map(|b| format!("{b:02x}")).collect::<String>().into());
    }
    Ok((serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?, !has))
}

/// Schaltet obs-websocket ein. Nur bei geschlossenem OBS: Es schreibt seine Einstellungen beim Beenden zurück.
pub fn enable() -> Result<String, String> {
    if crate::tools::run("pgrep", &["-x", "obs"]).is_ok() {
        return Err("Bitte OBS erst schließen, dann nochmal: OBS überschreibt die Einstellung sonst beim Beenden".into());
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").ok_or("HOME fehlt")?);
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    let all = config_candidates(&home, xdg);
    let file = all.iter().find(|f| f.is_file()).unwrap_or(&all[0]).clone();
    let old = std::fs::read_to_string(&file).ok();
    let (json, _) = enable_websocket(old.as_deref())?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file, json).map_err(|e| e.to_string())?;
    Ok("WebSocket in OBS eingeschaltet. Starte OBS, Raku Deck verbindet sich von selbst.".into())
}

/// Wo OBS seine WebSocket-Einstellungen ablegt: normal installiert, dann als Flatpak.
fn config_candidates(home: &std::path::Path, xdg_config: Option<std::path::PathBuf>) -> Vec<std::path::PathBuf> {
    let rel = "obs-studio/plugin_config/obs-websocket/config.json";
    let config = xdg_config.filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".config"));
    vec![config.join(rel), home.join(".var/app/com.obsproject.Studio/config").join(rel)]
}

fn settings() -> Settings {
    let read = || -> Option<Value> {
        let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
        let file = config_candidates(&home, xdg).into_iter().find(|f| f.is_file())?;
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    };
    let v = read();
    let found = v.is_some();
    let v = v.unwrap_or_default();
    Settings {
        found,
        enabled: v["server_enabled"].as_bool().unwrap_or(false),
        port: v["server_port"].as_u64().unwrap_or(4455),
        password: v["server_password"].as_str().unwrap_or_default().into(),
    }
}

pub fn start(state: watch::Sender<Arc<str>>, errors: broadcast::Sender<String>) -> mpsc::UnboundedSender<Cmd> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut want = false;
        loop {
            let s = settings();
            let idle = problem(&s, &Ok(Ended::Closed));
            publish(&state, &State { enabled: s.enabled, problem: if s.enabled { "" } else { idle }, ..State::default() });
            if s.enabled {
                let end = session(&s, &mut rx, &state, &errors, &mut want, SAVE_TIMEOUT).await;
                // OBS ist meistens einfach nicht offen, das ist keine Meldung wert.
                if let Err(e) = &end {
                    if !matches!(e, tokio_tungstenite::tungstenite::Error::Io(_)) {
                        eprintln!("OBS-Verbindung: {e}");
                    }
                }
                publish(&state, &State { enabled: true, problem: problem(&s, &end), ..State::default() });
            }
            // Bis zum nächsten Versuch Tastendrücke beantworten statt sammeln.
            let retry = tokio::time::sleep(Duration::from_secs(3));
            tokio::pin!(retry);
            loop {
                tokio::select! {
                    _ = &mut retry => break,
                    cmd = rx.recv() => match cmd {
                        Some(Cmd::WantReplay(w)) => want = w,
                        Some(Cmd::SaveReplay(reply)) => { let _ = reply.send(Err("OBS ist nicht verbunden".into())); }
                        Some(_) => { let _ = errors.send("OBS ist nicht verbunden".into()); }
                        None => return,
                    },
                }
            }
        }
    });
    tx
}

fn auth(password: &str, salt: &str, challenge: &str) -> String {
    let secret = B64.encode(Sha256::digest(format!("{password}{salt}")));
    B64.encode(Sha256::digest(format!("{secret}{challenge}")))
}

fn request(kind: &str, id: &str, data: Value) -> Message {
    let d = json!({ "requestType": kind, "requestId": id, "requestData": data });
    Message::text(json!({ "op": 6, "d": d }).to_string())
}

/// Was das Deck über den Replay-Puffer von OBS weiß.
#[derive(Default)]
struct Replay {
    /// Profil-Kategorie: `SimpleOutput` oder `AdvOut`
    category: Option<&'static str>,
    active: Option<bool>,
    seconds: Option<u32>,
    megabytes: Option<u32>,
    /// Einrichtung oder Hinweis schon erledigt (pro Verbindung)
    handled: bool,
    pending: Option<(oneshot::Sender<Result<PathBuf, String>>, tokio::time::Instant)>,
}

impl Replay {
    /// Richtet den Puffer ein, sobald alles bekannt ist. Läuft er schon, nur ein Hinweis.
    fn setup(&mut self, want: bool, errors: &broadcast::Sender<String>) -> Vec<Message> {
        let (Some(cat), Some(active), Some(secs), Some(mb)) = (self.category, self.active, self.seconds, self.megabytes)
        else {
            return vec![];
        };
        if !want || self.handled {
            return vec![];
        }
        self.handled = true;
        if active {
            if secs < REPLAY_SECONDS {
                let _ = errors.send("Replay-Puffer in OBS ist kürzer als 3 Minuten; lange Clips werden kürzer".into());
            }
            return vec![];
        }
        let set = |name: &str, value: String| {
            request("SetProfileParameter", "rb:set", json!({ "parameterCategory": cat, "parameterName": name, "parameterValue": value }))
        };
        vec![
            // Ist der Puffer in OBS ausgeschaltet, gilt das erst nach einem Neustart von OBS.
            set("RecRB", "true".into()),
            set("RecRBTime", REPLAY_SECONDS.to_string()),
            set("RecRBSize", mb.max(REPLAY_MB).to_string()),
            request("StartReplayBuffer", "rb:start", json!({})),
        ]
    }

    /// Antworten auf `rb:`-Anfragen.
    fn response(&mut self, id: &str, ok: bool, d: &Value, st: &mut State, errors: &broadcast::Sender<String>) -> Vec<Message> {
        let r = &d["responseData"];
        let number = || r["parameterValue"].as_str().and_then(|v| v.trim().parse().ok());
        match id {
            "rb:status" => {
                self.active = Some(ok && r["outputActive"].as_bool().unwrap_or(false));
                st.replay = self.active == Some(true);
            }
            "rb:mode" => {
                let cat = if r["parameterValue"] == "Advanced" { "AdvOut" } else { "SimpleOutput" };
                self.category = Some(cat);
                let get = |name: &str| request("GetProfileParameter", &format!("rb:{name}"), json!({ "parameterCategory": cat, "parameterName": name }));
                return vec![get("RecRBTime"), get("RecRBSize")];
            }
            // Fehlt der Wert im Profil, gilt der Standard von OBS.
            "rb:RecRBTime" => self.seconds = Some(number().unwrap_or(20)),
            "rb:RecRBSize" => self.megabytes = Some(number().unwrap_or(512)),
            "rb:start" if !ok => {
                let _ = errors.send("Replay-Puffer ist in OBS ausgeschaltet. Das Deck hat ihn eingeschaltet: OBS einmal neu starten".into());
            }
            "rb:save" if !ok => {
                if let Some((reply, _)) = self.pending.take() {
                    let why = d["requestStatus"]["comment"].as_str().unwrap_or("Befehl abgelehnt");
                    let _ = reply.send(Err(format!("OBS: {why}")));
                }
            }
            _ => {}
        }
        vec![]
    }
}

async fn session(
    s: &Settings,
    rx: &mut mpsc::UnboundedReceiver<Cmd>,
    out: &watch::Sender<Arc<str>>,
    errors: &broadcast::Sender<String>,
    want: &mut bool,
    save_timeout: Duration,
) -> Result<Ended, tokio_tungstenite::tungstenite::Error> {
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}", s.port)).await?;
    let (mut tx, mut stream) = ws.split();
    let mut st = State { enabled: true, ..State::default() };
    let mut rb = Replay::default();
    loop {
        let deadline = rb.pending.as_ref().map(|p| p.1);
        tokio::select! {
            _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => {
                if let Some((reply, _)) = rb.pending.take() {
                    let _ = reply.send(Err("OBS hat den Clip nicht gespeichert".into()));
                }
            }
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { return Ok(Ended::Closed) };
                let msgs = match cmd {
                    Cmd::Scene(n) => vec![request("SetCurrentProgramScene", "do", json!({ "sceneName": n }))],
                    Cmd::Stream => vec![request("ToggleStream", "do", json!({}))],
                    Cmd::Record => vec![request("ToggleRecord", "do", json!({}))],
                    Cmd::VirtualCam => vec![request("ToggleVirtualCam", "do", json!({}))],
                    Cmd::Mute(n) => vec![request("ToggleInputMute", "do", json!({ "inputName": n }))],
                    Cmd::WantReplay(w) => {
                        *want = w;
                        rb.setup(w, errors)
                    }
                    Cmd::SaveReplay(reply) if !st.replay => {
                        let _ = reply.send(Err("Replay-Puffer läuft nicht".into()));
                        vec![request("StartReplayBuffer", "rb:start", json!({}))]
                    }
                    Cmd::SaveReplay(reply) => {
                        // Eine ältere Anfrage, die noch wartet, ist damit erledigt.
                        if let Some((old, _)) = rb.pending.replace((reply, tokio::time::Instant::now() + save_timeout)) {
                            let _ = old.send(Err("OBS hat den Clip nicht gespeichert".into()));
                        }
                        vec![request("SaveReplayBuffer", "rb:save", json!({}))]
                    }
                };
                for m in msgs {
                    tx.send(m).await?;
                }
            }
            msg = stream.next() => {
                let Some(msg) = msg else { return Ok(Ended::Closed) };
                let text = match msg? {
                    Message::Text(t) => t,
                    // 4009: obs-websocket lehnt das Passwort ab.
                    Message::Close(Some(f)) if u16::from(f.code) == 4009 => return Ok(Ended::AuthFailed),
                    _ => continue,
                };
                let v: Value = serde_json::from_str(&text).unwrap_or_default();
                let d = &v["d"];
                let refresh = match v["op"].as_u64() {
                    Some(0) => {
                        // 1 Allgemein, 4 Szenen, 8 Quellen, 64 Ausgaben
                        let mut id = json!({ "rpcVersion": 1, "eventSubscriptions": 1 | 4 | 8 | 64 });
                        if let (Some(c), Some(salt)) =
                            (d["authentication"]["challenge"].as_str(), d["authentication"]["salt"].as_str())
                        {
                            id["authentication"] = auth(&s.password, salt, c).into();
                        }
                        tx.send(Message::text(json!({ "op": 1, "d": id }).to_string())).await?;
                        false
                    }
                    Some(2) => {
                        st.connected = true;
                        true
                    }
                    Some(5) => {
                        let e = &d["eventData"];
                        match d["eventType"].as_str().unwrap_or_default() {
                            "ReplayBufferStateChanged" => rb.active = Some(e["outputActive"].as_bool().unwrap_or(false)),
                            "ReplayBufferSaved" => {
                                if let Some((reply, _)) = rb.pending.take() {
                                    let path = e["savedReplayPath"].as_str().unwrap_or_default();
                                    let _ = reply.send(if path.is_empty() { Err("OBS hat den Clip nicht gespeichert".into()) } else { Ok(path.into()) });
                                }
                            }
                            _ => {}
                        }
                        event(&mut st, d)
                    }
                    Some(7) => {
                        let id = d["requestId"].as_str().unwrap_or_default();
                        let ok = d["requestStatus"]["result"].as_bool().unwrap_or(false);
                        let mut msgs = if id.starts_with("rb:") { rb.response(id, ok, d, &mut st, errors) } else { response(&mut st, d, errors) };
                        msgs.extend(rb.setup(*want, errors));
                        for m in msgs {
                            tx.send(m).await?;
                        }
                        false
                    }
                    _ => false,
                };
                if refresh {
                    for kind in ["GetSceneList", "GetStreamStatus", "GetRecordStatus", "GetVirtualCamStatus", "GetInputList"] {
                        tx.send(request(kind, kind, json!({}))).await?;
                    }
                }
                if v["op"] == 2 {
                    tx.send(request("GetReplayBufferStatus", "rb:status", json!({}))).await?;
                    tx.send(request("GetProfileParameter", "rb:mode", json!({ "parameterCategory": "Output", "parameterName": "Mode" }))).await?;
                }
                publish(out, &st);
            }
        }
    }
}

/// Übernimmt ein Ereignis direkt; `true` heißt: Listen neu abfragen.
fn event(st: &mut State, d: &Value) -> bool {
    let e = &d["eventData"];
    match d["eventType"].as_str().unwrap_or_default() {
        "CurrentProgramSceneChanged" => st.scene = e["sceneName"].as_str().unwrap_or_default().into(),
        "StreamStateChanged" => st.streaming = e["outputActive"].as_bool().unwrap_or(false),
        "RecordStateChanged" => st.recording = e["outputActive"].as_bool().unwrap_or(false),
        "VirtualcamStateChanged" => st.virtualcam = e["outputActive"].as_bool().unwrap_or(false),
        "ReplayBufferStateChanged" => st.replay = e["outputActive"].as_bool().unwrap_or(false),
        "InputMuteStateChanged" => {
            if let Some(i) = st.inputs.iter_mut().find(|i| e["inputName"] == i.name.as_str()) {
                i.muted = e["inputMuted"].as_bool().unwrap_or(false);
            }
        }
        "SceneListChanged" | "InputCreated" | "InputRemoved" | "InputNameChanged"
        | "CurrentSceneCollectionChanged" => return true,
        _ => {}
    }
    false
}

fn response(st: &mut State, d: &Value, errors: &broadcast::Sender<String>) -> Vec<Message> {
    let id = d["requestId"].as_str().unwrap_or_default();
    let r = &d["responseData"];
    let ok = d["requestStatus"]["result"].as_bool().unwrap_or(false);
    let names = |list: &Value, key: &str| -> Vec<String> {
        list.as_array().into_iter().flatten().filter_map(|x| x[key].as_str().map(String::from)).collect()
    };
    match id {
        "do" if !ok => {
            let why = d["requestStatus"]["comment"].as_str().unwrap_or("Befehl abgelehnt");
            let _ = errors.send(format!("OBS: {why}"));
        }
        _ if !ok => {}
        "GetSceneList" => {
            st.scene = r["currentProgramSceneName"].as_str().unwrap_or_default().into();
            st.scenes = names(&r["scenes"], "sceneName");
            st.scenes.reverse(); // OBS liefert von unten nach oben
        }
        "GetStreamStatus" => st.streaming = r["outputActive"].as_bool().unwrap_or(false),
        "GetRecordStatus" => st.recording = r["outputActive"].as_bool().unwrap_or(false),
        "GetVirtualCamStatus" => st.virtualcam = r["outputActive"].as_bool().unwrap_or(false),
        "GetInputList" => {
            st.inputs.clear();
            // Nur Quellen mit Ton antworten erfolgreich und landen in der Liste.
            return names(&r["inputs"], "inputName")
                .iter()
                .map(|n| request("GetInputMute", &format!("mute:{n}"), json!({ "inputName": n })))
                .collect();
        }
        _ => {
            if let Some(name) = id.strip_prefix("mute:") {
                let muted = r["inputMuted"].as_bool().unwrap_or(false);
                match st.inputs.iter_mut().find(|i| i.name == name) {
                    Some(i) => i.muted = muted,
                    None => st.inputs.push(Input { name: name.into(), muted }),
                }
            }
        }
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_linux_and_flatpak_config() {
        let home = std::path::Path::new("/home/x");
        let c = config_candidates(home, None);
        assert_eq!(c[0], std::path::PathBuf::from("/home/x/.config/obs-studio/plugin_config/obs-websocket/config.json"));
        assert_eq!(c[1], std::path::PathBuf::from("/home/x/.var/app/com.obsproject.Studio/config/obs-studio/plugin_config/obs-websocket/config.json"));
        let c = config_candidates(home, Some(std::path::PathBuf::from("/cfg")));
        assert_eq!(c[0], std::path::PathBuf::from("/cfg/obs-studio/plugin_config/obs-websocket/config.json"));
    }

    #[test]
    fn enabling_keeps_the_rest() {
        let (json, created) = enable_websocket(Some(r#"{"server_enabled":false,"server_port":4460,"server_password":"alt","alerts_enabled":true}"#)).unwrap();
        let v: Value = serde_json::from_str(&json).unwrap();
        assert_eq!((v["server_enabled"].as_bool(), v["server_port"].as_u64(), v["server_password"].as_str()), (Some(true), Some(4460), Some("alt")));
        assert_eq!((v["auth_required"].as_bool(), v["alerts_enabled"].as_bool()), (Some(true), Some(true)));
        assert!(!created);
        // Ohne Datei oder Passwort: eins würfeln, sonst könnte jedes Programm OBS steuern.
        let (json, created) = enable_websocket(None).unwrap();
        let v: Value = serde_json::from_str(&json).unwrap();
        assert!(created && v["server_password"].as_str().unwrap().len() >= 16 && v["server_port"] == 4455);
        assert!(enable_websocket(Some("kaputt")).is_err());
    }

    #[tokio::test]
    async fn wrong_password_is_reported() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port() as u64;
        tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap();
            let hello = json!({ "op": 0, "d": { "authentication": { "challenge": "c", "salt": "s" } } });
            ws.send(Message::text(hello.to_string())).await.unwrap();
            let _ = ws.next().await;
            // So antwortet obs-websocket auf ein falsches Passwort.
            let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame { code: 4009.into(), reason: "Authentication failed.".into() };
            let _ = ws.close(Some(frame)).await;
        });
        let s = Settings { found: true, enabled: true, port, password: "falsch".into() };
        let (_cmd, mut rx) = mpsc::unbounded_channel();
        let (out, errors) = (watch::channel::<Arc<str>>("null".into()).0, broadcast::channel(4).0);
        let mut want = false;
        let end = session(&s, &mut rx, &out, &errors, &mut want, SAVE_TIMEOUT).await;
        assert_eq!(problem(&s, &end), "auth");
        assert_eq!(problem(&Settings { found: true, enabled: true, port: 1, password: String::new() }, &Err(tokio_tungstenite::tungstenite::Error::Io(std::io::ErrorKind::ConnectionRefused.into()))), "not_running");
        assert_eq!(problem(&Settings { found: true, enabled: false, port: 1, password: String::new() }, &Ok(Ended::Closed)), "disabled");
        assert_eq!(problem(&Settings { found: false, enabled: false, port: 1, password: String::new() }, &Ok(Ended::Closed)), "no_config");
    }

    /// Spielt OBS nach: Anmeldung prüfen, Listen liefern, Szenenwechsel bestätigen.
    #[tokio::test]
    async fn talks_to_obs() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port() as u64;
        tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap();
            let hello = json!({ "op": 0, "d": { "authentication": { "challenge": "c", "salt": "s" } } });
            ws.send(Message::text(hello.to_string())).await.unwrap();
            while let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["op"] == 1 {
                    assert_eq!(v["d"]["authentication"], auth("pw", "s", "c"));
                    ws.send(Message::text(json!({ "op": 2, "d": {} }).to_string())).await.unwrap();
                    continue;
                }
                let (id, data) = (&v["d"]["requestId"], &v["d"]["requestData"]);
                if v["d"]["requestType"] == "SetCurrentProgramScene" {
                    let e = json!({ "op": 5, "d": { "eventType": "CurrentProgramSceneChanged", "eventData": data } });
                    ws.send(Message::text(e.to_string())).await.unwrap();
                }
                let r = match id.as_str().unwrap() {
                    "GetSceneList" => json!({ "currentProgramSceneName": "Spiel",
                        "scenes": [{ "sceneName": "Pause" }, { "sceneName": "Spiel" }] }),
                    "GetInputList" => json!({ "inputs": [{ "inputName": "Mic" }, { "inputName": "Bild" }] }),
                    "mute:Mic" => json!({ "inputMuted": true }),
                    _ => json!({ "outputActive": false }),
                };
                let ok = id != "mute:Bild"; // Bildquellen haben keinen Ton
                let a = json!({ "op": 7, "d": { "requestId": id, "requestStatus": { "result": ok }, "responseData": r } });
                ws.send(Message::text(a.to_string())).await.unwrap();
            }
        });

        let (out, mut state) = watch::channel::<Arc<str>>("null".into());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let s = Settings { found: true, enabled: true, port, password: "pw".into() };
        tokio::spawn(async move { session(&s, &mut rx, &out, &broadcast::channel(4).0, &mut false, Duration::from_secs(15)).await });
        let mut wait = async |part: &str| {
            let seen = state.wait_for(|s| s.contains(part));
            tokio::time::timeout(Duration::from_secs(3), seen).await.expect(part).unwrap().to_string()
        };
        let full = wait(r#""inputs":[{"name":"Mic","muted":true}]"#).await;
        assert!(full.contains(r#""scene":"Spiel","scenes":["Spiel","Pause"]"#), "{full}");
        tx.send(Cmd::Scene("Pause".into())).unwrap();
        wait(r#""scene":"Pause""#).await;
    }

    /// Antwort des Fake-OBS: Erfolg, Antwortdaten, Ereignisse (vor der Antwort gesendet).
    type Reply = (bool, Value, Vec<Value>);

    /// Fake-OBS ohne Passwort. Jede Anfrage landet als (Typ, Daten) im zurückgegebenen Kanal.
    async fn fake_obs(
        answer: impl Fn(&str, &Value) -> Option<Reply> + Send + 'static,
    ) -> (u64, mpsc::UnboundedReceiver<(String, Value)>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port() as u64;
        let (log, seen) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap();
            ws.send(Message::text(json!({ "op": 0, "d": {} }).to_string())).await.unwrap();
            while let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["op"] == 1 {
                    ws.send(Message::text(json!({ "op": 2, "d": {} }).to_string())).await.unwrap();
                    continue;
                }
                let (kind, id, data) = (v["d"]["requestType"].as_str().unwrap().to_string(), &v["d"]["requestId"], &v["d"]["requestData"]);
                let _ = log.send((kind.clone(), data.clone()));
                let (ok, r, events) = answer(&kind, data).unwrap_or_else(|| (true, json!({ "outputActive": false }), vec![]));
                for e in events {
                    ws.send(Message::text(json!({ "op": 5, "d": e }).to_string())).await.unwrap();
                }
                let a = json!({ "op": 7, "d": { "requestId": id, "requestStatus": { "result": ok }, "responseData": r } });
                ws.send(Message::text(a.to_string())).await.unwrap();
            }
        });
        (port, seen)
    }

    /// OBS im einfachen Modus mit Puffer-Länge `time` und Puffer an/aus.
    fn simple_obs(active: bool, time: &'static str) -> impl Fn(&str, &Value) -> Option<Reply> + Send + 'static {
        move |kind, data| match (kind, data["parameterName"].as_str()) {
            ("GetReplayBufferStatus", _) => Some((true, json!({ "outputActive": active }), vec![])),
            ("GetProfileParameter", Some("Mode")) => Some((true, json!({ "parameterValue": "Simple" }), vec![])),
            ("GetProfileParameter", Some("RecRBTime")) => Some((true, json!({ "parameterValue": time }), vec![])),
            ("GetProfileParameter", Some("RecRBSize")) => Some((true, json!({ "parameterValue": "256" }), vec![])),
            _ => None,
        }
    }

    struct Running {
        tx: mpsc::UnboundedSender<Cmd>,
        state: watch::Receiver<Arc<str>>,
        errors: broadcast::Receiver<String>,
    }

    fn run(port: u64, want: bool, save_timeout: Duration) -> Running {
        let (out, state) = watch::channel::<Arc<str>>("null".into());
        let errors = broadcast::channel(16).0;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let s = Settings { found: true, enabled: true, port, password: String::new() };
        let e = errors.clone();
        let errors = errors.subscribe();
        tokio::spawn(async move {
            let mut want = want;
            session(&s, &mut rx, &out, &e, &mut want, save_timeout).await
        });
        Running { tx, state, errors }
    }

    async fn until(seen: &mut mpsc::UnboundedReceiver<(String, Value)>, kind: &str) -> Vec<(String, Value)> {
        let mut all = vec![];
        let wait = async {
            while let Some(r) = seen.recv().await {
                let done = r.0 == kind;
                all.push(r);
                if done {
                    return;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(3), wait).await.unwrap_or_else(|_| panic!("kein {kind}: {all:?}"));
        all
    }

    async fn connected(r: &mut Running, replay: bool) {
        let part = format!(r#""replay":{replay}"#);
        let seen = r.state.wait_for(|s| s.contains(r#""connected":true"#) && s.contains(&part));
        tokio::time::timeout(Duration::from_secs(3), seen).await.expect("verbunden").unwrap();
    }

    #[tokio::test]
    async fn sets_up_replay_buffer() {
        let (port, mut seen) = fake_obs(simple_obs(false, "20")).await;
        let _r = run(port, true, Duration::from_secs(15));
        let log = until(&mut seen, "StartReplayBuffer").await;
        let set = |name: &str, value: &str| {
            log.iter().position(|(k, d)| {
                k == "SetProfileParameter"
                    && d["parameterCategory"] == "SimpleOutput"
                    && d["parameterName"] == name
                    && d["parameterValue"] == value
            })
        };
        let start = log.len() - 1;
        assert!(set("RecRBTime", "180").is_some_and(|i| i < start), "{log:?}");
        assert!(set("RecRBSize", "512").is_some_and(|i| i < start), "{log:?}");
    }

    #[tokio::test]
    async fn disabled_buffer_is_switched_on_and_explained() {
        let base = simple_obs(false, "20");
        let (port, mut seen) = fake_obs(move |kind, data| match kind {
            "StartReplayBuffer" => Some((false, json!({}), vec![])),
            _ => base(kind, data),
        })
        .await;
        let mut r = run(port, true, Duration::from_secs(15));
        let log = until(&mut seen, "StartReplayBuffer").await;
        assert!(log.iter().any(|(k, d)| k == "SetProfileParameter" && d["parameterName"] == "RecRB" && d["parameterValue"] == "true"), "{log:?}");
        let msg = tokio::time::timeout(Duration::from_secs(3), r.errors.recv()).await.unwrap().unwrap();
        assert!(msg.contains("OBS einmal neu starten"), "{msg}");
    }

    #[tokio::test]
    async fn no_setup_without_clip_buttons() {
        let (port, mut seen) = fake_obs(simple_obs(false, "20")).await;
        let mut r = run(port, false, Duration::from_secs(15));
        connected(&mut r, false).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        while let Ok((k, _)) = seen.try_recv() {
            assert!(k != "StartReplayBuffer" && k != "SetProfileParameter", "{k}");
        }
        // Kommt die erste Clip-Taste dazu, wird eingerichtet.
        r.tx.send(Cmd::WantReplay(true)).unwrap();
        until(&mut seen, "StartReplayBuffer").await;
    }

    #[tokio::test]
    async fn short_running_buffer_is_only_reported() {
        let (port, mut seen) = fake_obs(simple_obs(true, "20")).await;
        let mut r = run(port, true, Duration::from_secs(15));
        let msg = tokio::time::timeout(Duration::from_secs(3), r.errors.recv()).await.unwrap().unwrap();
        assert!(msg.contains("kürzer als 3 Minuten"), "{msg}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        while let Ok((k, _)) = seen.try_recv() {
            assert!(k != "StartReplayBuffer" && k != "SetProfileParameter", "{k}");
        }
    }

    #[tokio::test]
    async fn save_returns_path() {
        let base = simple_obs(true, "180");
        let (port, _seen) = fake_obs(move |kind, data| match kind {
            "SaveReplayBuffer" => Some((true, json!({}), vec![json!({
                "eventType": "ReplayBufferSaved", "eventData": { "savedReplayPath": "C:\\v\\Replay.mp4" } })])),
            _ => base(kind, data),
        })
        .await;
        let mut r = run(port, true, Duration::from_secs(15));
        connected(&mut r, true).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        r.tx.send(Cmd::SaveReplay(tx)).unwrap();
        let got = tokio::time::timeout(Duration::from_secs(3), rx).await.unwrap().unwrap();
        assert_eq!(got, Ok(std::path::PathBuf::from("C:\\v\\Replay.mp4")));
    }

    #[tokio::test]
    async fn save_times_out() {
        let (port, _seen) = fake_obs(simple_obs(true, "180")).await;
        let mut r = run(port, true, Duration::from_millis(300));
        connected(&mut r, true).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        r.tx.send(Cmd::SaveReplay(tx)).unwrap();
        let got = tokio::time::timeout(Duration::from_secs(3), rx).await.unwrap().unwrap();
        assert_eq!(got, Err("OBS hat den Clip nicht gespeichert".to_string()));
    }

    #[tokio::test]
    async fn save_without_buffer_starts_it() {
        let (port, mut seen) = fake_obs(simple_obs(false, "180")).await;
        let mut r = run(port, false, Duration::from_secs(15));
        connected(&mut r, false).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        r.tx.send(Cmd::SaveReplay(tx)).unwrap();
        let got = tokio::time::timeout(Duration::from_secs(3), rx).await.unwrap().unwrap();
        assert_eq!(got, Err("Replay-Puffer läuft nicht".to_string()));
        until(&mut seen, "StartReplayBuffer").await;
    }

    #[tokio::test]
    async fn virtual_cam_shows_state_and_toggles() {
        let base = simple_obs(false, "180");
        let (port, mut seen) = fake_obs(move |kind, data| match kind {
            "GetVirtualCamStatus" => Some((true, json!({ "outputActive": true }), vec![])),
            "ToggleVirtualCam" => Some((true, json!({ "outputActive": false }), vec![json!({
                "eventType": "VirtualcamStateChanged", "eventData": { "outputActive": false } })])),
            _ => base(kind, data),
        })
        .await;
        let mut r = run(port, false, Duration::from_secs(15));
        let on = r.state.wait_for(|s| s.contains(r#""virtualcam":true"#));
        tokio::time::timeout(Duration::from_secs(3), on).await.expect("Kamera an").unwrap();
        r.tx.send(Cmd::VirtualCam).unwrap();
        until(&mut seen, "ToggleVirtualCam").await;
        let off = r.state.wait_for(|s| s.contains(r#""virtualcam":false"#));
        tokio::time::timeout(Duration::from_secs(3), off).await.expect("Kamera aus").unwrap();
    }

    #[test]
    fn auth_matches_protocol_formula() {
        // Unabhängig berechnet: base64(sha256(base64(sha256("pw"+"salt"))+"challenge"))
        assert_eq!(auth("pw", "salt", "challenge"), "u2LyppGkAjwgvCNaKsAc4tztRWLqv1i85slC7KiH71Q=");
    }
}
