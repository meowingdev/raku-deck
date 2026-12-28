//! Raku-Mikrofon: ein virtuelles Mikrofon für Discord und OBS.
//!
//! Null-Sink `raku_mic_in` nimmt alles auf, was hineinspielt (verzögerte Stimme, Piep, Sounds),
//! PipeWire mischt es. Die Remap-Source `raku_mic` macht daraus ein Mikrofon, das Programme
//! als „Raku-Mikrofon“ zur Auswahl haben.

use crate::pulse::Pulse;
use std::sync::Mutex;

pub const SINK: &str = "raku_mic_in";
pub const SOURCE: &str = "raku_mic";
/// Steht in den Argumenten jedes Moduls, das Raku Deck lädt. So findet ein neuer Start die
/// Reste eines abgestürzten.
pub const MARK: &str = "raku_deck=1";
/// Eigene Markierung fürs Mithören: Umbauen des Raku-Mikrofons lässt es in Ruhe.
pub const MONITOR_MARK: &str = "raku_deck_monitor=1";

fn ours(args: &str) -> bool {
    args.split_whitespace().any(|a| a == MARK || a == format!("sink_name={SINK}") || a == format!("source_name={SOURCE}"))
}

/// Räumt alte Reste ab und legt das Raku-Mikrofon neu an.
pub fn ensure(p: &Pulse) -> Result<(), String> {
    remove(p);
    p.load_module(
        "module-null-sink",
        &format!("sink_name={SINK} sink_properties=device.description=\"Raku-Mikrofon (Eingang)\" rate=48000 channels=2 {MARK}"),
    )?;
    p.load_module(
        "module-remap-source",
        &format!("master={SINK}.monitor source_name={SOURCE} source_properties=device.description=Raku-Mikrofon {MARK}"),
    )
    .map(drop)
    .inspect_err(|_| remove(p))
}

/// Entfernt das Raku-Mikrofon samt Stimme. Zuerst, was daran hängt.
pub fn remove(p: &Pulse) {
    unload(p, ours);
}

/// Entfernt alles, was Raku Deck am Audio-Server angelegt hat, auch das Mithören: beim Start
/// (Reste eines Absturzes) und beim Beenden.
pub fn remove_all(p: &Pulse) {
    unload(p, |a| ours(a) || a.split_whitespace().any(|w| w == MONITOR_MARK));
}

fn unload(p: &Pulse, pick: impl Fn(&str) -> bool) {
    let Ok(all) = p.modules() else { return };
    let mut mine: Vec<_> = all.into_iter().filter(|(_, _, a)| pick(a)).collect();
    // Loopbacks und Remap vor dem Null-Sink, sonst werden sie erst umgehängt.
    mine.sort_by_key(|(_, n, _)| n == "module-null-sink");
    for (i, _, _) in mine {
        let _ = p.unload_module(i);
    }
}

/// Nur ein vorhandenes, echtes Mikrofon darf ins Raku-Mikrofon. Das Raku-Mikrofon selbst
/// (etwa als Standard-Eingang gewählt) gäbe eine Rückkopplung.
fn real_mic(name: &str, sources: &[String]) -> Result<(), String> {
    if name == SOURCE || name.starts_with(SINK) {
        return Err("Bitte ein echtes Mikrofon als Quelle wählen".into());
    }
    if !sources.iter().any(|s| s == name) {
        return Err(format!("Mikrofon „{name}“ nicht gefunden"));
    }
    Ok(())
}

/// Stimme ohne Verzögerung ins Raku-Mikrofon.
pub fn passthrough(p: &Pulse, mic: Option<&str>) -> Result<u32, String> {
    let source = match mic {
        Some(m) => m.to_string(),
        None => p.defaults()?.1,
    };
    let sources: Vec<String> = p.sources()?.into_iter().map(|n| n.name).collect();
    real_mic(&source, &sources)?;
    p.load_module(
        "module-loopback",
        &format!("source={source} sink={SINK} latency_msec=20 source_dont_move=true sink_dont_move=true sink_input_properties=media.name=raku_deck_voice {MARK}"),
    )
}

#[derive(Default)]
struct State {
    /// Null-Sink und Remap-Source existieren (von diesem Prozess angelegt)
    ready: bool,
    /// Loopback-Modul und von welchem Mikrofon
    passthrough: Option<(u32, Option<String>)>,
}

/// Hält das Raku-Mikrofon im gewünschten Zustand und baut nur um, was sich ändert.
pub struct RakuMic {
    pulse: Option<Pulse>,
    state: Mutex<State>,
}

impl RakuMic {
    pub fn new(pulse: Option<Pulse>) -> Self {
        RakuMic { pulse, state: Mutex::default() }
    }

    #[cfg(test)]
    pub fn ready(&self) -> bool {
        self.state.lock().unwrap().ready
    }

