//! Verbinden per Freigabe: Ein Gerät aus dem WLAN fragt an, am PC wird erlaubt oder abgelehnt.
//! Es gibt immer nur eine offene Anfrage; nach einer Ablehnung wartet dieselbe IP eine Weile.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

/// So lange wartet eine IP nach einer Ablehnung oder einer abgelaufenen Anfrage.
pub const COOLDOWN: Duration = Duration::from_secs(10);
/// So lange hat man am PC Zeit zum Antworten.
pub const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum Refusal {
    /// Eine andere Anfrage ist noch offen.
    Busy,
    /// Diese IP wurde gerade abgelehnt.
    Wait,
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Busy => "busy",
            Refusal::Wait => "wait",
        }
    }
}

struct Pending {
    id: u64,
    ip: IpAddr,
    answer: oneshot::Sender<bool>,
}

#[derive(Default)]
struct Inner {
    pending: Option<Pending>,
    blocked: HashMap<IpAddr, Instant>,
    next: u64,
}

pub struct Pairing {
    inner: Mutex<Inner>,
    /// Die offene Anfrage für die PC-Seiten, sonst `null`.
    state: watch::Sender<Arc<str>>,
}

/// Höchstens 40 Zeichen, ohne Steuerzeichen.
pub fn device_name(raw: &str) -> String {
    let name: String = raw.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(40).collect();
    if name.is_empty() { "Unbekanntes Gerät".into() } else { name }
}

impl Pairing {
    pub fn new(state: watch::Sender<Arc<str>>) -> Self {
        Pairing { inner: Mutex::default(), state }
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<str>> {
        self.state.subscribe()
    }

    pub fn request(&self, name: &str, ip: IpAddr, now: Instant) -> Result<(u64, oneshot::Receiver<bool>), Refusal> {
        let mut inner = self.inner.lock().unwrap();
        inner.blocked.retain(|_, until| *until > now);
        if inner.blocked.contains_key(&ip) {
            return Err(Refusal::Wait);
        }
        if inner.pending.is_some() {
            return Err(Refusal::Busy);
        }
        inner.next += 1;
        let id = inner.next;
        let (answer, rx) = oneshot::channel();
        inner.pending = Some(Pending { id, ip, answer });
        let shown = serde_json::json!({ "id": id, "name": device_name(name), "ip": ip.to_string() });
        self.state.send_replace(shown.to_string().into());
        Ok((id, rx))
    }

    /// Antwort vom PC; `false`, wenn die Anfrage nicht mehr offen ist.
    pub fn answer(&self, id: u64, allow: bool) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(p) = inner.pending.take_if(|p| p.id == id) else { return false };
        if !allow {
            inner.blocked.insert(p.ip, Instant::now() + COOLDOWN);
        }
        self.state.send_replace("null".into());
        let _ = p.answer.send(allow);
        true
    }

    /// Abgelaufen oder vom Tablet abgebrochen: Platz frei, die IP wartet.
    pub fn expire(&self, id: u64, now: Instant) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(p) = inner.pending.take_if(|p| p.id == id) {
            inner.blocked.insert(p.ip, now + COOLDOWN);
            self.state.send_replace("null".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 168, 0, last])
    }

    fn pairing() -> (Pairing, watch::Receiver<Arc<str>>) {
        let (tx, rx) = watch::channel::<Arc<str>>("null".into());
        (Pairing::new(tx), rx)
    }

    #[test]
    fn one_request_at_a_time() {
        let (p, _) = pairing();
        let now = Instant::now();
        let _first = p.request("Tab", ip(2), now).unwrap();
        assert!(matches!(p.request("Handy", ip(3), now), Err(Refusal::Busy)));
    }

    #[test]
    fn allowing_answers_and_clears_the_request() {
        let (p, state) = pairing();
        let (id, mut answer) = p.request("Galaxy Tab", ip(2), Instant::now()).unwrap();
        let shown: serde_json::Value = serde_json::from_str(&state.borrow()).unwrap();
        assert_eq!(shown["id"], id);
        assert_eq!(shown["name"], "Galaxy Tab");
        assert_eq!(shown["ip"], "192.168.0.2");
        assert!(p.answer(id, true));
        assert_eq!(answer.try_recv(), Ok(true));
        assert_eq!(&**state.borrow(), "null");
        assert!(!p.answer(id, true), "zweimal antworten geht nicht");
    }

    #[test]
    fn denied_ip_waits_but_others_may_ask() {
        let (p, _) = pairing();
        let now = Instant::now();
        let (id, _rx) = p.request("Tab", ip(2), now).unwrap();
        p.answer(id, false);
        assert!(matches!(p.request("Tab", ip(2), now + Duration::from_secs(3)), Err(Refusal::Wait)));
        let (other, _rx2) = p.request("Handy", ip(3), now).unwrap();
        p.answer(other, true);
        assert!(p.request("Tab", ip(2), now + COOLDOWN + Duration::from_millis(1)).is_ok());
    }

    #[test]
    fn expired_request_frees_the_slot_and_cools_down() {
        let (p, state) = pairing();
        let now = Instant::now();
        let (id, _rx) = p.request("Tab", ip(2), now).unwrap();
        p.expire(id, now);
        assert_eq!(&**state.borrow(), "null");
        assert!(matches!(p.request("Tab", ip(2), now), Err(Refusal::Wait)));
        assert!(p.request("Handy", ip(3), now).is_ok());
    }

    #[test]
    fn names_are_tidied() {
        assert_eq!(device_name("  Galaxy\u{0}Tab\n "), "GalaxyTab");
        assert_eq!(device_name(""), "Unbekanntes Gerät");
        assert_eq!(device_name(&"x".repeat(100)).chars().count(), 40);
    }

    #[test]
    fn refusal_codes() {
        assert_eq!(Refusal::Busy.code(), "busy");
        assert_eq!(Refusal::Wait.code(), "wait");
    }
}
