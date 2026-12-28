//! Startet das echte Programm. Braucht PipeWire: cargo test --test startup -- --ignored --test-threads=1

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn pactl(args: &[&str]) -> String {
    String::from_utf8(Command::new("pactl").args(args).output().unwrap().stdout).unwrap()
}

fn modules() -> String {
    pactl(&["list", "short", "modules"])
}

/// Beendet das Deck auch, wenn eine Prüfung scheitert.
struct Deck(Option<Child>);

impl Drop for Deck {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() {
            stop(c);
        }
    }
}

fn deck(dir: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_raku-deck"))
        .env("RAKU_DATA", dir)
        .env("RAKU_NO_BROWSER", "1")
        .env("RAKU_BIND", "127.0.0.1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(5), "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn data(port: u16, sound_mic: bool) -> std::path::PathBuf {
    let n = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("raku-startup-{n}"));
    std::fs::create_dir_all(&d).unwrap();
    let cfg = format!(r#"{{"token":"t","port":{port},"sound_mic":{sound_mic},"buttons":[]}}"#);
    std::fs::write(d.join("deck.json"), cfg).unwrap();
    d
}

fn stop(mut c: Child) {
    let _ = Command::new("kill").args(["-TERM", &c.id().to_string()]).status();
    let _ = c.wait();
}

#[test]
#[ignore = "braucht PipeWire, legt kurz das Raku-Mikrofon an"]
fn second_start_leaves_the_first_alone() {
    let d = data(7398, true);
    let mut first = Deck(Some(deck(&d)));
    wait_for("erstes Deck legt das Raku-Mikrofon an", || modules().contains("module-loopback") && pactl(&["list", "short", "sources"]).contains("raku_mic"));
    // Modulnummern vergibt pipewire-pulse neu, Knotennummern zählen weiter: Neu angelegt hieße neue Nummer.
    let ours = || pactl(&["list", "short", "sinks"]).lines().find(|l| l.contains("raku_mic_in")).map(|l| l.split('\t').next().unwrap().to_string());
    let before = ours();
    // Gleicher Port: Der zweite Start muss aufgeben, ohne etwas anzufassen.
    let mut second = deck(&d);
    let status = second.wait().unwrap();
    assert!(!status.success());
    std::thread::sleep(Duration::from_millis(300));
    let after = ours();
    stop(first.0.take().unwrap());
    assert_eq!(after, before, "zweiter Start hat Module des ersten entfernt");
    wait_for("Beenden räumt ab", || !modules().contains("raku_deck=1"));
}

#[test]
#[ignore = "braucht PipeWire, legt kurz Module an"]
fn crash_leftovers_go_even_without_raku_mic() {
    // Wie nach einem Absturz: ein Rest mit der Markierung, Raku-Mikrofon aus.
    let idx = pactl(&["load-module", "module-null-sink", "sink_name=raku_leftover_startup", "raku_deck=1"]);
    let d = data(7397, false);
    let _c = Deck(Some(deck(&d)));
    wait_for("Rest wird beim Start abgeräumt", || !modules().contains("raku_leftover_startup"));
    let _ = pactl(&["unload-module", idx.trim()]);
}

#[test]
#[ignore = "braucht PipeWire, legt kurz das Raku-Mikrofon an"]
fn raku_mic_comes_back_when_it_vanishes() {
    let d = data(7393, true);
    let _c = Deck(Some(deck(&d)));
    let present = || pactl(&["list", "short", "sources"]).contains("raku_mic\t");
    wait_for("Raku-Mikrofon ist da", present);
    // Wie nach einem Neustart von PipeWire: alles Angelegte ist weg.
    for l in modules().lines().filter(|l| l.contains("raku_deck=1")) {
        let _ = pactl(&["unload-module", l.split('\t').next().unwrap()]);
    }
    wait_for("Raku-Mikrofon kommt zurück", present);
    wait_for("Stimme läuft wieder hinein", || modules().lines().any(|l| l.contains("module-loopback") && l.contains("raku_deck_voice")));
}
