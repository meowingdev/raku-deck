//! Name, Symbol und Kennfarbe eines Programms.

use serde::Serialize;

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

pub fn describe(_pid: u32) -> Option<AppInfo> {
    None
}

pub fn icon(_path: &str) -> Option<Icon> {
    None
}

#[allow(dead_code)]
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
}
