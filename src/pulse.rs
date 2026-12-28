//! Verbindung zum Audio-Server (pipewire-pulse): Geräte, Apps, Lautstärke, Module, Pegel.
//!
//! Ein eigener Thread besitzt Mainloop und Context; alle anderen schicken ihm Aufträge.
//! So braucht niemand Sperren um die Pulse-Objekte, die selbst nicht Send sind.

use libpulse_binding::callbacks::ListResult;
use libpulse_binding::context::{Context, FlagSet as ContextFlags, State};
use libpulse_binding::def::BufferAttr;
use libpulse_binding::mainloop::standard::Mainloop;
use libpulse_binding::proplist::{Proplist, properties};
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::{FlagSet as StreamFlags, PeekResult, Stream};
use libpulse_binding::time::MicroSeconds;
use libpulse_binding::volume::{ChannelVolumes, Volume};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::Arc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(2);
const SLOW: &str = "Audio-Server antwortet nicht";

#[derive(Clone, Debug)]
pub struct Node {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub channels: u8,
    pub volume: f32,
    pub mute: bool,
    /// Nur bei Ausgängen: Name der Quelle, die mithört
    pub monitor: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub index: u32,
    /// Sink bzw. Source, an der der Strom hängt
    pub target: u32,
    pub pid: Option<u32>,
    pub app_name: String,
    pub icon_name: Option<String>,
    pub binary: Option<String>,
    pub media_name: String,
    pub channels: u8,
    pub volume: f32,
    pub mute: bool,
}

/// Was sich lauter, leiser oder stumm schalten lässt; mit der Kanalzahl, die der Server erwartet.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Sink(String, u8),
    Source(String, u8),
    SinkInput(u32, u8),
}

type Job = Box<dyn FnOnce(&mut Loop) + Send>;

struct Loop {
    ctx: Context,
    peaks: HashMap<u64, Rc<RefCell<Stream>>>,
}

/// Billig zu klonen; alle Klone sprechen mit demselben Thread.
#[derive(Clone)]
pub struct Pulse {
    jobs: Sender<Job>,
    next: Arc<AtomicU64>,
    /// Zählt die Verbindungen; ändert es sich, sind Pegel-Ströme und Module des Servers weg.
    generation: Arc<AtomicU64>,
}

/// Verbindet einen neuen Context und wartet, bis er bereit ist oder scheitert.
fn open(ml: &mut Mainloop) -> Result<Context, String> {
    let none = || "Kein Audio-Server. Läuft pipewire-pulse?".to_string();
    let mut props = Proplist::new().ok_or_else(none)?;
    let _ = props.set_str(properties::APPLICATION_NAME, "Raku Deck");
    let _ = props.set_str(properties::APPLICATION_ICON_NAME, "audio-card");
    let mut ctx = Context::new_with_proplist(ml, "Raku Deck", &props).ok_or_else(none)?;
    ctx.connect(None, ContextFlags::NOFLAGS, None).map_err(|_| none())?;
    loop {
        ml.iterate(true);
        match ctx.get_state() {
            State::Ready => return Ok(ctx),
            State::Failed | State::Terminated => return Err(none()),
            _ => {}
        }
    }
}

