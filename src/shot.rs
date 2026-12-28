//! Aufnahmen statt ShareX: Bildschirmfotos, Videos, Text erkennen, Farbe holen, Hochladen.
//! Die Aufgaben heißen wie die ShareX-Aufgaben, damit Tasten aus der Windows-Fassung laden.

use crate::clipboard;
use crate::tools;
use chrono::NaiveDateTime;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Mutex;

pub const TASKS: [&str; 10] = [
    "RectangleRegion",
    "PrintScreen",
    "ActiveWindow",
    "ScreenRecorder",
    "ScreenRecorderGIF",
    "StopScreenRecording",
    "OCR",
    "ScreenColorPicker",
    "ClipboardUpload",
    "OpenScreenshotsFolder",
];
/// Gab es unter Windows, unter Linux nicht.
const GONE: [&str; 3] = ["ScrollingCapture", "PinToScreen", "OpenHistory"];

/// Laufende Bildschirmaufnahme: Prozess, Zieldatei, als GIF?
static RECORDING: Mutex<Option<(Child, PathBuf, bool)>> = Mutex::new(None);

pub fn pictures_dir() -> PathBuf {
    let base = tools::run("xdg-user-dir", &["PICTURES"]).ok().map(PathBuf::from).filter(|p| p.is_absolute());
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    base.unwrap_or_else(|| home.join("Pictures")).join("Screenshots")
}

fn shot_name(t: &NaiveDateTime, ext: &str) -> String {
    format!("Bild {}.{ext}", t.format("%Y-%m-%d %H-%M-%S"))
}

fn new_file(ext: &str) -> Result<PathBuf, String> {
    let dir = pictures_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(unique(&dir, &shot_name(&chrono::Local::now().naive_local(), ext)))
}

/// Zwei Aufnahmen in derselben Sekunde: die zweite bekommt „(2)“, nichts wird überschrieben.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    (1..)
        .map(|n| dir.join(if n == 1 { name.to_string() } else { format!("{stem} ({n}).{ext}") }))
        .find(|p| !p.exists())
        .expect("unendlich viele Namen")
}

fn window_geometry(json: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let n = |v: &Value| v.as_i64();
    match (n(&v["at"][0]), n(&v["at"][1]), n(&v["size"][0]), n(&v["size"][1])) {
        (Some(x), Some(y), Some(w), Some(h)) => Ok(format!("{x},{y} {w}x{h}")),
        _ => Err("Kein aktives Fenster".into()),
    }
}

