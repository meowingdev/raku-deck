//! Name, Symbol und Kennfarbe eines Programms, aus seinem Audio-Strom und den .desktop-Dateien.

use crate::pulse::StreamInfo;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use resvg::tiny_skia::{Pixmap, Transform};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const SIZE: u32 = 64;

#[derive(Clone)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    /// Symbolname oder Pfad zur Symboldatei
    pub icon: String,
}

#[derive(Serialize)]
pub struct Icon {
    /// PNG als data-URL
    src: String,
    /// Auffälligste Farbe des Symbols; None bei grauen Symbolen
    color: Option<String>,
}

/// Das Wichtige aus einer .desktop-Datei
#[derive(Clone, Debug)]
pub struct Desktop {
    pub name: String,
    pub icon: Option<String>,
    /// Programmname ohne Pfad und Argumente
    pub exec: Option<String>,
    pub wm_class: Option<String>,
}

pub fn parse_desktop(text: &str) -> Option<Desktop> {
    let mut in_entry = false;
    let (mut name, mut icon, mut exec, mut wm_class) = (None, None, None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((k, v)) = line.split_once('=').filter(|_| in_entry) else { continue };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Icon" => icon = Some(v.trim().to_string()),
            "Exec" => {
                let first = v.split_whitespace().find(|w| !w.contains('=') && *w != "env");
                exec = first.and_then(|w| Path::new(w.trim_matches('"')).file_name()).map(|f| f.to_string_lossy().into_owned());
            }
            "StartupWMClass" => wm_class = Some(v.trim().to_string()),
            "NoDisplay" | "Hidden" if v.trim() == "true" => return None,
            _ => {}
        }
    }
    Some(Desktop { name: name?, icon, exec, wm_class })
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let rest = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    home.into_iter().chain(rest.split(':').filter(|d| !d.is_empty()).map(PathBuf::from)).collect()
}

/// Alle sichtbaren Anwendungen, einmal gelesen.
fn desktops() -> &'static [Desktop] {
    static ALL: OnceLock<Vec<Desktop>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = vec![];
        for d in data_dirs() {
            for e in std::fs::read_dir(d.join("applications")).into_iter().flatten().flatten() {
                if e.path().extension().is_some_and(|x| x == "desktop") {
                    all.extend(std::fs::read_to_string(e.path()).ok().as_deref().and_then(parse_desktop));
                }
            }
        }
        all
    })
}

pub fn describe_stream(s: &StreamInfo) -> AppInfo {
    describe_with(s, desktops())
}

fn describe_with(s: &StreamInfo, desktops: &[Desktop]) -> AppInfo {
    // pipewire-alsa nennt Programme „PipeWire ALSA [name]“.
    let alsa = s.app_name.strip_prefix("PipeWire ALSA [").and_then(|n| n.strip_suffix(']'));
    let app_name = if alsa.is_some() { "" } else { s.app_name.as_str() };
    let key = s.binary.clone().filter(|b| !b.is_empty()).or(alsa.map(str::to_string)).unwrap_or_else(|| app_name.to_string()).to_lowercase();
    let same = |x: &Option<String>| x.as_deref().is_some_and(|x| x.to_lowercase() == key);
    let found = desktops
        .iter()
        .find(|d| same(&d.exec) || same(&d.wm_class))
        .or_else(|| desktops.iter().find(|d| same(&d.icon) || d.name.to_lowercase() == key));
    let name = found.map(|d| d.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| {
        if app_name.is_empty() {
            let mut c = key.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        } else {
            app_name.to_string()
        }
    });
    let icon = found.and_then(|d| d.icon.clone()).or_else(|| s.icon_name.clone()).unwrap_or_else(|| key.clone());
    AppInfo { id: format!("app:{key}"), name, icon }
}

