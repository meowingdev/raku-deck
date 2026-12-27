//! Bilder für Tasten: prüfen, ablegen, ausliefern.
//! Der Dateiname ist der Hash des Inhalts, deshalb darf der Browser ewig zwischenspeichern.

use crate::video;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub const MAX_BYTES: usize = 4 << 20;
pub const MAX_GIF: usize = 20 << 20;
static COUNT: AtomicU32 = AtomicU32::new(0);

/// Endung nach den ersten Bytes, nie nach dem, was der Absender behauptet.
fn kind(data: &[u8]) -> Option<&'static str> {
    match data {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        _ => None,
    }
}

fn content_type(name: &str) -> Option<&'static str> {
    let (hash, ext) = name.split_once('.')?;
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    match ext {
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "mp4" => Some("video/mp4"),
        _ => None,
    }
}

pub fn valid_name(name: &str) -> bool {
    content_type(name).is_some()
}

/// Legt ein Bild ab und liefert seinen Dateinamen.
pub fn store(dir: &Path, data: &[u8]) -> Result<String, String> {
    if data.len() > MAX_BYTES {
        return Err("Das Bild ist zu groß. Erlaubt sind höchstens 4 MB.".into());
    }
    let ext = kind(data).ok_or("Dieses Format geht nicht. Erlaubt sind PNG, JPEG, WebP und GIF.")?;
    save(dir, data, ext)
}

/// Hintergrund: Aus bewegten GIFs wird ein Video, das Tablets flüssig abspielen.
pub fn store_background(dir: &Path, data: &[u8]) -> Result<String, String> {
    if !video::is_gif(data) {
        return store(dir, data);
    }
    if data.len() > MAX_GIF {
        return Err("Das GIF ist zu groß. Als Hintergrund sind höchstens 20 MB erlaubt.".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Bild konnte nicht gespeichert werden: {e}"))?;
    let tmp = dir.join(format!("umwandeln-{}.mp4", COUNT.fetch_add(1, Ordering::Relaxed)));
    match video::from_gif(data, &tmp)? {
        Some(mp4) => save(dir, &mp4, "mp4"),
        None => save(dir, data, "gif"),
    }
}

fn save(dir: &Path, data: &[u8], ext: &str) -> Result<String, String> {
    let hash: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{hash}.{ext}");
    let file = dir.join(&name);
    if std::fs::metadata(&file).is_ok_and(|m| m.len() == data.len() as u64) {
        return Ok(name);
    }
    let tmp = dir.join(format!("{name}.{}.tmp", COUNT.fetch_add(1, Ordering::Relaxed)));
    let res = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&tmp, data)).and_then(|_| std::fs::rename(&tmp, &file));
    res.map(|_| name).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Bild konnte nicht gespeichert werden: {e}")
    })
}

/// Räumt Bilder weg, die keine Taste mehr benutzt. Nur beim Start, damit ein
/// frisch hochgeladenes Bild nicht vor dem Speichern der Taste verschwindet.
pub fn clean(dir: &Path, used: &HashSet<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Fremde Dateien bleiben liegen.
        let ours = valid_name(&name) || (name.ends_with(".tmp") && name.get(..64).is_some_and(|h| valid_name(&format!("{h}.png"))));
        if ours && !used.contains(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub async fn serve(dir: PathBuf, name: String) -> Response {
    let Some(kind) = content_type(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::task::spawn_blocking(move || std::fs::read(dir.join(name))).await {
        Ok(Ok(body)) => {
            let head = [
                (header::CONTENT_TYPE, kind),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                // Die Android-App lädt den Hintergrund herunter, ihre Seite kommt nicht von hier.
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            ];
            (head, body).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("raku-images-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn names_are_strict() {
        let hash = "0123456789abcdef".repeat(4);
        for ext in ["png", "jpg", "webp", "gif"] {
            assert!(valid_name(&format!("{hash}.{ext}")));
        }
        for bad in [
            String::new(),
            hash.clone(),
            format!("{hash}.svg"),
            format!("{hash}.PNG"),
            format!("{hash}.png.exe"),
            format!("{hash}.png/"),
            format!("{hash}.png:strom"),
            format!("{}.png", hash.to_uppercase()),
            format!("{}.png", &hash[1..]),
            format!("../{}.png", &hash[3..]),
            format!("..\\{}.png", &hash[3..]),
            "../deck.json".into(),
        ] {
            assert!(!valid_name(&bad), "{bad}");
        }
    }

    #[test]
    fn only_real_images_pass() {
        assert_eq!(kind(PNG), Some("png"));
        assert_eq!(kind(b"\xff\xd8\xff\xe0"), Some("jpg"));
        assert_eq!(kind(b"RIFF\x01\x02\x03\x04WEBPVP8 "), Some("webp"));
        assert_eq!(kind(b"GIF89a.."), Some("gif"));
        for bad in [&b""[..], b"\x89PNG", b"RIFF\x01\x02\x03\x04WAVE", b"GIF90a", b"<svg xmlns='x'/>", b"MZ"] {
            assert_eq!(kind(bad), None);
        }
    }

    #[test]
    fn stored_image_can_be_loaded_again() {
        let dir = temp("rund");
        let name = store(&dir, PNG).unwrap();
        assert!(valid_name(&name));
        assert_eq!(store(&dir, PNG).unwrap(), name);
        assert_eq!(std::fs::read(dir.join(&name)).unwrap(), PNG);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "keine Reste");

        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt.block_on(serve(dir.clone(), name));
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(rt.block_on(serve(dir.clone(), "../deck.json".into())).status(), StatusCode::NOT_FOUND);

        assert!(store(&dir, b"<svg/>").is_err());
        let mut big = PNG.to_vec();
        big.resize(MAX_BYTES + 1, 0);
        assert!(store(&dir, &big).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clean_keeps_used_and_foreign_files() {
        let dir = temp("putz");
        let used = store(&dir, PNG).unwrap();
        let unused = store(&dir, b"GIF89a").unwrap();
        let tmp = format!("{unused}.0.tmp");
        for f in [tmp.as_str(), "notiz.txt"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        clean(&dir, &HashSet::from([used.clone()]));
        let there = |f: &str| dir.join(f).exists();
        assert!(there(&used) && there("notiz.txt"));
        assert!(!there(&unused) && !there(&tmp));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
