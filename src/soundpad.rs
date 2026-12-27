//! Soundpad-Anbindung: spielt Sounds ins Mikrofon, damit andere sie hören.
//! Soundpad (Leppsoft) nimmt über eine Named Pipe Befehle als Text entgegen.
//! Referenz: https://www.leppsoft.com/soundpad/files/rc/SoundpadRemoteControl.java

use crate::actions::{SoundCmd, list_sounds};
use crate::audio::publish;
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc as smpsc};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::{broadcast, mpsc, watch};

/// Obergrenze pro Befehl. Danach gilt Soundpad als hängend.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// So oft wird geprüft, ob Soundpad läuft und ob sich die Anzahl der Sounds geändert hat.
const POLL: Duration = Duration::from_secs(3);
/// So alt darf die Liste werden, wenn die Anzahl gleich bleibt.
const LIST_AGE: Duration = Duration::from_secs(30);
const MAX_REPLY: usize = 32 << 20;
const ERROR_PIPE_BUSY: i32 = 231;

#[derive(Debug, PartialEq)]
enum Error {
    /// Soundpad läuft nicht.
    Offline,
    /// Soundpad läuft, antwortet aber nicht.
    Timeout,
    /// Soundpad ist erreichbar, will oder kann aber nicht.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Offline => write!(f, "Soundpad läuft nicht"),
            Error::Timeout => write!(f, "Soundpad antwortet nicht"),
            Error::Failed(e) => write!(f, "{e}"),
        }
    }
}

/* ---------- Pipe ---------- */

fn pipe_name() -> String {
    std::env::var("RAKU_SOUNDPAD_PIPE").unwrap_or_else(|_| r"\\.\pipe\sp_remote_control".into())
}

/// Ein Befehl, eine Antwort. Jeder Befehl öffnet die Pipe neu (unter 1 ms),
/// so übersteht die Anbindung jeden Neustart von Soundpad.
async fn request(pipe: &str, cmd: &str, limit: Duration) -> Result<String, Error> {
    let talk = async {
        let mut p = loop {
            match ClientOptions::new().open(pipe) {
                Ok(p) => break p,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(15)).await,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::Offline),
                Err(e) => return Err(Error::Failed(format!("Soundpad: {e}"))),
            }
        };
        let broken = |e: std::io::Error| Error::Failed(format!("Verbindung zu Soundpad abgebrochen: {e}"));
        p.write_all(cmd.as_bytes()).await.map_err(broken)?;
        let mut reply = Vec::new();
        while !complete(cmd, &reply) {
            if reply.len() > MAX_REPLY {
                return Err(Error::Failed("Antwort von Soundpad ist zu groß".into()));
            }
            if p.read_buf(&mut reply).await.map_err(broken)? == 0 {
                return Err(Error::Failed("Soundpad hat die Verbindung geschlossen".into()));
            }
        }
        Ok(String::from_utf8_lossy(&reply).into_owned())
    };
    tokio::time::timeout(limit, talk).await.unwrap_or(Err(Error::Timeout))
}

/// Die Pipe kennt kein Nachrichtenende, es ergibt sich nur aus dem Inhalt.
fn complete(cmd: &str, reply: &[u8]) -> bool {
    let reply = reply.trim_ascii();
    if reply.starts_with(b"R") {
        return reply.len() >= 5; // Statuscode wie "R-200"
    }
    if cmd.starts_with("GetSoundlist") {
        return reply.ends_with(b"</Soundlist>") || reply.ends_with(b"<Soundlist/>");
    }
    !reply.is_empty()
}

/* ---------- Soundliste ---------- */

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Sound {
    #[serde(skip)]
    index: u32,
    url: String,
    title: String,
}