    /// `want`: Das Raku-Mikrofon soll da sein. `passthrough`: Stimme direkt durchreichen,
    /// von diesem Mikrofon (None = Standard); None, wenn Auspiepen die Stimme liefert.
    pub fn apply(&self, want: bool, passthrough: Option<Option<String>>) -> Result<(), String> {
        let p = self.pulse.as_ref().ok_or("Kein Audio-Server. Läuft pipewire-pulse?")?;
        let mut s = self.state.lock().unwrap();
        if !want {
            if s.ready || s.passthrough.is_some() {
                remove(p);
            }
            *s = State::default();
            return Ok(());
        }
        // Von außen entfernt (z. B. Neustart von PipeWire)? Dann neu anlegen.
        let present = s.ready && p.sources()?.iter().any(|n| n.name == SOURCE);
        if !present {
            ensure(p)?;
            *s = State { ready: true, passthrough: None };
        }
        let wanted = passthrough.map(|m| m.filter(|m| !m.is_empty()));
        if s.passthrough.as_ref().map(|(_, m)| m) != wanted.as_ref() {
            if let Some((i, _)) = s.passthrough.take() {
                let _ = p.unload_module(i);
            }
            if let Some(mic) = wanted {
                s.passthrough = Some((self::passthrough(p, mic.as_deref())?, mic));
            }
        }
        Ok(())
    }

    /// Beim Beenden: nichts zurücklassen.
    pub fn shutdown(&self) {
        if let Some(p) = &self.pulse {
            remove_all(p);
        }
        *self.state.lock().unwrap() = State::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn count(p: &Pulse) -> usize {
        p.sources().unwrap().iter().filter(|n| n.name == SOURCE).count()
    }

    #[test]
    fn only_real_microphones_feed_the_raku_mic() {
        let sources = ["alsa_input.usb-mic".to_string(), SOURCE.to_string()];
        assert_eq!(real_mic("alsa_input.usb-mic", &sources), Ok(()));
        // Standard-Eingang ist das Raku-Mikrofon selbst: Schleife
        assert!(real_mic(SOURCE, &sources).unwrap_err().contains("echtes Mikrofon"));
        assert!(real_mic("raku_mic_in.monitor", &sources).is_err());
        // Unbekannt (oder ein Versuch, Modul-Argumente einzuschleusen)
        assert!(real_mic("x sink=raku_mic_in", &sources).is_err());
    }

    #[test]
    #[ignore = "braucht PipeWire, legt kurz das Raku-Mikrofon an"]
    fn ensure_is_idempotent() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        let p = crate::pulse::connect().unwrap();
        ensure(&p).unwrap();
        ensure(&p).unwrap();
        assert_eq!(count(&p), 1);
        // Neue Geräte bekommen sonst gern 50 %: Discord hörte die Stimme dann viel zu leise.
        let sink = p.sinks().unwrap().into_iter().find(|n| n.name == SINK).unwrap();
        let source = p.sources().unwrap().into_iter().find(|n| n.name == SOURCE).unwrap();
        assert_eq!((sink.volume, sink.mute, source.volume, source.mute), (1.0, false, 1.0, false));
        assert!(p.sinks().unwrap().iter().any(|n| n.name == SINK));
        remove(&p);
        assert_eq!(count(&p), 0);
        assert!(p.sinks().unwrap().iter().all(|n| n.name != SINK));
    }

    #[test]
    #[ignore = "braucht PipeWire, legt kurz das Raku-Mikrofon an"]
    fn stale_modules_are_cleaned() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        let p = crate::pulse::connect().unwrap();
        // Wie nach einem Absturz: Module da, niemand kennt ihre Nummern.
        p.load_module("module-null-sink", "sink_name=raku_mic_in raku_deck=1").unwrap();
        p.load_module("module-null-sink", "sink_name=raku_leftover raku_deck=1").unwrap();
        ensure(&p).unwrap();
        assert_eq!(p.sinks().unwrap().iter().filter(|n| n.name == SINK).count(), 1);
        assert!(p.sinks().unwrap().iter().all(|n| n.name != "raku_leftover"));
        remove(&p);
    }

    #[test]
    #[ignore = "braucht PipeWire, legt kurz das Raku-Mikrofon an"]
    fn monitoring_survives_raku_mic_changes() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        let p = crate::pulse::connect().unwrap();
        let ears = p.load_module("module-null-sink", &format!("sink_name=raku_test_monitor_ears {MONITOR_MARK}")).unwrap();
        let mic = RakuMic::new(Some(p.clone()));
        mic.apply(true, Some(None)).unwrap();
        mic.apply(false, None).unwrap();
        assert!(p.modules().unwrap().iter().any(|(i, _, _)| *i == ears), "Mithören wurde mit abgeräumt");
        // Beim Start nach einem Absturz verschwindet alles.
        remove_all(&p);
        assert!(p.modules().unwrap().iter().all(|(i, _, _)| *i != ears));
    }

    #[test]
    #[ignore = "braucht PipeWire, legt kurz das Raku-Mikrofon an"]
    fn route_follows_settings() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        let p = crate::pulse::connect().unwrap();
        let mic = RakuMic::new(Some(p.clone()));
        mic.apply(false, None).unwrap();
        assert!(!mic.ready() && count(&p) == 0);
        mic.apply(true, Some(None)).unwrap();
        assert!(mic.ready() && count(&p) == 1);
        let loops = |p: &Pulse| p.modules().unwrap().iter().filter(|(_, n, a)| n == "module-loopback" && a.contains("raku_deck=1")).count();
        assert_eq!(loops(&p), 1, "Stimme ohne Verzögerung durchreichen");
        // Gleicher Stand: nichts wird neu aufgebaut.
        let before = p.modules().unwrap();
        mic.apply(true, Some(None)).unwrap();
        assert_eq!(p.modules().unwrap().len(), before.len());
        mic.apply(true, None).unwrap();
        assert_eq!(loops(&p), 0, "Auspiepen übernimmt die Stimme");
        mic.apply(false, None).unwrap();
        assert_eq!(count(&p), 0);
    }
}
