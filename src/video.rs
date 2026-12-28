//! Bewegter Hintergrund: macht aus einem GIF ein H.264-Video.
//! GIFs rechnet ein Tablet Bild für Bild auf dem Hauptprozessor, Videos auf einem eigenen Chip.

use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, ImageDecoder};
use std::io::Cursor;
use std::path::Path;

const LONG_SIDE: u32 = 1280;
const FAIL: &str = "Das GIF ließ sich nicht umwandeln";

pub fn is_gif(data: &[u8]) -> bool {
    data.starts_with(b"GIF8")
}

/// Zielgröße: höchstens LONG_SIDE, gerade Kanten, nicht kleiner als der Encoder verträgt.
fn fit(w: u32, h: u32) -> (u32, u32) {
    let scale = (LONG_SIDE as f64 / w.max(h) as f64).min(1.0);
    let even = |n: u32| ((n as f64 * scale / 2.0).round() as u32 * 2).max(64);
    (even(w), even(h))
}

/// None: Das GIF hat nur ein Bild, da lohnt kein Video. `tmp` ist der Arbeitsplatz für ffmpeg
/// und ist danach wieder weg.
pub fn from_gif(data: &[u8], tmp: &Path) -> Result<Option<Vec<u8>>, String> {
    let bad = |e: image::ImageError| format!("{FAIL}: {e}");
    let decoder = GifDecoder::new(Cursor::new(data)).map_err(bad)?;
    let (w, h) = decoder.dimensions();
    // Ein paar KB können riesige Flächen beschreiben.
    if w as u64 * h as u64 > 4096 * 4096 {
        return Err(format!("{FAIL}: {w} x {h}"));
    }
    let mut frames = decoder.into_frames();
    frames.next().ok_or(FAIL)?.map_err(bad)?;
    if frames.next().transpose().map_err(bad)?.is_none() {
        return Ok(None);
    }
    let (w, h) = fit(w, h);
    let gif = tmp.with_extension("gif");
    let res = (|| {
        std::fs::write(&gif, data).map_err(|e| format!("{FAIL}: {e}"))?;
        // Durchsichtiges wird schwarz; höchstens 30 Bilder pro Sekunde, wie bisher.
        let filter = format!("color=black:s={w}x{h}[bg];[0:v]scale={w}:{h}:flags=lanczos[fg];[bg][fg]overlay=shortest=1,fps=30,format=yuv420p");
        crate::tools::run(
            "ffmpeg",
            &["-y", "-v", "error", "-i", &gif.to_string_lossy(), "-filter_complex", &filter, "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-movflags", "+faststart", "-an", &tmp.to_string_lossy()],
        )
        .map_err(|e| format!("{FAIL}: {e}"))?;
        std::fs::read(tmp).map_err(|e| format!("{FAIL}: {e}"))
    })();
    let _ = std::fs::remove_file(&gif);
    let _ = std::fs::remove_file(tmp);
    res.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba, RgbaImage};

    fn gif(frames: u32, w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![];
        let mut e = GifEncoder::new(&mut out);
        for i in 0..frames {
            let img = RgbaImage::from_fn(w, h, |x, y| Rgba([(x * 255 / w) as u8, (y * 255 / h) as u8, (i * 20) as u8, 255]));
            e.encode_frame(Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(50, 1))).unwrap();
        }
        drop(e);
        out
    }

    #[test]
    fn makes_mp4() {
        let tmp = std::env::temp_dir().join("raku video test.mp4");
        // Ungerade Kanten und ein winziges Bild
        for (w, h) in [(321, 175), (20, 10)] {
            let v = from_gif(&gif(8, w, h), &tmp).unwrap().unwrap();
            assert_eq!(&v[4..8], b"ftyp");
            assert!(v.len() > 500 && !tmp.exists() && !tmp.with_extension("gif").exists());
        }
        assert!(from_gif(&gif(1, 40, 40), &tmp).unwrap().is_none());
        assert!(from_gif(b"GIF89a kaputt", &tmp).is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!(fit(750, 414), (750, 414));
        assert_eq!(fit(3000, 1201), (1280, 512));
        assert_eq!(fit(5, 5), (64, 64));
    }
}
