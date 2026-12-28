//! Mischpult: Lautstärke, Mute und Pegel der Geräte und Apps.

use serde::Serialize;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

pub enum Cmd {
    Volume(String, f32),
    Mute(String, bool),
    ToggleMute(String),
    /// Mikrofon stumm, solange gehalten; danach wieder wie vorher.
    Censor(bool),
}

type Topic = watch::Sender<Arc<str>>;

/// Ausdrücklich gewählte Geräte; None = Standardgerät.
#[derive(Clone, Default)]
pub struct Selection {
    pub mic: Option<String>,
    pub out: Option<String>,
}

pub fn start(select: Arc<Mutex<Selection>>, mixer: Topic, meters: Topic, icons: Topic, devices: Topic) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    std::thread::spawn(move || {
        let _ = (select, mixer, meters, icons, devices);
        while rx.recv().is_ok() {}
    });
    tx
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
