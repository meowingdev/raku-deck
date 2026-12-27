//! Clips: schneidet aus der Datei des OBS-Replay-Puffers die letzten Sekunden heraus,
//! ohne neu zu kodieren, und benennt das Ergebnis.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{GUID, HSTRING};

/// 100-ns-Schritte
const SECOND: i64 = 10_000_000;

pub fn valid_length(seconds: u32) -> bool {
    matches!(seconds, 15 | 30 | 60 | 180)
}

/// Dateiname aus der Ortszeit, z. B. `Clip 2026-12-26 21-04-03 (30 s).mp4`.
pub fn clip_name(t: &SYSTEMTIME, seconds: u32) -> String {
    format!(
        "Clip {:04}-{:02}-{:02} {:02}-{:02}-{:02} ({seconds} s).mp4",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

pub fn now_local() -> SYSTEMTIME {
    unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }
}

/// Schreibt die letzten `seconds` von `src` nach `dst` und gibt die Länge des Clips zurück.
/// Ist `src` kürzer, kommt alles hinein. `src` bleibt unverändert.
pub fn trim(src: &Path, dst: &Path, seconds: u32) -> Result<Duration, String> {
    let res = unsafe { copy_tail(src, dst, seconds as i64 * SECOND) };
    if res.is_err() {
        let _ = std::fs::remove_file(dst);
    }
    res.map(|ticks| Duration::from_nanos(ticks.max(0) as u64 * 100)).map_err(|e| format!("Clip: {}", e.message()))
}

/// Sperre gegen einen zweiten Clip, solange einer läuft; gibt sie beim Verlassen frei.
pub struct Busy<'a>(&'a AtomicBool);

