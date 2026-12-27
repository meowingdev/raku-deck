//! Name, Symbol und Kennfarbe eines Programms aus seiner exe.

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::Serialize;
use std::ffi::c_void;
use std::path::Path;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PWSTR, w};

const SIZE: i32 = 64;

#[derive(Clone)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Serialize)]
pub struct Icon {
    /// PNG als data-URL
    src: String,
    /// Auffälligste Farbe des Symbols; None bei grauen Symbolen
    color: Option<String>,
}

pub fn describe(pid: u32) -> Option<AppInfo> {
    let path = unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        res.ok()?;
        String::from_utf16_lossy(&buf[..len as usize])
    };
    let stem = Path::new(&path).file_stem()?.to_string_lossy().into_owned();
    let name = file_description(&path).unwrap_or_else(|| {
        let mut c = stem.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    });
    Some(AppInfo { id: format!("app:{}", stem.to_lowercase()), name, path })
}

/// Der Klartextname, den auch der Task-Manager zeigt.
fn file_description(path: &str) -> Option<String> {
    let file = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).ok()?;
        let (mut ptr, mut len) = (std::ptr::null_mut::<c_void>(), 0u32);
        if !VerQueryValueW(data.as_ptr().cast(), w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() || len < 4 {
            return None;
        }
        let lang = std::slice::from_raw_parts(ptr as *const u16, 2);
        let key = HSTRING::from(format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", lang[0], lang[1]));
        if !VerQueryValueW(data.as_ptr().cast(), &key, &mut ptr, &mut len).as_bool() || len == 0 {
            return None;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize));
        let text = text.trim_matches(['\0', ' ']);
        // Manche Programme schreiben dort ganze Sätze hinein.
        (!text.is_empty() && text.chars().count() <= 24).then(|| text.to_string())
    }
}

pub fn icon(path: &str) -> Option<Icon> {
    let mut file = [0u16; 260];
    let wide: Vec<u16> = path.encode_utf16().collect();
    file.get_mut(..wide.len())?.copy_from_slice(&wide);
    if wide.len() == file.len() {
        return None; // kein Platz für die Endnull
    }
    let mut rgba = unsafe {
        let mut icons = [HICON::default()];
        let n = PrivateExtractIconsW(&file, 0, SIZE, SIZE, Some(&mut icons), None, 0);
        if n == 0 || n == u32::MAX || icons[0].is_invalid() {
            return None;
        }
        let pixels = pixels(icons[0]);
        let _ = DestroyIcon(icons[0]);
        pixels?
    };
    if rgba.chunks_exact(4).all(|p| p[3] == 0) {
        rgba.chunks_exact_mut(4).for_each(|p| p[3] = 255); // alte Symbole ohne Alphakanal
    }
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, SIZE as u32, SIZE as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().ok()?.write_image_data(&rgba).ok()?;
    Some(Icon { src: format!("data:image/png;base64,{}", B64.encode(png)), color: accent(&rgba) })
}

unsafe fn pixels(icon: HICON) -> Option<Vec<u8>> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let mut buf = vec![0u8; (SIZE * SIZE * 4) as usize];
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE, // von oben nach unten
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = GetDC(None);
        let lines = GetDIBits(dc, info.hbmColor, 0, SIZE as u32, Some(buf.as_mut_ptr().cast()), &mut bmi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        buf.chunks_exact_mut(4).for_each(|p| p.swap(0, 2)); // BGRA -> RGBA
        (lines == SIZE).then_some(buf)
    }
}

/// Mittelwert, gewichtet nach Sättigung, danach auf volle Helligkeit gezogen.
fn accent(rgba: &[u8]) -> Option<String> {
    let (mut sum, mut total, mut opaque) = ([0f32; 3], 0f32, 0f32);
    for p in rgba.chunks_exact(4) {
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

    #[test]
    fn reads_explorer() {
        assert!(icon(r"C:\Windows\explorer.exe").unwrap().src.len() > 500);
        assert!(file_description(r"C:\Windows\explorer.exe").is_some());
    }
}