/// Arbeitet Aufträge ab, bis die Verbindung reißt (true) oder niemand mehr fragt (false).
fn serve(ml: &mut Mainloop, l: &mut Loop, rx: &Receiver<Job>) -> bool {
    loop {
        loop {
            match rx.try_recv() {
                Ok(job) => job(l),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        // Wartet höchstens 5 ms auf Ereignisse des Servers, dann kommen wieder Aufträge dran.
        let alive = ml.prepare(Some(MicroSeconds(5_000))).is_ok() && ml.poll().is_ok() && ml.dispatch().is_ok();
        if !alive || !matches!(l.ctx.get_state(), State::Ready) {
            return true;
        }
    }
}

pub fn connect() -> Result<Pulse, String> {
    let (jobs, rx) = channel::<Job>();
    let (ready_tx, ready) = channel::<Result<(), String>>();
    let generation = Arc::new(AtomicU64::new(1));
    let g = generation.clone();
    std::thread::Builder::new()
        .name("pulse".into())
        .spawn(move || {
            let Some(mut ml) = Mainloop::new() else {
                let _ = ready_tx.send(Err("Pulse-Mainloop fehlt".into()));
                return;
            };
            let ctx = match open(&mut ml) {
                Ok(c) => c,
                Err(e) => return drop(ready_tx.send(Err(e))),
            };
            let _ = ready_tx.send(Ok(()));
            let mut l = Loop { ctx, peaks: HashMap::new() };
            // Neustart von PipeWire (Update, Absturz): neu verbinden, statt still tot zu bleiben.
            while serve(&mut ml, &mut l, &rx) {
                eprintln!("Verbindung zum Audio-Server verloren, verbinde neu …");
                l.peaks.clear();
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    // Aufträge aus der Zwischenzeit verwerfen: Wer wartet, bekommt sofort einen Fehler.
                    loop {
                        match rx.try_recv() {
                            Ok(_) => {}
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => return,
                        }
                    }
                    if let Ok(ctx) = open(&mut ml) {
                        l = Loop { ctx, peaks: HashMap::new() };
                        g.fetch_add(1, Relaxed);
                        break;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    ready.recv_timeout(WAIT).map_err(|_| SLOW.to_string())??;
    Ok(Pulse { jobs, next: Arc::new(AtomicU64::new(1)), generation })
}

fn linear(v: &ChannelVolumes) -> f32 {
    ((v.avg().0 as f64 / Volume::NORMAL.0 as f64) as f32 * 1000.0).round() / 1000.0
}

fn volumes(channels: u8, v: f32) -> ChannelVolumes {
    let mut cv = ChannelVolumes::default();
    cv.set(channels.max(1), Volume((Volume::NORMAL.0 as f64 * v.max(0.0) as f64) as u32));
    cv
}

fn text(c: &Option<std::borrow::Cow<str>>) -> String {
    c.as_deref().unwrap_or_default().to_string()
}

fn stream_info(index: u32, target: u32, p: &Proplist, name: &Option<std::borrow::Cow<str>>, channels: u8, v: &ChannelVolumes, mute: bool) -> StreamInfo {
    let get = |k: &str| p.get_str(k).filter(|s| !s.is_empty());
    StreamInfo {
        index,
        target,
        pid: get(properties::APPLICATION_PROCESS_ID).and_then(|p| p.parse().ok()),
        app_name: get(properties::APPLICATION_NAME).unwrap_or_else(|| text(name)),
        icon_name: get(properties::APPLICATION_ICON_NAME),
        binary: get(properties::APPLICATION_PROCESS_BINARY),
        media_name: text(name),
        channels,
        volume: linear(v),
        mute,
    }
}

impl Pulse {
    pub fn generation(&self) -> u64 {
        self.generation.load(Relaxed)
    }

    /// Nummer dieser Verbindung beim Server
    #[cfg(test)]
    fn client_index(&self) -> Result<u32, String> {
        self.ask(|l, tx| {
            let _ = tx.send(l.ctx.get_index().unwrap_or(u32::MAX));
        })
    }

    /// Führt `f` im Pulse-Thread aus und wartet auf das, was es über den Sender schickt.
    fn ask<T: Send + 'static>(&self, f: impl FnOnce(&mut Loop, Sender<T>) + Send + 'static) -> Result<T, String> {
        let (tx, rx) = channel();
        self.jobs.send(Box::new(move |l| f(l, tx))).map_err(|_| SLOW.to_string())?;
        rx.recv_timeout(WAIT).map_err(|_| SLOW.to_string())
    }

    fn done(&self, f: impl FnOnce(&mut Loop, Sender<bool>) + Send + 'static, what: &str) -> Result<(), String> {
        if self.ask(f)? { Ok(()) } else { Err(format!("{what} hat nicht geklappt")) }
    }

    pub fn sinks(&self) -> Result<Vec<Node>, String> {
        self.ask(|l, tx| {
            let mut all = vec![];
            l.ctx.introspect().get_sink_info_list(move |r| match r {
                ListResult::Item(i) => all.push(Node {
                    index: i.index,
                    name: text(&i.name),
                    description: text(&i.description),
                    channels: i.volume.len(),
                    volume: linear(&i.volume),
                    mute: i.mute,
                    monitor: i.monitor_source_name.as_deref().map(str::to_string),
                }),
                ListResult::End | ListResult::Error => drop(tx.send(std::mem::take(&mut all))),
            });
        })
    }

    /// Ohne die Mithör-Quellen der Ausgänge.
    pub fn sources(&self) -> Result<Vec<Node>, String> {
        self.ask(|l, tx| {
            let mut all = vec![];
            l.ctx.introspect().get_source_info_list(move |r| match r {
                ListResult::Item(i) if i.monitor_of_sink.is_none() => all.push(Node {
                    index: i.index,
                    name: text(&i.name),
                    description: text(&i.description),
                    channels: i.volume.len(),
                    volume: linear(&i.volume),
                    mute: i.mute,
                    monitor: None,
                }),
                ListResult::Item(_) => {}
                ListResult::End | ListResult::Error => drop(tx.send(std::mem::take(&mut all))),
            });
        })
    }

    pub fn sink_inputs(&self) -> Result<Vec<StreamInfo>, String> {
        self.ask(|l, tx| {
            let mut all = vec![];
            l.ctx.introspect().get_sink_input_info_list(move |r| match r {
                ListResult::Item(i) => {
                    all.push(stream_info(i.index, i.sink, &i.proplist, &i.name, i.volume.len(), &i.volume, i.mute))
                }
                ListResult::End | ListResult::Error => drop(tx.send(std::mem::take(&mut all))),
            });
        })
    }

    pub fn source_outputs(&self) -> Result<Vec<StreamInfo>, String> {
        self.ask(|l, tx| {
            let mut all = vec![];
            l.ctx.introspect().get_source_output_info_list(move |r| match r {
                ListResult::Item(i) => {
                    all.push(stream_info(i.index, i.source, &i.proplist, &i.name, i.volume.len(), &i.volume, i.mute))
                }
                ListResult::End | ListResult::Error => drop(tx.send(std::mem::take(&mut all))),
            });
        })
    }

    /// Standardausgang und Standardmikrofon
    pub fn defaults(&self) -> Result<(String, String), String> {
        self.ask(|l, tx| {
            l.ctx.introspect().get_server_info(move |i| {
                let _ = tx.send((text(&i.default_sink_name), text(&i.default_source_name)));
            });
        })
    }

    /// `v` von 0 bis 1 wie in pavucontrol; darüber verstärkt.
    pub fn set_volume(&self, t: &Target, v: f32) -> Result<(), String> {
        let t = t.clone();
        self.done(
            move |l, tx| {
                let mut i = l.ctx.introspect();
                let cb = Some(Box::new(move |ok| {
                    let _ = tx.send(ok);
                }) as Box<dyn FnMut(bool)>);
                match &t {
                    Target::Sink(n, c) => drop(i.set_sink_volume_by_name(n, &volumes(*c, v), cb)),
                    Target::Source(n, c) => drop(i.set_source_volume_by_name(n, &volumes(*c, v), cb)),
                    Target::SinkInput(n, c) => drop(i.set_sink_input_volume(*n, &volumes(*c, v), cb)),
                }
            },
            "Lautstärke",
        )
    }

    pub fn set_mute(&self, t: &Target, m: bool) -> Result<(), String> {
        let t = t.clone();
        self.done(
            move |l, tx| {
                let mut i = l.ctx.introspect();
                let cb = Some(Box::new(move |ok| {
                    let _ = tx.send(ok);
                }) as Box<dyn FnMut(bool)>);
                match &t {
                    Target::Sink(n, _) => drop(i.set_sink_mute_by_name(n, m, cb)),
                    Target::Source(n, _) => drop(i.set_source_mute_by_name(n, m, cb)),
                    Target::SinkInput(n, _) => drop(i.set_sink_input_mute(*n, m, cb)),
                }
            },
            "Stummschalten",
        )
    }

    pub fn load_module(&self, name: &str, args: &str) -> Result<u32, String> {
        let (name, args) = (name.to_string(), args.to_string());
        let index = self.ask(move |l, tx| {
            l.ctx.introspect().load_module(&name, &args, move |i| {
                let _ = tx.send(i);
            });
        })?;
        // PA_INVALID_INDEX heißt: Der Server hat das Modul abgelehnt.
        if index == u32::MAX { Err("Audio-Modul ließ sich nicht laden".into()) } else { Ok(index) }
    }

    pub fn unload_module(&self, index: u32) -> Result<(), String> {
        self.done(move |l, tx| drop(l.ctx.introspect().unload_module(index, move |ok| {
                    let _ = tx.send(ok);
                })), "Modul entladen")
    }

    /// Index, Name und Argumente aller geladenen Module
    pub fn modules(&self) -> Result<Vec<(u32, String, String)>, String> {
        self.ask(|l, tx| {
            let mut all = vec![];
            l.ctx.introspect().get_module_info_list(move |r| match r {
                ListResult::Item(i) => all.push((i.index, text(&i.name), text(&i.argument))),
                ListResult::End | ListResult::Error => drop(tx.send(std::mem::take(&mut all))),
            });
        })
    }

    /// Pegel einer Quelle; mit `sink_input` nur der eines App-Stroms an dieser (Mithör-)Quelle.
    pub fn peak(&self, source: &str, sink_input: Option<u32>) -> Result<PeakStream, String> {
        let id = self.next.fetch_add(1, Relaxed);
        let level = Arc::new(AtomicU32::new(0));
        let (source, l2) = (source.to_string(), level.clone());
        let ok = self.ask(move |l, tx| {
            let spec = Spec { format: Format::F32le, channels: 1, rate: 25 };
            let Some(stream) = Stream::new(&mut l.ctx, "Raku Deck Pegel", &spec, None) else {
                let _ = tx.send(false);
                return;
            };
            let stream = Rc::new(RefCell::new(stream));
            let weak = Rc::downgrade(&stream);
            let mut s = stream.borrow_mut();
            if let Some(i) = sink_input {
                let _ = s.set_monitor_stream(i);
            }
            s.set_read_callback(Some(Box::new(move |_| {
                let Some(st) = weak.upgrade() else { return };
                let mut st = st.borrow_mut();
                while let Ok(r) = st.peek() {
                    match r {
                        PeekResult::Empty => break,
                        PeekResult::Hole(_) => {}
                        PeekResult::Data(d) => {
                            let peak = d.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).abs()).fold(0.0, f32::max);
                            l2.store(peak.min(1.0).to_bits(), Relaxed);
                        }
                    }
                    let _ = st.discard();
                }
            })));
            let attr = BufferAttr { maxlength: u32::MAX, tlength: u32::MAX, prebuf: u32::MAX, minreq: u32::MAX, fragsize: 4 };
            let flags = StreamFlags::PEAK_DETECT | StreamFlags::ADJUST_LATENCY | StreamFlags::DONT_MOVE | StreamFlags::DONT_INHIBIT_AUTO_SUSPEND;
            let res = s.connect_record(Some(&source), Some(&attr), flags);
            drop(s);
            if res.is_ok() {
                l.peaks.insert(id, stream);
            }
            let _ = tx.send(res.is_ok());
        })?;
        if !ok {
            return Err("Pegel lässt sich nicht messen".into());
        }
        Ok(PeakStream { id, level, jobs: self.jobs.clone() })
    }
}

/// Misst, solange es lebt.
pub struct PeakStream {
    id: u64,
    level: Arc<AtomicU32>,
    jobs: Sender<Job>,
}

impl PeakStream {
    /// Letzter Spitzenwert von 0 bis 1
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Relaxed))
    }
}

