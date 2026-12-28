//! Nextcloud: Anmelden per Browser (Login Flow v2), Hochladen per WebDAV, Freigabe-Link per OCS.
//! Das Deck sieht nie das echte Passwort, nur ein App-Passwort, das sich in Nextcloud widerrufen lässt.
//! HTTP macht curl; Zugangsdaten gehen über stdin hinein, nie in die Prozessliste.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};

/// Wohin hochgeladen wird. Das Passwort steht hier nur, wenn kein Schlüsselbund läuft.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Account {
    pub server: String,
    pub user: String,
    #[serde(default = "default_folder")]
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

pub fn default_folder() -> String {
    "Raku Deck".into()
}

/// Für die Oberfläche: nie mit Passwort.
#[derive(Serialize)]
pub struct Public<'a> {
    server: &'a str,
    user: &'a str,
    folder: &'a str,
}

impl Account {
    pub fn public(&self) -> Public<'_> {
        Public { server: &self.server, user: &self.user, folder: &self.folder }
    }
}

pub struct LoginStart {
    /// Seite, auf der die Person den Zugriff erlaubt
    pub login: String,
    endpoint: String,
    token: String,
}

/// Für curl-Konfigurationen: in Anführungszeichen, \ und " maskiert.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Prozent-Kodierung für einen Pfadteil oder Formularwert.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn normalize_server(raw: &str) -> Result<String, String> {
    let s = raw.trim().trim_end_matches('/');
    let s = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let host = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"));
    match host {
        Some(h) if !h.is_empty() && !h.chars().any(|c| c.is_whitespace() || c == '"' || c == '\\') => Ok(s),
        _ => Err("Bitte die Adresse deiner Nextcloud eingeben, z. B. cloud.example.org".into()),
    }
}

fn segments(folder: &str) -> Vec<&str> {
    folder.split('/').filter(|s| !s.is_empty()).collect()
}

fn dav_base(a: &Account) -> String {
    format!("{}/remote.php/dav/files/{}", a.server.trim_end_matches('/'), enc(&a.user))
}

fn dav_url(a: &Account, name: &str) -> String {
    let mut url = dav_base(a);
    for s in segments(&a.folder).into_iter().chain([name]) {
        url.push('/');
        url.push_str(&enc(s));
    }
    url
}

/// Alle Ordner auf dem Weg, von oben nach unten
fn folders(a: &Account) -> Vec<String> {
    let segs = segments(&a.folder);
    (1..=segs.len()).map(|n| segs[..n].join("/")).collect()
}

fn share_path(a: &Account, name: &str) -> String {
    segments(&a.folder).into_iter().chain([name]).fold(String::new(), |p, s| format!("{p}/{s}"))
}

/// Ein Aufruf; liefert HTTP-Status und Antwort.
fn curl(config: &str) -> Result<(u16, String), String> {
    let base = "user-agent = \"Raku Deck\"\nconnect-timeout = 10\nmax-time = 900\n";
    let out = crate::tools::run_with_input("curl", &["-s", "-K", "-", "-w", "\n%{http_code}"], format!("{base}{config}").as_bytes())
        .map_err(|e| format!("Nextcloud nicht erreichbar: {e}"))?;
    let (body, code) = out.rsplit_once('\n').unwrap_or(("", &out));
    let code: u16 = code.trim().parse().unwrap_or(0);
    if code == 0 {
        return Err("Nextcloud nicht erreichbar".into());
    }
    Ok((code, body.to_string()))
}

fn login(user: &str, password: &str) -> String {
    format!("user = {}\n", quote(&format!("{user}:{password}")))
}

fn refused(code: u16) -> Option<String> {
    (code == 401 || code == 403).then(|| "Nextcloud hat die Anmeldung abgelehnt. Bitte neu verbinden.".into())
}

pub fn start_login(server: &str) -> Result<LoginStart, String> {
    let (_, body) = curl(&format!("request = \"POST\"\nurl = {}\n", quote(&format!("{server}/index.php/login/v2"))))?;
    let v: Value = serde_json::from_str(&body).map_err(|_| format!("Unter {server} antwortet keine Nextcloud"))?;
    let get = |p: &str| v.pointer(p).and_then(Value::as_str).map(str::to_string);
    match (get("/login"), get("/poll/endpoint"), get("/poll/token")) {
        (Some(login), Some(endpoint), Some(token)) => Ok(LoginStart { login, endpoint, token }),
        _ => Err(format!("Unter {server} antwortet keine Nextcloud")),
    }
}

