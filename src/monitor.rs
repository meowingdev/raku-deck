//! Sich selbst hören: spielt das Mikrofon auf den eigenen Kopfhörern ab.
//! Läuft das Raku-Mikrofon, wird dessen Ausgang abgehört, also genau das, was
//! die anderen bekommen, samt Verzögerung und Piep. Nichts wird gespeichert.
//! PipeWire macht das selbst: ein Loopback-Modul von der Quelle zum Ausgang.

use crate::audio::publish;
use crate::censor;
use crate::pulse::{Pulse, Target};
use crate::rakumic;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

const NAME: &str = "raku_deck_monitor";

#[derive(Clone, PartialEq, Debug)]
pub struct Options {
    /// Pulse-Namen; None = Standardgerät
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

fn route_source(o: &Options, censor_running: bool) -> String {
    if o.censored && censor_running {
        return rakumic::SOURCE.into();
    }
    o.mic.clone().unwrap_or_else(|| "@DEFAULT_SOURCE@".into())
}

/// Ins Raku-Mikrofon zurückgespielt gäbe es eine Endlosschleife.
fn route_sink(o: &Options) -> Result<String, &'static str> {
    match &o.out {
        Some(s) if s == rakumic::SINK => Err("no_out"),
        Some(s) => Ok(s.clone()),
        None => Ok("@DEFAULT_SINK@".into()),
    }
}

/// Ein laufendes Loopback und wohin es führt
struct Open {
    module: u32,
    route: (String, String),
}

fn connect(p: &Pulse, source: &str, sink: &str, gain: f32) -> Result<u32, &'static str> {
    if source != "@DEFAULT_SOURCE@" && !p.sources().map_err(|_| "error")?.iter().any(|n| n.name == source) {
        return Err("no_mic");
    }
    if sink != "@DEFAULT_SINK@" && !p.sinks().map_err(|_| "error")?.iter().any(|n| n.name == sink) {
        return Err("no_out");
    }
    let args = format!(
        "source={source} sink={sink} latency_msec=30 source_dont_move=true sink_dont_move=true \
         sink_input_properties=media.name={NAME} source_output_properties=media.name={NAME} {}",
        rakumic::MONITOR_MARK
    );
    let m = p.load_module("module-loopback", &args).map_err(|_| "error")?;
    set_gain(p, gain);
    Ok(m)
}

/// Lautstärke des Abhörens; über 1 verstärkt.
fn set_gain(p: &Pulse, gain: f32) {
    for s in p.sink_inputs().unwrap_or_default().iter().filter(|s| s.media_name == NAME) {
        let _ = p.set_volume(&Target::SinkInput(s.index, s.channels), gain.clamp(0.0, 3.0));
    }
}

pub fn start(mut options: Options, engine: censor::Handle, pulse: Option<Pulse>, state: watch::Sender<Arc<str>>) -> Handle {
    let (tx, rx) = channel();
    let on = Arc::new(AtomicBool::new(false));
    let handle = Handle { tx, on: on.clone() };
    std::thread::spawn(move || {
        let mut open: Option<Open> = None;
        let close = |open: &mut Option<Open>| {
            if let (Some(o), Some(p)) = (open.take(), &pulse) {
                let _ = p.unload_module(o.module);
            }
        };
        loop {
            let active = on.load(Relaxed);
            let status = match &pulse {
                _ if !active => {
                    close(&mut open);
                    "off"
                }
                None => "error",
                // Nicht aufs direkte Mikrofon ausweichen: Das klänge, als wäre alles in Ordnung.
                Some(_) if options.censored && !engine.running() => {
                    close(&mut open);
                    "waiting"
                }
                Some(p) => match route_sink(&options) {
                    Err(why) => {
                        close(&mut open);
                        why
                    }
                    Ok(sink) => {
                        let route = (route_source(&options, engine.running()), sink);
                        // Von außen entfernt oder Gerät weg: neu verbinden.
                        let alive = |o: &Open| p.modules().is_ok_and(|m| m.iter().any(|(i, _, _)| *i == o.module));
                        if open.as_ref().is_some_and(|o| o.route != route || !alive(o)) {
                            close(&mut open);
                        }
                        match &open {
                            Some(_) => "running",
                            None => match connect(p, &route.0, &route.1, options.gain) {
                                Ok(module) => {
                                    open = Some(Open { module, route });
                                    "running"
                                }
                                Err(why) => why,
                            },
                        }
                    }
                },
            };
            publish(&state, &json!({ "on": active, "status": status }));
            let wait = if active { Duration::from_millis(500) } else { Duration::from_secs(3600) };
            match rx.recv_timeout(wait) {
                Ok(Msg::Options(o)) => {
                    if let (Some(p), true) = (&pulse, o.gain != options.gain) {
                        set_gain(p, o.gain);
                    }
                    options = o;
                }
                Ok(Msg::Toggle(v)) => on.store(v.unwrap_or(!active), Relaxed),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    close(&mut open);
                    return;
                }
            }
        }
    });
    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(mic: Option<&str>, out: Option<&str>, censored: bool) -> Options {
        Options { mic: mic.map(Into::into), out: out.map(Into::into), gain: 1.0, censored }
    }

    #[test]
    fn hears_what_the_others_get() {
        assert_eq!(route_source(&o(None, None, true), true), "raku_mic");
        assert_eq!(route_source(&o(Some("x"), None, true), true), "raku_mic");
        assert_eq!(route_source(&o(Some("x"), None, false), false), "x");
        assert_eq!(route_source(&o(None, None, false), false), "@DEFAULT_SOURCE@");
    }

    #[test]
    fn never_back_into_the_raku_mic() {
        assert_eq!(route_sink(&o(None, None, false)), Ok("@DEFAULT_SINK@".into()));
        assert_eq!(route_sink(&o(None, Some("kopfhoerer"), false)), Ok("kopfhoerer".into()));
        assert_eq!(route_sink(&o(None, Some("raku_mic_in"), false)), Err("no_out"));
    }

    #[test]
    #[ignore = "braucht PipeWire, hört kurz das Mikrofon auf einem Test-Ausgang ab"]
    fn loopback_comes_and_goes() {
        let p = crate::pulse::connect().unwrap();
        let sink = p.load_module("module-null-sink", "sink_name=raku_test_ears raku_deck_test=1").unwrap();
        let (state, errors) = (watch::channel::<Arc<str>>("null".into()).0, tokio::sync::broadcast::channel(4).0);
        let engine = censor::start(censor::Options { enabled: false, source: None, delay_ms: 0, tone: censor::Tone::Beep, pitch: 1000, level: 0.1 }, None, watch::channel::<Arc<str>>("null".into()).0, errors);
        let h = start(o(None, Some("raku_test_ears"), false), engine, Some(p.clone()), state.clone());
        let loops = |p: &Pulse| p.modules().unwrap().iter().filter(|(_, n, a)| n == "module-loopback" && a.contains("raku_test_ears")).count();
        h.set(Some(true));
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(loops(&p), 1);
        assert!(state.borrow().contains("running"), "{}", *state.borrow());
        h.set(Some(false));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(loops(&p), 0);
        p.unload_module(sink).unwrap();
    }
}
