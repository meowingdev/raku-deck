//! Bewegter Hintergrund: macht aus einem GIF ein H.264-Video.
//! GIFs rechnet ein Tablet Bild für Bild auf dem Hauptprozessor, Videos auf einem eigenen Chip.

use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, ImageDecoder, RgbaImage};
use std::io::Cursor;
use std::path::Path;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::HSTRING;

const LONG_SIDE: u32 = 1280;
/// 100-ns-Schritte
const SECOND: i64 = 10_000_000;
const MIN_GAP: i64 = SECOND / 30;
const MAX_LENGTH: i64 = 60 * SECOND;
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

/// NV12 nach BT.709, eingeschränkter Wertebereich. Durchsichtiges wird schwarz.
fn nv12(img: &RgbaImage, out: &mut [u8]) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let rgb = |x: usize, y: usize| {
        let p = &img.as_raw()[(y * w + x) * 4..][..4];
        let a = p[3] as f32 / 255.0;
        [p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a]
    };
    let (luma, chroma) = out.split_at_mut(w * h);
    for y in 0..h {
        for x in 0..w {
            let [r, g, b] = rgb(x, y);
            luma[y * w + x] = (16.0 + 0.1826 * r + 0.6142 * g + 0.0620 * b).round() as u8;
        }
    }
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let mut sum = [0f32; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let c = rgb(x * 2 + dx, y * 2 + dy);
                (0..3).for_each(|i| sum[i] += c[i] / 4.0);
            }
            let [r, g, b] = sum;
            chroma[y * w + x * 2] = (128.0 - 0.1006 * r - 0.3386 * g + 0.4392 * b).round() as u8;
            chroma[y * w + x * 2 + 1] = (128.0 + 0.4392 * r - 0.3989 * g - 0.0403 * b).round() as u8;
        }
    }
}

struct Writer {
    sink: IMFSinkWriter,
    stream: u32,
    size: usize,
}

impl Writer {
    fn new(file: &Path, w: u32, h: u32) -> windows::core::Result<Self> {
        unsafe {
            let pair = |a: u32, b: u32| ((a as u64) << 32) | b as u64;
            let kind = |sub| -> windows::core::Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pair(30, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(t)
            };
            let sink = MFCreateSinkWriterFromURL(&HSTRING::from(file), None, None)?;
            let target = kind(&MFVideoFormat_H264)?;
            target.SetUINT32(&MF_MT_AVG_BITRATE, (w * h * 5).clamp(600_000, 5_000_000))?;
            let stream = sink.AddStream(&target)?;
            sink.SetInputMediaType(stream, &kind(&MFVideoFormat_NV12)?, None)?;
            sink.BeginWriting()?;
            Ok(Writer { sink, stream, size: (w * h * 3 / 2) as usize })
        }
    }

    fn frame(&self, img: &RgbaImage, at: i64, length: i64) -> windows::core::Result<()> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(self.size as u32)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            nv12(img, std::slice::from_raw_parts_mut(data, self.size));
            buffer.Unlock()?;
            buffer.SetCurrentLength(self.size as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(at)?;
            sample.SetSampleDuration(length)?;
            self.sink.WriteSample(self.stream, &sample)
        }
    }
}

/// None: Das GIF hat nur ein Bild, da lohnt kein Video.
pub fn from_gif(data: &[u8], tmp: &Path) -> Result<Option<Vec<u8>>, String> {
    let bad = |e: image::ImageError| format!("{FAIL}: {e}");
    let decoder = GifDecoder::new(Cursor::new(data)).map_err(bad)?;
    let (w, h) = decoder.dimensions();
    // Ein paar KB können riesige Flächen beschreiben.
    if w as u64 * h as u64 > 4096 * 4096 {
        return Err(format!("{FAIL}: {w} x {h}"));
    }
    let (w, h) = fit(w, h);
    let mut frames = decoder.into_frames().map(|f| {
        f.map(|f| {
            let (n, d) = f.delay().numer_denom_ms();
            let ms = n as i64 / d.max(1) as i64;
            // Wie im Browser: Unsinnig kurze Zeiten bedeuten 100 ms.
            let length = if ms <= 10 { 100 } else { ms } * SECOND / 1000;
            (f.into_buffer(), length)
        })
    });
    let first = frames.next().ok_or(FAIL)?.map_err(bad)?;
    let Some(second) = frames.next() else { return Ok(None) };

    let res = (|| {
        let win = |e: windows::core::Error| format!("{FAIL}: {e}");
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(win)?;
        }
        let writer = Writer::new(tmp, w, h).map_err(win)?;
        // Schneller als 30 Bilder pro Sekunde lohnt nicht: Kurze Bilder gehen im vorigen auf.
        let (mut at, mut held) = (0, first);
        for next in std::iter::once(second).chain(frames) {
            let (img, length) = next.map_err(bad)?;
            if held.1 < MIN_GAP {
                held.1 += length;
                continue;
            }
            writer.frame(&scaled(&held.0, w, h), at, held.1).map_err(win)?;
            at += held.1;
            held = (img, length);
            if at > MAX_LENGTH {
                break;
            }
        }
        writer.frame(&scaled(&held.0, w, h), at, held.1).map_err(win)?;
        unsafe { writer.sink.Finalize().map_err(win)? };
        drop(writer);
        std::fs::read(tmp).map_err(|e| format!("{FAIL}: {e}"))
    })();
    let _ = std::fs::remove_file(tmp);
    res.map(Some)
}

fn scaled(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    if img.dimensions() == (w, h) { img.clone() } else { image::imageops::resize(img, w, h, FilterType::Triangle) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba};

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
        let tmp = std::env::temp_dir().join("raku-video-test.mp4");
        // Ungerade Kanten und ein winziges Bild
        for (w, h) in [(321, 175), (20, 10)] {
            let v = from_gif(&gif(8, w, h), &tmp).unwrap().unwrap();
            assert_eq!(&v[4..8], b"ftyp");
            assert!(v.len() > 500 && !tmp.exists());
        }
        assert!(from_gif(&gif(1, 40, 40), &tmp).unwrap().is_none());
        assert!(from_gif(b"GIF89a kaputt", &tmp).is_err());
    }

    #[test]
    fn sizes_and_colors() {
        assert_eq!(fit(750, 414), (750, 414));
        assert_eq!(fit(3000, 1201), (1280, 512));
        assert_eq!(fit(5, 5), (64, 64));
        let at = |c: [u8; 4]| {
            let mut out = [0; 6];
            nv12(&RgbaImage::from_pixel(2, 2, Rgba(c)), &mut out);
            [out[0], out[4], out[5]]
        };
        assert_eq!(at([0, 0, 0, 255]), [16, 128, 128]);
        assert_eq!(at([255, 255, 255, 255]), [235, 128, 128]);
        assert_eq!(at([255, 0, 0, 255]), [63, 102, 240]);
        assert_eq!(at([255, 255, 255, 0]), [16, 128, 128]);
    }
}