fn output_at(monitors: &str, cursor: &str) -> Result<String, String> {
    let all: Value = serde_json::from_str(monitors).map_err(|e| e.to_string())?;
    let c: Value = serde_json::from_str(cursor).map_err(|e| e.to_string())?;
    let (cx, cy) = (c["x"].as_f64().unwrap_or(0.0), c["y"].as_f64().unwrap_or(0.0));
    let list = all.as_array().ok_or("Keine Bildschirme")?;
    let inside = |m: &&Value| {
        let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
        let scale = m["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
        (f("x")..f("x") + f("width") / scale).contains(&cx) && (f("y")..f("y") + f("height") / scale).contains(&cy)
    };
    let m = list.iter().find(inside).or(list.first()).ok_or("Keine Bildschirme")?;
    Ok(m["name"].as_str().unwrap_or_default().to_string())
}

/// Bereich wählen; None, wenn mit Esc abgebrochen.
fn region() -> Result<Option<String>, String> {
    match tools::run("slurp", &[]) {
        Ok(g) => Ok(Some(g)),
        Err(e) if e.contains("cancel") || e.contains("gescheitert") => Ok(None),
        Err(e) => Err(e),
    }
}

/// Läuft den Upload-Befehl: Programm und Argumente wie in einer Shell geschrieben, die Datei
/// kommt als letztes Argument. Seine Ausgabe (der Link) ist das Ergebnis.
fn run_upload(file: &Path, command: &str) -> Result<Option<String>, String> {
    let mut args = crate::actions::split_args(command)?;
    if args.is_empty() {
        return Ok(None);
    }
    let program = args.remove(0);
    let file = file.to_string_lossy();
    args.push(file.to_string());
    let out = tools::run(&program, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
    Ok(Some(out).filter(|o| !o.is_empty()))
}

/// Wohin Aufnahmen und Clips gehen. Nextcloud hat Vorrang vor einem eigenen Befehl.
#[derive(Clone)]
pub enum Upload {
    None,
    Command(String),
    Nextcloud(crate::nextcloud::Account),
}

/// Lädt hoch und legt den Link in die Zwischenablage. Ohne Ziel: nichts tun.
pub fn upload(file: &Path, target: &Upload) -> Result<Option<String>, String> {
    let link = match target {
        Upload::None => None,
        Upload::Command(c) => run_upload(file, c).map_err(|e| format!("Hochladen: {e}"))?,
        Upload::Nextcloud(a) => Some(crate::nextcloud::upload(a, file)?),
    };
    if let Some(l) = &link {
        clipboard::write(l)?;
    }
    Ok(link)
}

/// Bild in die Zwischenablage, dann hochladen. Liefert die Meldung für die Oberfläche.
fn finish_image(file: &Path, target: &Upload) -> Result<Option<String>, String> {
    let png = std::fs::read(file).map_err(|e| e.to_string())?;
    clipboard::write_as(&png, "image/png")?;
    Ok(Some(match upload(file, target)? {
        Some(_) => "Bild hochgeladen, Link in der Zwischenablage".into(),
        None => "Bild gespeichert und kopiert".into(),
    }))
}

fn grim(args: &[&str], target: &Upload) -> Result<Option<String>, String> {
    let file = new_file("png")?;
    let mut all = args.to_vec();
    let name = file.to_string_lossy();
    all.push(&name);
    tools::run("grim", &all)?;
    finish_image(&file, target)
}

fn stop_recording(target: &Upload) -> Result<Option<String>, String> {
    let Some((mut child, file, gif)) = RECORDING.lock().unwrap().take() else {
        return Err("Es läuft keine Aufnahme".into());
    };
    // wf-recorder schreibt die Datei nur bei SIGINT sauber zu Ende.
    tools::run("kill", &["-INT", &child.id().to_string()])?;
    let _ = child.wait();
    let file = if gif {
        let out = file.with_extension("gif");
        let (src, dst) = (file.to_string_lossy(), out.to_string_lossy());
        tools::run("ffmpeg", &["-y", "-v", "error", "-i", &src, "-vf", "fps=15,scale='min(960,iw)':-1:flags=lanczos", &dst])?;
        let _ = std::fs::remove_file(&file);
        out
    } else {
        file
    };
    Ok(Some(match upload(&file, target)? {
        Some(_) => "Aufnahme hochgeladen, Link in der Zwischenablage".into(),
        None => format!("Aufnahme gespeichert: {}", file.display()),
    }))
}

/// Beim Beenden des Decks: eine laufende Aufnahme sauber abschließen statt weiterlaufen lassen.
pub fn stop_all() {
    if let Some((mut child, _, _)) = RECORDING.lock().unwrap().take() {
        let _ = tools::run("kill", &["-INT", &child.id().to_string()]);
        let _ = child.wait();
    }
}

fn start_recording(gif: bool) -> Result<Option<String>, String> {
    let Some(geo) = region()? else { return Ok(None) };
    let file = new_file("mp4")?;
    let mut child = tools::spawn("wf-recorder", &["-g", &geo, "-f", &file.to_string_lossy()])?;
    // Scheitert der Start (falscher Bereich, kein Encoder), endet es sofort.
    std::thread::sleep(std::time::Duration::from_millis(400));
    if let Ok(Some(status)) = child.try_wait() {
        let _ = std::fs::remove_file(&file);
        return Err(format!("Die Bildschirmaufnahme ließ sich nicht starten ({status})"));
    }
    *RECORDING.lock().unwrap() = Some((child, file, gif));
    Ok(Some("Aufnahme läuft. Nochmal drücken zum Beenden.".into()))
}

fn ocr() -> Result<Option<String>, String> {
    let Some(geo) = region()? else { return Ok(None) };
    let tmp = std::env::temp_dir().join(format!("raku-ocr-{}.png", std::process::id()));
    let name = tmp.to_string_lossy().to_string();
    tools::run("grim", &["-g", &geo, &name])?;
    let langs = tools::run("tesseract", &["--list-langs"]).unwrap_or_default();
    let lang = if langs.lines().any(|l| l == "deu") { "deu+eng" } else { "eng" };
    let text = tools::run("tesseract", &[&name, "stdout", "-l", lang]);
    let _ = std::fs::remove_file(&tmp);
    let text = text?;
    if text.trim().is_empty() {
        return Err("Kein Text erkannt".into());
    }
    clipboard::write(text.trim())?;
    Ok(Some("Text in der Zwischenablage".into()))
}

fn clipboard_upload(target: &Upload) -> Result<Option<String>, String> {
    let types = tools::run("wl-paste", &["--list-types"]).map_err(|_| "Die Zwischenablage ist leer".to_string())?;
    if !types.lines().any(|t| t == "image/png") {
        return Err("Nur Bilder lassen sich hochladen".into());
    }
    if matches!(target, Upload::None) {
        return Err("Kein Upload eingestellt (Nextcloud oder Upload-Befehl)".into());
    }
    let file = new_file("png")?;
    let png = std::process::Command::new("wl-paste")
        .args(["--type", "image/png"])
        .output()
        .map_err(|_| tools::missing("wl-paste"))?
        .stdout;
    std::fs::write(&file, png).map_err(|e| e.to_string())?;
    Ok(upload(&file, target)?.map(|_| "Hochgeladen, Link in der Zwischenablage".into()))
}

/// Führt eine Aufgabe aus. Ok(Some) ist eine Meldung für die Oberfläche.
pub fn run(task: &str, target: &Upload) -> Result<Option<String>, String> {
    if GONE.contains(&task) {
        return Err("Diese Aufnahme-Aufgabe gibt es unter Linux nicht".into());
    }
    if !TASKS.contains(&task) {
        return Err(format!("Unbekannte Aufnahme-Aufgabe: {task}"));
    }
    let recording = RECORDING.lock().unwrap().is_some();
    match task {
        "RectangleRegion" => match region()? {
            Some(g) => grim(&["-g", &g], target),
            None => Ok(None),
        },
        "PrintScreen" => {
            let out = output_at(&tools::run("hyprctl", &["-j", "monitors"])?, &tools::run("hyprctl", &["-j", "cursorpos"])?)?;
            grim(&["-o", &out], target)
        }
        "ActiveWindow" => grim(&["-g", &window_geometry(&tools::run("hyprctl", &["-j", "activewindow"])?)?], target),
        "ScreenRecorder" | "ScreenRecorderGIF" if recording => stop_recording(target),
        "ScreenRecorder" => start_recording(false),
        "ScreenRecorderGIF" => start_recording(true),
        "StopScreenRecording" => stop_recording(target),
        "OCR" => ocr(),
        "ScreenColorPicker" => tools::run("hyprpicker", &["-a"]).map(|c| Some(format!("Farbe {c} in der Zwischenablage"))),
        "ClipboardUpload" => clipboard_upload(target),
        "OpenScreenshotsFolder" => {
            let dir = pictures_dir();
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            tools::spawn_detached("xdg-open", &[&dir.to_string_lossy()]).map(|_| None)
        }
        _ => unreachable!("in TASKS geprüft"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_geometry_from_hyprctl() {
        assert_eq!(window_geometry(r#"{"at":[10,20],"size":[800,600],"title":"x"}"#).unwrap(), "10,20 800x600");
        assert!(window_geometry("{}").is_err());
    }

    #[test]
    fn monitor_under_cursor() {
        let monitors = r#"[{"name":"DP-1","x":0,"y":0,"width":2560,"height":1440},{"name":"HDMI-A-1","x":2560,"y":0,"width":1920,"height":1080}]"#;
        assert_eq!(output_at(monitors, r#"{"x":3000,"y":500}"#).unwrap(), "HDMI-A-1");
        assert_eq!(output_at(monitors, r#"{"x":10,"y":10}"#).unwrap(), "DP-1");
    }

    #[test]
    fn upload_passes_path_as_one_argument() {
        let file = std::path::Path::new("/tmp/a b/c.png");
        assert_eq!(run_upload(file, "printf %s").unwrap().as_deref(), Some("/tmp/a b/c.png"));
        assert_eq!(run_upload(file, r#"printf "Link: %s""#).unwrap().as_deref(), Some("Link: /tmp/a b/c.png"));
    }

    #[test]
    fn empty_upload_is_skipped() {
        assert_eq!(run_upload(std::path::Path::new("/tmp/x.png"), "  ").unwrap(), None);
        assert!(run_upload(std::path::Path::new("/tmp/x.png"), "false").is_err());
    }

    #[test]
    fn old_tasks_are_refused() {
        for t in ["PinToScreen", "ScrollingCapture", "OpenHistory"] {
            assert!(run(t, &Upload::None).unwrap_err().contains("Linux"), "{t}");
        }
        assert!(run("Quatsch", &Upload::None).unwrap_err().contains("Unbekannte"));
    }

    #[test]
    fn same_second_does_not_overwrite() {
        let dir = std::env::temp_dir().join(format!("raku-shots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = unique(&dir, "Bild 1.png");
        assert_eq!(first, dir.join("Bild 1.png"));
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(unique(&dir, "Bild 1.png"), dir.join("Bild 1 (2).png"));
        std::fs::write(dir.join("Bild 1 (2).png"), b"x").unwrap();
        assert_eq!(unique(&dir, "Bild 1.png"), dir.join("Bild 1 (3).png"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_shots_by_time() {
        let t = chrono::NaiveDate::from_ymd_opt(2026, 12, 28).unwrap().and_hms_opt(9, 5, 7).unwrap();
        assert_eq!(shot_name(&t, "png"), "Bild 2026-12-28 09-05-07.png");
    }
}