/// Liest `<Sound index=".." url=".." title=".."/>`. Unbekanntes wird übergangen,
/// Einträge ohne Nummer oder Pfad fallen weg.
fn parse_list(xml: &str) -> Vec<Sound> {
    let mut out = vec![];
    for part in xml.split("<Sound").skip(1).filter(|p| p.starts_with(char::is_whitespace)) {
        let (mut index, mut url, mut title) = (None, String::new(), String::new());
        for (key, value) in attributes(part) {
            match key {
                "index" => index = value.trim().parse().ok(),
                "url" => url = value,
                "title" => title = value,
                _ => {}
            }
        }
        let Some(index) = index.filter(|_| !url.is_empty()) else { continue };
        if title.trim().is_empty() {
            title = Path::new(&url).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| url.clone());
        }
        out.push(Sound { index, url, title });
    }
    out
}

fn attributes(mut s: &str) -> Vec<(&str, String)> {
    let mut out = vec![];
    loop {
        s = s.trim_start();
        let Some((key, rest)) = s.split_once('=').filter(|(k, _)| !k.contains(['>', '/', '<'])) else { return out };
        let rest = rest.trim_start();
        let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else { return out };
        let Some((value, rest)) = rest[1..].split_once(quote) else { return out };
        out.push((key.trim(), unescape(value)));
        s = rest;
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest.find(';').and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                n => {
                    let n = n.strip_prefix('#')?;
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end))
        });
        // Ein einzelnes & ohne gültigen Namen bleibt stehen.
        let (c, end) = entity.unwrap_or(('&', 0));
        out.push(c);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Windows unterscheidet bei Pfaden weder Groß/Klein noch / und \.
fn path_key(path: &str) -> String {
    let p = path.replace('/', "\\").to_lowercase();
    p.strip_prefix(r"\\?\").map(String::from).unwrap_or(p)
}

/// Der Pfad steht in Anführungszeichen; ohne eigene kann er nicht ausbrechen.
fn add_command(path: &str) -> Result<String, Error> {
    if path.contains('"') || path.contains(char::is_control) {
        return Err(Error::Failed("Dateiname enthält unzulässige Zeichen".into()));
    }
    Ok(format!("DoAddSound(\"{path}\")"))
}

/* ---------- Steuerung ---------- */

#[derive(Clone, Copy)]
pub struct Options {
    /// Sounds ins Mikrofon spielen
    pub mic: bool,
    /// Dabei selbst mithören
    pub monitor: bool,
}

enum Cmd {
    File(String, u64),
    Url(String, u64),
    Stop,
    Options(Options),
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::UnboundedSender<Cmd>,
    /// Zählt die Stopps: Was vor einem Stopp gedrückt wurde, startet danach nicht mehr.
    stops: Arc<AtomicU64>,
}

impl Handle {
    /// Datei aus dem Sounds-Ordner.
    pub fn play_file(&self, file: String) {
        let _ = self.tx.send(Cmd::File(file, self.stops.load(Ordering::SeqCst)));
    }
    /// Sound aus der Bibliothek von Soundpad.
    pub fn play_url(&self, url: String) {
        let _ = self.tx.send(Cmd::Url(url, self.stops.load(Ordering::SeqCst)));
    }
    pub fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Stop);
    }
    pub fn options(&self, o: Options) {
        let _ = self.tx.send(Cmd::Options(o));
    }
}

#[derive(Serialize)]
struct State<'a> {
    /// "ok", "off" (läuft nicht) oder "stuck" (antwortet nicht)
    status: &'a str,
    mic: bool,
    monitor: bool,
    sounds: Vec<&'a Sound>,
}

struct Worker {
    pipe: String,
    limit: Duration,
    dir: PathBuf,
    options: Options,
    stops: Arc<AtomicU64>,
    list: Vec<Sound>,
    listed: Option<Instant>,
    status: &'static str,
    /// Pfade, die nach dem Hinzufügen nicht auftauchten: nicht bei jedem Druck erneut anlegen.
    lost: HashSet<String>,
    out: watch::Sender<Arc<str>>,
    local: smpsc::Sender<SoundCmd>,
    errors: broadcast::Sender<String>,
}