/// Wartet, bis die Person im Browser zugestimmt hat.
pub fn finish_login(server: &str, start: &LoginStart, every: Duration, timeout: Duration) -> Result<Account, String> {
    let begin = Instant::now();
    let config = format!("request = \"POST\"\nurl = {}\ndata = {}\n", quote(&start.endpoint), quote(&format!("token={}", enc(&start.token))));
    loop {
        let (code, body) = curl(&config)?;
        if code == 200 {
            let v: Value = serde_json::from_str(&body).map_err(|e| format!("Nextcloud: {e}"))?;
            let get = |k: &str| v[k].as_str().map(str::to_string);
            let (Some(user), Some(password)) = (get("loginName"), get("appPassword")) else {
                return Err("Nextcloud hat keine Zugangsdaten geschickt".into());
            };
            return Ok(Account { server: server.into(), user, folder: default_folder(), password: Some(password) });
        }
        if begin.elapsed() > timeout {
            return Err("Die Anmeldung bei Nextcloud wurde nicht abgeschlossen".into());
        }
        std::thread::sleep(every);
    }
}

/// Lädt hoch und liefert den öffentlichen Link.
fn upload_with(a: &Account, file: &Path, password: &str) -> Result<String, String> {
    let name = file.file_name().and_then(|n| n.to_str()).ok_or("Ungültiger Dateiname")?;
    let auth = login(&a.user, password);
    for f in folders(a) {
        let url = format!("{}/{}", dav_base(a), f.split('/').map(enc).collect::<Vec<_>>().join("/"));
        let (code, _) = curl(&format!("{auth}request = \"MKCOL\"\nurl = {}\n", quote(&url)))?;
        // 405: gibt es schon
        if let Some(e) = refused(code) {
            return Err(e);
        }
        if !matches!(code, 201 | 405) {
            return Err(format!("Nextcloud: Ordner „{f}“ ließ sich nicht anlegen"));
        }
    }
    let path = file.to_string_lossy();
    let (code, _) = curl(&format!("{auth}url = {}\nupload-file = {}\n", quote(&dav_url(a, name)), quote(&path)))?;
    if let Some(e) = refused(code) {
        return Err(e);
    }
    if !matches!(code, 200 | 201 | 204) {
        return Err(format!("Nextcloud: Hochladen gescheitert ({code})"));
    }
    let ocs = format!("{}/ocs/v2.php/apps/files_sharing/api/v1/shares?format=json", a.server.trim_end_matches('/'));
    let data = format!("path={}&shareType=3", enc(&share_path(a, name)));
    let (code, body) = curl(&format!("{auth}header = \"OCS-APIRequest: true\"\nurl = {}\ndata = {}\n", quote(&ocs), quote(&data)))?;
    let v: Value = serde_json::from_str(&body).unwrap_or_default();
    v.pointer("/ocs/data/url").and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("Nextcloud: Hochgeladen, aber kein Link ({code})"))
}

/// Widerruft das App-Passwort in Nextcloud.
fn revoke_with(a: &Account, password: &str) -> Result<(), String> {
    let url = format!("{}/ocs/v2.php/core/apppassword", a.server.trim_end_matches('/'));
    let (code, _) = curl(&format!("{}request = \"DELETE\"\nheader = \"OCS-APIRequest: true\"\nurl = {}\n", login(&a.user, password), quote(&url)))?;
    if code == 200 || code == 401 { Ok(()) } else { Err(format!("Nextcloud: Abmelden gescheitert ({code})")) }
}

fn attrs(a: &Account) -> [String; 6] {
    ["service".into(), "raku-deck".into(), "server".into(), a.server.clone(), "user".into(), a.user.clone()]
}

/// Ok(false): kein Schlüsselbund da, dann bleibt das Passwort in deck.json.
pub fn store_secret(a: &Account, password: &str) -> Result<bool, String> {
    let at = attrs(a);
    let mut args = vec!["store", "--label=Raku Deck: Nextcloud"];
    args.extend(at.iter().map(String::as_str));
    Ok(crate::tools::run_with_input("secret-tool", &args, password.as_bytes()).is_ok() && lookup_secret(a).as_deref() == Some(password))
}

pub fn lookup_secret(a: &Account) -> Option<String> {
    let at = attrs(a);
    let mut args = vec!["lookup"];
    args.extend(at.iter().map(String::as_str));
    crate::tools::run("secret-tool", &args).ok().filter(|p| !p.is_empty())
}