/// Sucht ein Symbol im hicolor-Thema und in pixmaps; große PNG zuerst, sonst SVG.
fn find_icon(name: &str) -> Option<PathBuf> {
    if Path::new(name).is_absolute() {
        return Some(PathBuf::from(name)).filter(|p| p.is_file());
    }
    let dirs = data_dirs();
    let themed = ["64x64", "48x48", "128x128", "256x256", "96x96", "512x512", "32x32", "scalable"];
    for size in themed {
        for d in &dirs {
            for ext in ["png", "svg"] {
                let p = d.join("icons/hicolor").join(size).join("apps").join(format!("{name}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    dirs.iter()
        .flat_map(|d| ["png", "svg"].map(|ext| d.join("pixmaps").join(format!("{name}.{ext}"))))
        .find(|p| p.is_file())
}

pub fn icon(name: &str) -> Option<Icon> {
    let path = find_icon(name)?;
    let data = std::fs::read(&path).ok()?;
    render(&data, path.extension().is_some_and(|x| x == "svg"))
}

/// Zeichnet das Symbol auf 64 × 64 und liefert es als PNG samt Kennfarbe.
fn render(data: &[u8], svg: bool) -> Option<Icon> {
    let mut out = Pixmap::new(SIZE, SIZE)?;
    if svg {
        let tree = resvg::usvg::Tree::from_data(data, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        let scale = SIZE as f32 / size.width().max(size.height());
        resvg::render(&tree, Transform::from_scale(scale, scale), &mut out.as_mut());
    } else {
        let src = Pixmap::decode_png(data).ok()?;
        let scale = SIZE as f32 / src.width().max(src.height()) as f32;
        out.draw_pixmap(0, 0, src.as_ref(), &Default::default(), Transform::from_scale(scale, scale), None);
    }
    let rgba: Vec<u8> = out.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect();
    let png = out.encode_png().ok()?;
    Some(Icon { src: format!("data:image/png;base64,{}", B64.encode(png)), color: accent(&rgba) })
}

fn accent(rgba: &[u8]) -> Option<String> {
    let (mut sum, mut total, mut opaque) = ([0f32; 3], 0f32, 0f32);
    for p in rgba.as_chunks::<4>().0 {
        let a = p[3] as f32 / 255.0;
        let c = [p[0] as f32, p[1] as f32, p[2] as f32];
        let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let weight = a * ((max - min) / 255.0).powi(2);
        opaque += a;
        total += weight;
        (0..3).for_each(|i| sum[i] += c[i] * weight);
    }
    if total < opaque * 0.02 {
        return None;
    }
    let c = sum.map(|s| s / total);
    let max = c[0].max(c[1]).max(c[2]);
    // Etwas Weiß dazu, damit auch dunkles Blau auf Schwarz lesbar bleibt.
    let [r, g, b] = c.map(|v| (v / max * 215.0 + 40.0).round() as u8);
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_ignores_grey() {
        assert_eq!(accent(&[90, 90, 90, 255].repeat(16)), None);
        let mut px = [255u8, 255, 255, 255].repeat(8);
        px.extend([20u8, 40, 200, 255].repeat(8));
        assert_eq!(accent(&px).as_deref(), Some("#3e53ff"));
    }

    fn stream(binary: Option<&str>, app: &str) -> crate::pulse::StreamInfo {
        crate::pulse::StreamInfo {
            index: 1,
            target: 0,
            pid: Some(42),
            app_name: app.into(),
            icon_name: None,
            binary: binary.map(Into::into),
            media_name: "Playback".into(),
            channels: 2,
            volume: 1.0,
            mute: false,
        }
    }

    #[test]
    fn app_id_prefers_binary() {
        let none: [Desktop; 0] = [];
        assert_eq!(describe_with(&stream(Some("firefox"), "Firefox"), &none).id, "app:firefox");
        assert_eq!(describe_with(&stream(None, "Firefox"), &none).id, "app:firefox");
        assert_eq!(describe_with(&stream(None, "Firefox"), &none).name, "Firefox");
        // Ohne Namen: Programmname mit großem Anfangsbuchstaben
        assert_eq!(describe_with(&stream(Some("obs"), ""), &none).name, "Obs");
        // Programme über ALSA kommen mit fremdem Namen.
        let alsa = describe_with(&stream(None, "PipeWire ALSA [mechvibes]"), &none);
        assert_eq!((alsa.id.as_str(), alsa.name.as_str()), ("app:mechvibes", "Mechvibes"));
    }

    #[test]
    fn desktop_name_is_read() {
        let d = parse_desktop("[Desktop Entry]\nName=Spotify\nName[de]=Spotify DE\nExec=/usr/bin/spotify %U\nIcon=spotify-client\n\n[Desktop Action x]\nName=Nein\n").unwrap();
        assert_eq!((d.name.as_str(), d.icon.as_deref(), d.exec.as_deref()), ("Spotify", Some("spotify-client"), Some("spotify")));
        let a = describe_with(&stream(Some("spotify"), "spotify"), &[d]);
        assert_eq!((a.name.as_str(), a.icon.as_str()), ("Spotify", "spotify-client"));
        assert!(parse_desktop("[Desktop Entry]\nName=Versteckt\nNoDisplay=true\n").is_none());
    }

    #[test]
    fn svg_icon_renders() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#1060e0"/></svg>"##;
        let i = render(svg, true).unwrap();
        assert!(i.src.starts_with("data:image/png;base64,"));
        assert_eq!(i.color.as_deref(), Some("#3784ff"));
    }
}