pub fn start(
    dir: PathBuf,
    options: Options,
    out: watch::Sender<Arc<str>>,
    local: smpsc::Sender<SoundCmd>,
    errors: broadcast::Sender<String>,
) -> Handle {
    start_on(pipe_name(), TIMEOUT, dir, options, out, local, errors)
}

fn start_on(
    pipe: String,
    limit: Duration,
    dir: PathBuf,
    options: Options,
    out: watch::Sender<Arc<str>>,
    local: smpsc::Sender<SoundCmd>,
    errors: broadcast::Sender<String>,
) -> Handle {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let stops = Arc::new(AtomicU64::new(0));
    let handle = Handle { tx, stops: stops.clone() };
    let mut w = Worker {
        pipe,
        limit,
        // Soundpad braucht volle Pfade mit \.
        dir: std::path::absolute(&dir).unwrap_or(dir),
        options,
        stops,
        list: vec![],
        listed: None,
        status: "off",
        lost: HashSet::new(),
        out,
        local,
        errors,
    };
    tokio::spawn(async move {
        let mut poll = tokio::time::interval(POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                cmd = rx.recv() => match cmd {
                    Some(cmd) => w.handle(cmd).await,
                    None => return,
                },
                _ = poll.tick() => w.poll().await,
            }
            w.publish();
        }
    });
    handle
}

impl Worker {
    async fn request(&mut self, cmd: &str) -> Result<String, Error> {
        let res = request(&self.pipe, cmd, self.limit).await;
        self.status = match &res {
            Err(Error::Offline) => "off",
            Err(Error::Timeout) => "stuck",
            _ => "ok",
        };
        if self.status != "ok" {
            self.list.clear();
            self.listed = None;
        }
        res
    }

    /// Befehl, der nur einen Statuscode liefert.
    async fn command(&mut self, cmd: &str) -> Result<(), Error> {
        let reply = self.request(cmd).await?;
        if reply.trim_start().starts_with("R-200") {
            return Ok(());
        }
        let short: String = reply.trim().chars().take(80).collect();
        Err(Error::Failed(format!("Soundpad hat abgelehnt ({short})")))
    }

    async fn fetch(&mut self, cmd: &str) -> Result<Vec<Sound>, Error> {
        let reply = self.request(cmd).await?;
        if reply.trim_start().starts_with("R-") {
            return Err(Error::Failed(format!("Soundpad gibt keine Liste heraus ({})", reply.trim())));
        }
        Ok(parse_list(&reply))
    }

    async fn refresh(&mut self) -> Result<(), Error> {
        self.list = self.fetch("GetSoundlist()").await?;
        self.listed = Some(Instant::now());
        Ok(())
    }

    async fn poll(&mut self) {
        let Ok(count) = self.request("GetSoundFileCount()").await else { return };
        let same = count.trim().parse() == Ok(self.list.len());
        if !same || self.listed.is_none_or(|t| t.elapsed() > LIST_AGE) {
            let _ = self.refresh().await;
        }
    }

    fn publish(&self) {
        // Was aus dem Sounds-Ordner kommt, steht im Soundboard schon oben.
        let own: HashSet<String> = list_sounds(&self.dir).iter().map(|f| path_key(&self.dir.join(f).to_string_lossy())).collect();
        let mut seen = own;
        publish(&self.out, &State {
            status: self.status,
            mic: self.options.mic,
            monitor: self.options.monitor,
            sounds: self.list.iter().filter(|s| seen.insert(path_key(&s.url))).collect(),
        });
    }

    fn stopped_since(&self, press: u64) -> bool {
        self.stops.load(Ordering::SeqCst) != press
    }

    fn find(&self, key: &str) -> Option<u32> {
        self.list.iter().find(|s| path_key(&s.url) == key).map(|s| s.index)
    }