impl Drop for PeakStream {
    fn drop(&mut self) {
        let id = self.id;
        let _ = self.jobs.send(Box::new(move |l| {
            if let Some(s) = l.peaks.remove(&id) {
                let mut s = s.borrow_mut();
                s.set_read_callback(None);
                let _ = s.disconnect();
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "braucht PipeWire, trennt kurz die eigene Verbindung"]
    fn reconnects_after_losing_the_server() {
        let p = connect().unwrap();
        assert!(p.sinks().is_ok());
        let first = p.generation();
        // Wie ein Neustart von pipewire-pulse, nur für diese eine Verbindung.
        let pid = std::process::id().to_string();
        let clients = crate::tools::run("pactl", &["-f", "json", "list", "clients"]).unwrap();
        let all: serde_json::Value = serde_json::from_str(&clients).unwrap();
        // Andere Tests im selben Prozess haben eigene Verbindungen mit gleichem Namen.
        let index = p.client_index().unwrap();
        let me = all.as_array().unwrap().iter().find(|c| c["index"] == index && c["properties"]["application.process.id"] == pid.as_str()).expect("eigener Client");
        let id = me["properties"]["object.id"].as_str().expect("object.id");
        crate::tools::run("pw-cli", &["destroy", id]).unwrap();
        let t = std::time::Instant::now();
        while p.generation() == first || p.sinks().is_err() {
            assert!(t.elapsed() < std::time::Duration::from_secs(5), "keine neue Verbindung");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    #[test]
    #[ignore = "braucht PipeWire"]
    fn lists_default_devices() {
        let p = connect().unwrap();
        let (sink, source) = p.defaults().unwrap();
        assert!(p.sinks().unwrap().iter().any(|n| n.name == sink), "{sink}");
        assert!(p.sources().unwrap().iter().any(|n| n.name == source), "{source}");
        assert!(p.sources().unwrap().iter().all(|n| !n.name.ends_with(".monitor")));
    }

    #[test]
    #[ignore = "braucht PipeWire"]
    fn module_and_volume_round_trip() {
        let p = connect().unwrap();
        // Reste eines abgebrochenen Laufs
        for (i, _, args) in p.modules().unwrap() {
            if args.contains("raku_deck_test=1") {
                p.unload_module(i).unwrap();
            }
        }
        let m = p.load_module("module-null-sink", "sink_name=raku_test raku_deck_test=1").unwrap();
        assert!(p.modules().unwrap().iter().any(|(i, n, _)| *i == m && n == "module-null-sink"));
        let node = p.sinks().unwrap().into_iter().find(|n| n.name == "raku_test").expect("Test-Sink");
        let t = Target::Sink("raku_test".into(), node.channels);
        p.set_volume(&t, 0.37).unwrap();
        p.set_mute(&t, true).unwrap();
        let node = p.sinks().unwrap().into_iter().find(|n| n.name == "raku_test").unwrap();
        assert!((node.volume - 0.37).abs() < 0.01, "{}", node.volume);
        assert!(node.mute);
        let peak = p.peak("raku_test.monitor", None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(peak.level(), 0.0);
        // Ein Ton in den Test-Sink muss am Pegel ankommen.
        let wav = std::env::temp_dir().join("raku_test_tone.wav");
        crate::tools::run("ffmpeg", &["-y", "-v", "error", "-f", "lavfi", "-i", "aevalsrc=0.5*sin(2*PI*440*t):d=1:s=48000", &wav.to_string_lossy()]).unwrap();
        p.set_mute(&t, false).unwrap();
        p.set_volume(&t, 1.0).unwrap();
        let mut play = std::process::Command::new("paplay").args(["--volume=65536", "-d", "raku_test", &wav.to_string_lossy()]).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        let heard = peak.level();
        let _ = play.wait();
        assert!(heard > 0.3, "{heard}");
        drop(peak);
        p.unload_module(m).unwrap();
        assert!(p.sinks().unwrap().iter().all(|n| n.name != "raku_test"));
    }
}
