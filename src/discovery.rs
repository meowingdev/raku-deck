//! Antwortet auf die Suche der App im WLAN (UDP-Broadcast) mit Name und Port des PCs.
//! Den Schlüssel verrät die Antwort nicht; verbinden geht nur nach Freigabe am PC.

use serde_json::json;

pub const PORT: u16 = 7271;
pub const ASK: &[u8] = b"RAKU-DECK?";

/// Antwort auf eine Suche; andere Pakete bleiben unbeantwortet.
pub fn answer(packet: &[u8], name: &str, port: u16) -> Option<Vec<u8>> {
    (packet == ASK).then(|| json!({ "app": "raku-deck", "name": name, "port": port }).to_string().into_bytes())
}

pub async fn serve(sock: tokio::net::UdpSocket, name: String, port: u16) {
    let mut buf = [0u8; 64];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
        if let Some(reply) = answer(&buf[..n], &name, port) {
            let _ = sock.send_to(&reply, from).await;
        }
    }
}

/// Lauscht auf Port 7271. Ist er belegt, gibt es eben keine Suche; verbinden per QR-Code geht weiter.
pub fn start(host: &str, port: u16) {
    let host = host.to_string();
    tokio::spawn(async move {
        match tokio::net::UdpSocket::bind((host.as_str(), PORT)).await {
            Ok(sock) => serve(sock, pc_name(), port).await,
            Err(e) => eprintln!("Suche im Netzwerk nicht verfügbar: {e}"),
        }
    });
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::net::UdpSocket;

    #[test]
    fn answers_only_the_question() {
        let a: serde_json::Value = serde_json::from_slice(&answer(ASK, "MEOW-PC", 7270).unwrap()).unwrap();
        assert_eq!(a, json!({ "app": "raku-deck", "name": "MEOW-PC", "port": 7270 }));
        assert!(answer(b"hallo", "MEOW-PC", 7270).is_none());
        assert!(answer(b"", "MEOW-PC", 7270).is_none());
    }

    #[tokio::test]
    async fn replies_over_udp() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(serve(server, "TEST-PC".into(), 7399));
        let me = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        me.send_to(b"falsch", addr).await.unwrap();
        me.send_to(ASK, addr).await.unwrap();
        let mut buf = [0u8; 512];
        let (n, from) = tokio::time::timeout(Duration::from_secs(2), me.recv_from(&mut buf)).await.unwrap().unwrap();
        assert_eq!(from, addr);
        let a: serde_json::Value = serde_json::from_slice(&buf[..n]).unwrap();
        assert_eq!(a["name"], "TEST-PC");
        assert_eq!(a["port"], 7399);
    }
}