    /// Nummer eines Sounds. Verschiebt man in Soundpad etwas, ändern sich die Nummern;
    /// deshalb wird der gemerkte Platz kurz geprüft, damit nie der falsche Sound läuft.
    async fn locate(&mut self, key: &str) -> Result<Option<u32>, Error> {
        if let Some(i) = self.find(key) {
            let now = self.fetch(&format!("GetSoundlist({i},{i})")).await?;
            if now.iter().any(|s| s.index == i && path_key(&s.url) == key) {
                return Ok(Some(i));
            }
        }
        self.refresh().await?;
        Ok(self.find(key))
    }

    async fn add(&mut self, path: &str, key: &str) -> Result<u32, Error> {
        let missing = || Error::Failed("Soundpad hat die Datei nicht in seine Liste übernommen".into());
        if self.lost.contains(key) {
            return Err(missing());
        }
        self.command(&add_command(path)?).await?;
        for wait in [0, 50, 150, 300] {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            self.refresh().await?;
            if let Some(i) = self.find(key) {
                return Ok(i);
            }
        }
        self.lost.insert(key.into());
        Err(missing())
    }

    async fn play(&mut self, path: &str, may_add: bool, press: u64) -> Result<(), Error> {
        // Hängt Soundpad, nicht bei jedem Druck neu warten: poll() merkt, wenn es wieder geht.
        if self.status == "stuck" {
            return Err(Error::Timeout);
        }
        let key = path_key(path);
        let index = match self.locate(&key).await? {
            Some(i) => i,
            None if self.stopped_since(press) => return Ok(()),
            None if may_add => self.add(path, &key).await?,
            None => return Err(Error::Failed("Diesen Sound gibt es in Soundpad nicht mehr".into())),
        };
        if self.stopped_since(press) {
            return Ok(());
        }
        let Options { mic, monitor } = self.options;
        // Ohne Mikrofon muss man ihn wenigstens selbst hören.
        self.command(&format!("DoPlaySound({index}, {}, {mic})", monitor || !mic)).await
    }