pub fn clear_secret(a: &Account) {
    let at = attrs(a);
    let mut args = vec!["clear"];
    args.extend(at.iter().map(String::as_str));
    let _ = crate::tools::run("secret-tool", &args);
}

fn password(a: &Account) -> Result<String, String> {
    a.password.clone().or_else(|| lookup_secret(a)).ok_or_else(|| "Nextcloud-Passwort fehlt im Schlüsselbund. Bitte neu verbinden.".into())
}

pub fn upload(a: &Account, file: &Path) -> Result<String, String> {
    upload_with(a, file, &password(a)?)
}

/// Abmelden: App-Passwort widerrufen und vergessen. Ist Nextcloud nicht erreichbar, wird trotzdem vergessen.
pub fn disconnect(a: &Account) -> Result<(), String> {
    let res = password(a).and_then(|p| revoke_with(a, &p));
    clear_secret(a);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::{Path as UrlPath, State};
    use axum::http::{HeaderMap, Method, StatusCode};
    use axum::routing::{any, post};
    use std::sync::{Arc, Mutex};

    #[test]
    fn curl_config_quotes_safely() {
        assert_eq!(quote(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(quote("ä ö"), "\"ä ö\"");
    }

    #[test]
    fn dav_paths_are_encoded_per_segment() {
        let a = Account { server: "https://cloud.example.org/".into(), user: "anna maria".into(), folder: "/Raku Deck/clips/".into(), password: None };
        assert_eq!(
            dav_url(&a, "Clip 2026-12-28 (30 s).mp4"),
            "https://cloud.example.org/remote.php/dav/files/anna%20maria/Raku%20Deck/clips/Clip%202026-12-28%20%2830%20s%29.mp4"
        );
        assert_eq!(folders(&a), ["Raku Deck", "Raku Deck/clips"]);
        assert_eq!(share_path(&a, "x.png"), "/Raku Deck/clips/x.png");
    }

    #[test]
    fn server_address_is_checked() {
        assert_eq!(normalize_server("cloud.example.org").unwrap(), "https://cloud.example.org");
        assert_eq!(normalize_server(" https://cloud.example.org/nc/ ").unwrap(), "https://cloud.example.org/nc");
        assert_eq!(normalize_server("http://192.168.0.5:8080").unwrap(), "http://192.168.0.5:8080");
        assert!(normalize_server("").is_err());
        assert!(normalize_server("ftp://x").is_err());
        assert!(normalize_server("https://a b").is_err());
    }

    /// Was der Nachbau gesehen hat
    #[derive(Default)]
    struct Seen {
        polls: u32,
        folders: Vec<String>,
        uploaded: Vec<(String, Vec<u8>, String)>,
        shared: Vec<String>,
        revoked: bool,
    }

    type Fake = Arc<Mutex<Seen>>;

    fn basic(h: &HeaderMap) -> String {
        use base64::prelude::{BASE64_STANDARD, Engine};
        let v = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
        String::from_utf8(BASE64_STANDARD.decode(v.trim_start_matches("Basic ")).unwrap_or_default()).unwrap_or_default()
    }

    /// Ein Nextcloud-Nachbau mit genau den Endpunkten, die das Deck nutzt.
    async fn fake_server() -> (String, Fake) {
        let seen: Fake = Arc::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let b = base.clone();
        let app = Router::new()
            .route(
                "/index.php/login/v2",
                post(move || {
                    let b = b.clone();
                    async move { axum::Json(serde_json::json!({ "poll": { "token": "tok\"en", "endpoint": format!("{b}/login/v2/poll") }, "login": format!("{b}/login/v2/flow/abc") })) }
                }),
            )
            .route(
                "/login/v2/poll",
                post(|State(s): State<Fake>, body: String| async move {
                    let mut s = s.lock().unwrap();
                    s.polls += 1;
                    assert_eq!(body, "token=tok%22en");
                    // Erst beim zweiten Abfragen hat die Person „Zugriff gewähren“ geklickt.
                    if s.polls < 2 {
                        return Err(StatusCode::NOT_FOUND);
                    }
                    Ok(axum::Json(serde_json::json!({ "server": "http://ignored", "loginName": "anna maria", "appPassword": "app-pass:\"1\"" })))
                }),
            )
            .route(
                "/remote.php/dav/files/{*rest}",
                any(|State(s): State<Fake>, method: Method, h: HeaderMap, UrlPath(rest): UrlPath<String>, body: axum::body::Bytes| async move {
                    if basic(&h) != "anna maria:app-pass:\"1\"" {
                        return StatusCode::UNAUTHORIZED;
                    }
                    let mut s = s.lock().unwrap();
                    match method.as_str() {
                        "MKCOL" if s.folders.contains(&rest) => StatusCode::METHOD_NOT_ALLOWED,
                        "MKCOL" => {
                            s.folders.push(rest);
                            StatusCode::CREATED
                        }
                        "PUT" => {
                            s.uploaded.push((rest, body.to_vec(), basic(&h)));
                            StatusCode::CREATED
                        }
                        _ => StatusCode::BAD_REQUEST,
                    }
                }),
            )
            .route(
                "/ocs/v2.php/apps/files_sharing/api/v1/shares",
                post(|State(s): State<Fake>, h: HeaderMap, body: String| async move {
                    assert_eq!(h.get("ocs-apirequest").unwrap(), "true");
                    assert_eq!(basic(&h), "anna maria:app-pass:\"1\"");
                    s.lock().unwrap().shared.push(body);
                    axum::Json(serde_json::json!({ "ocs": { "data": { "url": "https://cloud.example.org/s/AbC123" } } }))
                }),
            )
            .route(
                "/ocs/v2.php/core/apppassword",
                any(|State(s): State<Fake>, method: Method, h: HeaderMap| async move {
                    assert_eq!(method, Method::DELETE);
                    assert_eq!(basic(&h), "anna maria:app-pass:\"1\"");
                    s.lock().unwrap().revoked = true;
                    StatusCode::OK
                }),
            )
            .with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, seen)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn login_upload_share_and_revoke() {
        let (base, seen) = fake_server().await;
        let b = base.clone();
        let account = tokio::task::spawn_blocking(move || {
            let start = start_login(&b).unwrap();
            assert_eq!(start.login, format!("{b}/login/v2/flow/abc"));
            // Die Adresse aus der Antwort zählt nicht: Es bleibt der Server, den die Person eingegeben hat.
            finish_login(&b, &start, std::time::Duration::from_millis(50), std::time::Duration::from_secs(5)).unwrap()
        })
        .await
        .unwrap();
        assert_eq!((account.server.as_str(), account.user.as_str()), (base.as_str(), "anna maria"));
        assert_eq!(seen.lock().unwrap().polls, 2);

        let dir = std::env::temp_dir().join(format!("raku nc {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Clip (30 s).mp4");
        std::fs::write(&file, b"video").unwrap();
        let a = Account { folder: "Raku Deck/clips".into(), password: Some("app-pass:\"1\"".into()), ..account };
        let (a2, f2) = (a.clone(), file.clone());
        let link = tokio::task::spawn_blocking(move || {
            let first = upload_with(&a2, &f2, "app-pass:\"1\"").unwrap();
            // Ein zweiter Upload findet die Ordner schon vor.
            upload_with(&a2, &f2, "app-pass:\"1\"").unwrap();
            first
        })
        .await
        .unwrap();
        assert_eq!(link, "https://cloud.example.org/s/AbC123");
        {
            let s = seen.lock().unwrap();
            assert_eq!(s.folders, ["anna maria/Raku Deck", "anna maria/Raku Deck/clips"]);
            assert_eq!(s.uploaded[0].0, "anna maria/Raku Deck/clips/Clip (30 s).mp4");
            assert_eq!(s.uploaded[0].1, b"video");
            assert!(s.shared[0].contains("shareType=3") && s.shared[0].contains("path=%2FRaku%20Deck%2Fclips%2FClip%20%2830%20s%29.mp4"), "{}", s.shared[0]);
        }
        let a3 = a.clone();
        tokio::task::spawn_blocking(move || revoke_with(&a3, "app-pass:\"1\"").unwrap()).await.unwrap();
        assert!(seen.lock().unwrap().revoked);

        // Falsches Passwort: klare Meldung statt Link
        let a4 = a.clone();
        let err = tokio::task::spawn_blocking(move || upload_with(&a4, &file, "falsch").unwrap_err()).await.unwrap();
        assert!(err.contains("abgelehnt"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "legt kurz einen Eintrag im Schlüsselbund an"]
    fn keyring_round_trip() {
        let a = Account { server: "https://raku-test.invalid".into(), user: "probe".into(), folder: String::new(), password: None };
        let stored = store_secret(&a, "geheim \"1\"").unwrap();
        assert!(stored, "Schlüsselbund nicht erreichbar");
        assert_eq!(lookup_secret(&a).as_deref(), Some("geheim \"1\""));
        clear_secret(&a);
        assert_eq!(lookup_secret(&a), None);
    }
}