impl<'a> Busy<'a> {
    pub fn start(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Busy(flag))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Macht aus der gespeicherten Puffer-Datei `raw` den Clip `name` daneben.
/// Gibt die Datei zum Hochladen zurück; scheitert das Zuschneiden, ist das `raw` samt Grund.
pub fn finish(raw: &Path, seconds: u32, name: &str) -> (PathBuf, Option<String>) {
    let dst = raw.with_file_name(name);
    if seconds >= 180 {
        return match std::fs::rename(raw, &dst) {
            Ok(()) => (dst, None),
            Err(e) => (raw.into(), Some(format!("Clip: {e}"))),
        };
    }
    match trim(raw, &dst, seconds) {
        Ok(_) => {
            let _ = std::fs::remove_file(raw);
            (dst, None)
        }
        Err(e) => (raw.into(), Some(e)),
    }
}

struct Stream {
    reader: u32,
    writer: u32,
    video: bool,
}

/// Reicht alle Datenströme ab dem Keyframe vor (Ende − `length`) durch, Zeiten ab 0.
unsafe fn copy_tail(src: &Path, dst: &Path, length: i64) -> windows::core::Result<i64> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(src.as_os_str()), None)?;
        let duration = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
        let duration = u64::try_from(&duration)? as i64;

        let sink = MFCreateSinkWriterFromURL(&HSTRING::from(dst.as_os_str()), None, None)?;
        let mut streams = Vec::new();
        for i in 0.. {
            let Ok(kind) = reader.GetNativeMediaType(i, 0) else { break };
            let major = kind.GetGUID(&MF_MT_MAJOR_TYPE)?;
            if major != MFMediaType_Video && major != MFMediaType_Audio {
                reader.SetStreamSelection(i, false)?;
                continue;
            }
            reader.SetStreamSelection(i, true)?;
            reader.SetCurrentMediaType(i, None, &kind)?;
            let writer = sink.AddStream(&kind)?;
            sink.SetInputMediaType(writer, &kind, None)?;
            streams.push(Stream { reader: i, writer, video: major == MFMediaType_Video });
        }
        if streams.is_empty() {
            return Err(windows::core::Error::from(MF_E_INVALIDMEDIATYPE));
        }
        let start = (duration - length).max(0);
        if start > 0 {
            reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start))?;
        }
        sink.BeginWriting()?;

        // Nullpunkt ist die Dekodierzeit des ersten Videobilds (bei B-Frames liegt sie vor seiner
        // Anzeigezeit), so wird keine Zeit negativ. Ton davor wartet, bis der Nullpunkt feststeht.
        let has_video = streams.iter().any(|s| s.video);
        let mut zero: Option<i64> = None;
        let mut waiting: Vec<(u32, IMFSample, i64)> = Vec::new();
        let (mut ended, mut end) = (0, 0i64);
        let write = |writer: u32, s: &IMFSample, at: i64, zero: i64, end: &mut i64| -> windows::core::Result<()> {
            let t = at - zero;
            if t < 0 {
                return Ok(()); // Ton vor dem ersten Bild
            }
            s.SetSampleTime(t)?;
            // Die Dekodierzeit mitverschieben, sonst rechnet die MP4-Datei mit der alten Länge.
            if let Ok(dts) = s.GetUINT64(&MFSampleExtension_DecodeTimestamp) {
                s.SetUINT64(&MFSampleExtension_DecodeTimestamp, (dts as i64 - zero).max(0) as u64)?;
            }
            *end = (*end).max(t + s.GetSampleDuration().unwrap_or(0));
            sink.WriteSample(writer, s)
        };
        while ended < streams.len() {
            let (mut index, mut flags, mut at) = (0u32, 0u32, 0i64);
            let mut sample = None;
            reader.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut index),
                Some(&mut flags),
                Some(&mut at),
                Some(&mut sample),
            )?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                ended += 1;
                continue;
            }
            let (Some(sample), Some(stream)) = (sample, streams.iter().find(|s| s.reader == index)) else { continue };
            if zero.is_none() && (stream.video || !has_video) {
                let z = sample.GetUINT64(&MFSampleExtension_DecodeTimestamp).map_or(at, |d| (d as i64).min(at));
                zero = Some(z);
                for (w, s, t) in waiting.drain(..) {
                    write(w, &s, t, z, &mut end)?;
                }
            }
            match zero {
                Some(z) => write(stream.writer, &sample, at, z, &mut end)?,
                None => waiting.push((stream.writer, sample, at)),
            }
        }
        sink.Finalize()?;
        Ok(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::HSTRING;

    const SECOND: i64 = 10_000_000;

    fn dir() -> std::path::PathBuf {
        let n = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("raku-clip-test-{n}-{:?}", std::thread::current().id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn ten_seconds(file: &Path) {
        make_video(file, false)
    }

    /// 10 s, 30 Bilder/s, ein Keyframe pro Sekunde, dazu AAC-Ton: wie ein Replay von OBS.
    /// Mit `b_frames` umsortiert wie bei NVENC in OBS (Anzeige- und Dekodierzeit verschieden).
    fn make_video(file: &Path, b_frames: bool) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE).unwrap();
            let pair = |a: u32, b: u32| ((a as u64) << 32) | b as u64;
            let (w, h) = (64u32, 48u32);
            let video = |sub: &windows::core::GUID| {
                let t = MFCreateMediaType().unwrap();
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
                t.SetGUID(&MF_MT_SUBTYPE, sub).unwrap();
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).unwrap();
                t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h)).unwrap();
                t.SetUINT64(&MF_MT_FRAME_RATE, pair(30, 1)).unwrap();
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1)).unwrap();
                t
            };
            let audio = |sub: &windows::core::GUID| {
                let t = MFCreateMediaType().unwrap();
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).unwrap();
                t.SetGUID(&MF_MT_SUBTYPE, sub).unwrap();
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).unwrap();
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000).unwrap();
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).unwrap();
                t
            };
            let sink = MFCreateSinkWriterFromURL(&HSTRING::from(file.as_os_str()), None, None).unwrap();
            let out_v = video(&MFVideoFormat_H264);
            out_v.SetUINT32(&MF_MT_AVG_BITRATE, 300_000).unwrap();
            if b_frames {
                out_v.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32).unwrap();
            }
            let v = sink.AddStream(&out_v).unwrap();
            let params = { let mut a = None; MFCreateAttributes(&mut a, 1).unwrap(); a.unwrap() };
            params.SetUINT32(&CODECAPI_AVEncMPVGOPSize, 30).unwrap();
            if b_frames {
                params.SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 2).unwrap();
            }
            sink.SetInputMediaType(v, &video(&MFVideoFormat_NV12), &params).unwrap();
            let out_a = audio(&MFAudioFormat_AAC);
            out_a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16000).unwrap();
            let a = sink.AddStream(&out_a).unwrap();
            let pcm = audio(&MFAudioFormat_PCM);
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4).unwrap();
            pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192000).unwrap();
            sink.SetInputMediaType(a, &pcm, None).unwrap();
            sink.BeginWriting().unwrap();
            let sample = |bytes: &[u8], at: i64, len: i64| {
                let b = MFCreateMemoryBuffer(bytes.len() as u32).unwrap();
                let mut p = std::ptr::null_mut();
                b.Lock(&mut p, None, None).unwrap();
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
                b.Unlock().unwrap();
                b.SetCurrentLength(bytes.len() as u32).unwrap();
                let s = MFCreateSample().unwrap();
                s.AddBuffer(&b).unwrap();
                s.SetSampleTime(at).unwrap();
                s.SetSampleDuration(len).unwrap();
                s
            };
            let frame = SECOND / 30;
            for i in 0..300i64 {
                let px = vec![(i % 200) as u8 + 16; (w * h * 3 / 2) as usize];
                sink.WriteSample(v, &sample(&px, i * frame, frame)).unwrap();
                // 1/30 s Ton: 1600 Frames à 4 Byte
                let tone: Vec<u8> = (0..1600).flat_map(|k| (((k + i) % 64 * 256) as i16).to_le_bytes().repeat(2)).collect();
                sink.WriteSample(a, &sample(&tone, i * frame, frame)).unwrap();
            }
            sink.Finalize().unwrap();
        }
    }

    /// Länge und erste Zeitstempel: [Video, Ton].
    fn probe(file: &Path) -> (Duration, [i64; 2]) {
        unsafe {
            let r = MFCreateSourceReaderFromURL(&HSTRING::from(file.as_os_str()), None).unwrap();
            let d = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION).unwrap();
            let len = Duration::from_nanos(d.Anonymous.Anonymous.Anonymous.uhVal * 100);
            let mut first = [0; 2];
            for stream in 0..2u32 {
                let major = r.GetNativeMediaType(stream, 0).unwrap().GetGUID(&MF_MT_MAJOR_TYPE).unwrap();
                let (mut flags, mut at) = (0u32, 0i64);
                let mut s = None;
                r.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut at), Some(&mut s)).unwrap();
                first[usize::from(major != MFMediaType_Video)] = at;
            }
            (len, first)
        }
    }

    #[test]
    fn names_clip_with_length() {
        let t = SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 26, wHour: 21, wMinute: 4, wSecond: 3, ..Default::default() };
        assert_eq!(clip_name(&t, 30), "Clip 2026-12-26 21-04-03 (30 s).mp4");
        assert_eq!(clip_name(&t, 180), "Clip 2026-12-26 21-04-03 (180 s).mp4");
    }

    #[test]
    fn only_four_lengths() {
        assert!([15, 30, 60, 180].into_iter().all(valid_length));
        assert!(!valid_length(0) && !valid_length(45) && !valid_length(181));
    }

    #[test]
    fn trims_to_last_seconds() {
        let d = dir();
        let (src, out) = (d.join("replay.mp4"), d.join("clip.mp4"));
        ten_seconds(&src);
        let got = trim(&src, &out, 4).unwrap();
        assert!(got >= Duration::from_secs(4) && got <= Duration::from_millis(5100), "{got:?}");
        let (len, first) = probe(&out);
        assert!(len >= Duration::from_secs(4) && len <= Duration::from_millis(5200), "{len:?}");
        // Video beginnt bei 0, der Ton höchstens ein paar Millisekunden daneben
        assert_eq!(first[0], 0);
        assert!(first[1].abs() < SECOND / 10, "{first:?}");
        assert!(src.exists());
    }

    /// Zeiten des Videos in Lesereihenfolge: (Anzeigezeit, Dekodierzeit).
    fn video_times(file: &Path) -> Vec<(i64, Option<u64>)> {
        unsafe {
            let r = MFCreateSourceReaderFromURL(&HSTRING::from(file.as_os_str()), None).unwrap();
            let v = (0..2u32).find(|&i| r.GetNativeMediaType(i, 0).unwrap().GetGUID(&MF_MT_MAJOR_TYPE).unwrap() == MFMediaType_Video).unwrap();
            let mut out = vec![];
            loop {
                let (mut flags, mut at) = (0u32, 0i64);
                let mut s = None;
                r.ReadSample(v, 0, None, Some(&mut flags), Some(&mut at), Some(&mut s)).unwrap();
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return out;
                }
                if let Some(s) = s {
                    out.push((at, s.GetUINT64(&MFSampleExtension_DecodeTimestamp).ok()));
                }
            }
        }
    }

    #[test]
    fn trims_b_frame_video() {
        let d = dir();
        let (src, out) = (d.join("replay.mp4"), d.join("clip.mp4"));
        make_video(&src, true);
        // Sonst prüft der Test nichts: Die Quelle muss wirklich umsortiert sein.
        let times = video_times(&src);
        assert!(times.windows(2).any(|w| w[1].0 < w[0].0), "Quelle ohne B-Frames");
        trim(&src, &out, 4).unwrap();
        let (len, first) = probe(&out);
        assert!(len >= Duration::from_secs(4) && len <= Duration::from_millis(5200), "{len:?}");
        let times = video_times(&out);
        assert!(times.iter().all(|t| t.0 >= 0), "{:?}", &times[..5]);
        assert!(first[0] < SECOND / 10, "{first:?}");
    }

    #[test]
    fn shorter_buffer_keeps_everything() {
        let d = dir();
        let (src, out) = (d.join("replay.mp4"), d.join("clip.mp4"));
        ten_seconds(&src);
        let got = trim(&src, &out, 15).unwrap();
        assert!(got >= Duration::from_millis(9900), "{got:?}");
    }

    #[test]
    fn second_press_waits_for_first() {
        let flag = std::sync::atomic::AtomicBool::new(false);
        let first = Busy::start(&flag).unwrap();
        assert!(Busy::start(&flag).is_none());
        drop(first);
        assert!(Busy::start(&flag).is_some());
    }

    #[test]
    fn finish_trims_and_removes_replay() {
        let d = dir();
        let raw = d.join("Replay 1.mp4");
        ten_seconds(&raw);
        let (file, err) = finish(&raw, 15, "Clip x (15 s).mp4");
        assert_eq!((file, err), (d.join("Clip x (15 s).mp4"), None));
        assert!(d.join("Clip x (15 s).mp4").exists() && !raw.exists());
    }

    #[test]
    fn finish_renames_full_length() {
        let d = dir();
        let raw = d.join("Replay 2.mp4");
        std::fs::write(&raw, b"ganzer puffer").unwrap();
        let (file, err) = finish(&raw, 180, "Clip y (180 s).mp4");
        assert_eq!((file.clone(), err), (d.join("Clip y (180 s).mp4"), None));
        assert_eq!(std::fs::read(file).unwrap(), b"ganzer puffer");
    }

    #[test]
    fn finish_keeps_replay_when_trim_fails() {
        let d = dir();
        let raw = d.join("Replay 3.mp4");
        std::fs::write(&raw, b"kein video").unwrap();
        let (file, err) = finish(&raw, 30, "Clip z (30 s).mp4");
        assert_eq!(file, raw);
        assert!(err.unwrap().starts_with("Clip:"));
        assert!(raw.exists() && !d.join("Clip z (30 s).mp4").exists());
    }

    #[test]
    fn broken_file_fails_and_keeps_source() {
        let d = dir();
        let (bad, out) = (d.join("replay.mp4"), d.join("clip.mp4"));
        std::fs::write(&bad, b"kein video").unwrap();
        assert!(trim(&bad, &out, 15).unwrap_err().starts_with("Clip:"));
        assert_eq!(std::fs::read(&bad).unwrap(), b"kein video");
        assert!(!out.exists());
    }
}