    async fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Options(o) => self.options = o,
            Cmd::Stop => match self.command("DoStopSound()").await {
                Err(e @ Error::Timeout) => drop(self.errors.send(e.to_string())),
                // Nicht offen oder nichts zu stoppen: keine Meldung wert.
                _ => {}
            },
            Cmd::Url(url, press) => {
                if self.stopped_since(press) {
                    return;
                }
                if let Err(e) = self.play(&url, false, press).await {
                    let _ = self.errors.send(match e {
                        Error::Failed(_) => e.to_string(),
                        _ => format!("{e}. Sounds aus Soundpad gehen nur, solange es läuft."),
                    });
                }
            }
            Cmd::File(file, press) => {
                if self.stopped_since(press) {
                    return;
                }
                // Nur Dateien aus dem Sounds-Ordner, keine Pfade nach außen.
                if !list_sounds(&self.dir).contains(&file) {
                    let _ = self.errors.send(format!("Sound \"{file}\" nicht gefunden"));
                    return;
                }
                let path = self.dir.join(&file).to_string_lossy().into_owned();
                let Err(e) = self.play(&path, true, press).await else { return };
                if self.stopped_since(press) {
                    return;
                }
                let _ = self.local.send(SoundCmd::Play(file));
                let _ = self.errors.send(match e {
                    Error::Offline => "Die anderen hören den Sound nicht, weil Soundpad nicht läuft. Starte Soundpad am PC.".into(),
                    e => format!("Die anderen hören den Sound nicht: {e}."),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::net::windows::named_pipe::ServerOptions;

    #[test]
    fn parses_soundpad_list() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Soundlist>
  <Sound index="1" url="C:\a &amp; b\x&#39;y &#x263A;.mp3" artist="" title="A &lt;b&gt; &quot;c&quot;" duration="0:01" tag="Q&amp;amp;"/>
  <Sound title='einfach > ok' url='D:\t.wav' neu="?" index='7'></Sound>
  <Sound index="3" url="C:\ohne titel.ogg" title=""/>
  <Sound index="kaputt" url="C:\x.mp3"/>
  <Sound index="4"/>
  <Sound index="5" url="C:\abgeschnitten
</Soundlist>"#;
        let s = |index, url: &str, title: &str| Sound { index, url: url.into(), title: title.into() };
        assert_eq!(parse_list(xml), [
            s(1, r"C:\a & b\x'y ☺.mp3", r#"A <b> "c""#),
            s(7, r"D:\t.wav", "einfach > ok"),
            s(3, r"C:\ohne titel.ogg", "ohne titel"),
        ]);
        assert_eq!(parse_list("<Soundlist/>"), []);
        assert_eq!(parse_list(""), []);
    }

    #[test]
    fn unescape_keeps_broken_entities() {
        assert_eq!(unescape("a & b &quatsch; &#xZZ; &amp;lt; ä&"), "a & b &quatsch; &#xZZ; &lt; ä&");
    }

    #[test]
    fn detects_end_of_reply() {
        assert!(!complete("GetSoundlist()", b"<Soundlist><Sound index"));
        assert!(complete("GetSoundlist()", b"<Soundlist>\n</Soundlist>\n"));
        assert!(complete("GetSoundlist()", b"R-404"));
        assert!(!complete("DoStopSound()", b"R-2"));
        assert!(complete("GetSoundFileCount()", b"4"));
    }

    #[test]
    fn paths_cannot_break_out() {
        assert!(add_command("C:\\a\", 1)DoStopSound(\".mp3").is_err());
        assert!(add_command("C:\\a\n.mp3").is_err());
        assert_eq!(add_command(r"C:\a (1), b.mp3").unwrap(), r#"DoAddSound("C:\a (1), b.mp3")"#);
        assert_eq!(path_key(r"\\?\C:/Ä/B.MP3"), r"c:\ä\b.mp3");
    }

    /// Nachgebautes Soundpad.
    #[derive(Default)]
    struct Fake {
        urls: Vec<String>,
        log: Vec<String>,
        hang: bool,
        /// DoAddSound meldet Erfolg, trägt aber nichts ein.
        forgetful: bool,
    }

    impl Fake {
        fn reply(&mut self, cmd: &str) -> String {
            self.log.push(cmd.into());
            let args = cmd.split_once('(').unwrap().1.strip_suffix(')').unwrap();
            if cmd.starts_with("GetSoundFileCount") {
                return self.urls.len().to_string();
            }
            if cmd.starts_with("GetSoundlist") {
                let only: Option<usize> = args.split(',').next().and_then(|n| n.parse().ok());
                let rows: String = self.urls.iter().enumerate()
                    .filter(|(i, _)| only.is_none_or(|o| o == i + 1))
                    .map(|(i, u)| format!("  <Sound index=\"{}\" url=\"{}\" title=\"\"/>\n", i + 1, u.replace('&', "&amp;")))
                    .collect();
                return if rows.is_empty() { "<Soundlist/>".into() } else { format!("<Soundlist>\n{rows}</Soundlist>") };
            }
            if cmd.starts_with("DoAddSound") && !self.forgetful {
                self.urls.push(args.trim_matches('"').into());
            }
            "R-200".into()
        }
    }

    struct Setup {
        fake: Arc<Mutex<Fake>>,
        handle: Handle,
        local: smpsc::Receiver<SoundCmd>,
        errors: broadcast::Receiver<String>,
        out: watch::Receiver<Arc<str>>,
        dir: PathBuf,
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Setup {
        /// Alle Befehle, die etwas verändern.
        fn done(&self) -> Vec<String> {
            self.fake.lock().unwrap().log.iter().filter(|c| c.starts_with("Do")).cloned().collect()
        }
        async fn wait(&self, n: usize) -> Vec<String> {
            for _ in 0..300 {
                if self.done().len() >= n {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            self.done()
        }
        async fn status(&mut self, want: &str) {
            let want = format!("\"status\":\"{want}\"");
            let ok = tokio::time::timeout(Duration::from_secs(5), self.out.wait_for(|s| s.contains(&want))).await;
            assert!(ok.is_ok(), "{want}");
        }
        async fn error(&mut self) -> String {
            tokio::time::timeout(Duration::from_secs(5), self.errors.recv()).await.unwrap().unwrap()
        }
        fn path(&self, file: &str) -> String {
            self.dir.join(file).to_string_lossy().into_owned()
        }
    }

    /// Startet Anbindung und (falls `online`) das falsche Soundpad auf einer eigenen Pipe.
    fn setup(name: &str, online: bool, fill: impl FnOnce(&Path) -> Fake) -> Setup {
        let id = format!("raku-test-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["a.mp3", "B & c (1).wav"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let fake = Arc::new(Mutex::new(fill(&dir)));
        let pipe = format!(r"\\.\pipe\{id}");
        if online {
            let mut server = ServerOptions::new().first_pipe_instance(true).create(&pipe).unwrap();
            let (fake, pipe) = (fake.clone(), pipe.clone());
            tokio::spawn(async move {
                loop {
                    server.connect().await.unwrap();
                    let next = ServerOptions::new().create(&pipe).unwrap();
                    let mut conn = std::mem::replace(&mut server, next);
                    let fake = fake.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        while let Ok(n @ 1..) = conn.read(&mut buf).await {
                            let cmd = String::from_utf8_lossy(&buf[..n]).into_owned();
                            if fake.lock().unwrap().hang {
                                std::future::pending::<()>().await;
                            }
                            let reply = fake.lock().unwrap().reply(&cmd);
                            // In Stücken wie bei langen Listen.
                            for part in reply.as_bytes().chunks(40) {
                                let _ = conn.write_all(part).await;
                                tokio::task::yield_now().await;
                            }
                        }
                    });
                }
            });
        }
        let (local_tx, local) = smpsc::channel();
        let (out_tx, out) = watch::channel::<Arc<str>>("null".into());
        let errors = broadcast::channel(16).0;
        let rx = errors.subscribe();
        let options = Options { mic: true, monitor: true };
        let handle = start_on(pipe, Duration::from_millis(300), dir.clone(), options, out_tx, local_tx, errors);
        Setup { fake, handle, local, errors: rx, out, dir }
    }

    #[tokio::test]
    async fn plays_existing_and_survives_reordering() {
        let mut s = setup("play", true, |dir| Fake {
            urls: vec![r"C:\lib\x.mp3".into(), dir.join("A.MP3").to_string_lossy().to_uppercase()],
            ..Fake::default()
        });
        s.status("ok").await;
        // Eigene Dateien stehen nicht doppelt in der Bibliothek.
        let state: serde_json::Value = serde_json::from_str(&s.out.borrow()).unwrap();
        assert_eq!(state["sounds"], serde_json::json!([{ "url": r"C:\lib\x.mp3", "title": "x" }]));

        s.handle.play_file("a.mp3".into());
        assert_eq!(s.wait(1).await, ["DoPlaySound(2, true, true)"]);

        s.fake.lock().unwrap().urls.reverse();
        s.handle.options(Options { mic: true, monitor: false });
        s.handle.play_file("a.mp3".into());
        assert_eq!(s.wait(2).await[1], "DoPlaySound(1, false, true)");

        s.handle.options(Options { mic: false, monitor: false });
        s.handle.play_url(r"c:\LIB\x.mp3".into());
        assert_eq!(s.wait(3).await[2], "DoPlaySound(2, true, false)");

        // Fremde Pfade werden weder gespielt noch hinzugefügt.
        s.handle.play_url(r"C:\fremd.mp3".into());
        assert!(s.error().await.contains("nicht mehr"));
        s.handle.play_file(r"..\fremd.mp3".into());
        assert!(s.error().await.contains("nicht gefunden"));
        assert_eq!(s.done().len(), 3);
        assert!(s.local.try_recv().is_err());
    }

    #[tokio::test]
    async fn adds_missing_file_once_then_plays() {
        let s = setup("add", true, |_| Fake { urls: vec![r"C:\lib\x.mp3".into()], ..Fake::default() });
        let file = "B & c (1).wav";
        s.handle.play_file(file.into());
        s.handle.play_file(file.into());
        let add = format!("DoAddSound(\"{}\")", s.path(file));
        assert_eq!(s.wait(3).await, [add.as_str(), "DoPlaySound(2, true, true)", "DoPlaySound(2, true, true)"]);
        assert!(s.local.try_recv().is_err());
    }

    #[tokio::test]
    async fn does_not_add_again_when_entry_never_shows_up() {
        let mut s = setup("lost", true, |_| Fake { forgetful: true, ..Fake::default() });
        for _ in 0..2 {
            s.handle.play_file("a.mp3".into());
            assert!(s.error().await.contains("nicht in seine Liste"));
            assert!(matches!(s.local.try_recv(), Ok(SoundCmd::Play(f)) if f == "a.mp3"));
        }
        assert_eq!(s.done().len(), 1);
    }

    #[tokio::test]
    async fn stop_reaches_soundpad_and_cancels_queued_presses() {
        let s = setup("stop", true, |_| Fake::default());
        s.handle.play_file("a.mp3".into());
        s.handle.stop();
        assert_eq!(s.wait(1).await, ["DoStopSound()"]);
        assert!(s.local.try_recv().is_err());
    }

    #[tokio::test]
    async fn hung_soundpad_falls_back_quickly() {
        let mut s = setup("hang", true, |_| Fake { hang: true, ..Fake::default() });
        let start = Instant::now();
        for _ in 0..5 {
            s.handle.play_file("a.mp3".into());
        }
        for _ in 0..5 {
            assert!(s.error().await.contains("antwortet nicht"));
            assert!(matches!(s.local.try_recv(), Ok(SoundCmd::Play(_))));
        }
        assert!(start.elapsed() < Duration::from_millis(1200), "{:?}", start.elapsed());
        s.status("stuck").await;
        s.fake.lock().unwrap().hang = false;
        s.status("ok").await;
    }

    #[tokio::test]
    async fn unreachable_soundpad_plays_locally() {
        let mut s = setup("off", false, |_| Fake::default());
        s.handle.play_file("a.mp3".into());
        assert!(s.error().await.contains("weil Soundpad nicht läuft"));
        assert!(matches!(s.local.try_recv(), Ok(SoundCmd::Play(f)) if f == "a.mp3"));
        s.handle.play_url(r"C:\lib\x.mp3".into());
        assert!(s.error().await.starts_with("Soundpad läuft nicht"));
        assert!(s.local.try_recv().is_err());
        s.status("off").await;
    }

    #[tokio::test]
    async fn waits_for_busy_pipe() {
        let pipe = format!(r"\\.\pipe\raku-test-busy-{}", std::process::id());
        let mut server = ServerOptions::new().max_instances(1).create(&pipe).unwrap();
        let blocker = ClientOptions::new().open(&pipe).unwrap();
        assert_eq!(request(&pipe, "GetSoundFileCount()", Duration::from_millis(100)).await, Err(Error::Timeout));
        let (name, limit) = (pipe.clone(), Duration::from_secs(3));
        let waiting = tokio::spawn(async move { request(&name, "GetSoundFileCount()", limit).await });
        tokio::time::sleep(Duration::from_millis(60)).await;
        drop(blocker);
        server.disconnect().unwrap();
        server.connect().await.unwrap();
        let mut buf = [0u8; 64];
        let n = server.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"GetSoundFileCount()");
        server.write_all(b"12").await.unwrap();
        assert_eq!(waiting.await.unwrap(), Ok("12".into()));
    }
}
