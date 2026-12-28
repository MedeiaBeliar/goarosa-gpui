use super::{dash, model::*};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    io::{BufReader, Read, Seek},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use serde_json::Value;
use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
    core::HSTRING,
};
pub fn scan(
    path: &Path,
    id: &str,
    gpu: bool,
    stop: &AtomicBool,
    progress: impl Fn(u32, usize),
) -> Result<Value> {
    analyze(id, stop, progress, |cb| frames(path, gpu, cb))
}
pub fn stream(
    input: impl Read,
    id: &str,
    gpu: bool,
    stop: &AtomicBool,
    progress: impl Fn(u32, usize),
) -> Result<Value> {
    analyze(id, stop, progress, |cb| {
        dash::stream(input, 3, gpu, |frame, t| cb(dash::rgb(frame), t))?;
        Ok(())
    })
}
#[derive(Debug)]
pub struct NoLabels;
impl std::fmt::Display for NoLabels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "반복 확인된 후원 문구가 없습니다.")
    }
}
impl std::error::Error for NoLabels {}
fn label_pattern() -> regex::Regex {
    // Windows Korean OCR can read 캐시로 as 개시로 and a grouping comma as a dot.
    // Accept the latter spelling only within a donation sentence.
    regex::Regex::new(r"^([가-힣a-zA-Z0-9_]{1,25})님(?:이|께서|가)?([0-9]{1,3}(?:[,.，][0-9]{3})+|[0-9]{3})(?:캐시|캐쉬|원|개시로후원)").unwrap()
}
#[test]
fn banner_variants() {
    let re = label_pattern();
    for s in [
        "테스트님이4,600캐시",
        "테스트님이4.600개시로후원해주셨습니다",
        "테스트님이100원",
    ] {
        assert!(re.is_match(s))
    }
    for s in [
        "님이4,600캐시",
        "테스트님이44600캐시",
        "테스트님이4.60개시로후원",
        "테스트님이4,600개시",
    ] {
        assert!(!re.is_match(s))
    }
}
fn analyze(
    id: &str,
    stop: &AtomicBool,
    progress: impl Fn(u32, usize),
    decode: impl FnOnce(&mut dyn FnMut(Vec<u8>, u32) -> Result<()>) -> Result<()>,
) -> Result<Value> {
    let engine = OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from("ko"))?)
        .context("Windows 한국어 OCR 언어 팩을 설치하세요.")?;
    let pattern = label_pattern();
    let mut groups = BTreeMap::<String, Vec<u32>>::new();
    let mut last_seen = BTreeMap::<String, u32>::new();
    let mut recent = std::collections::VecDeque::<(u32, String)>::new();
    decode(&mut |rgb, sec| {
        if stop.load(Ordering::Relaxed) {
            bail!("수집을 중지했습니다.")
        }
        if sec % 12 == 0 {
            progress(sec, groups.len());
        }
        let Some(pixels) = strip(&rgb) else {
            return Ok(());
        };
        let buf = CryptographicBuffer::CreateFromByteArray(&pixels)?;
        let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Gray8, 800, 80)?;
        let s = engine
            .RecognizeAsync(&bmp)?
            .join()?
            .Text()?
            .to_string()
            .replace(char::is_whitespace, "");
        let Some(m) = pattern.captures(&s) else {
            return Ok(());
        };
        let p = pair(&m[1], m[2].replace([',', '，', '.'], "").parse()?);
        recent.retain(|(t, _)| sec.saturating_sub(*t) <= 12);
        if let Some((first, _)) = recent.iter().find(|(_, v)| v == &p) {
            let times = groups.entry(p.clone()).or_default();
            if last_seen
                .insert(p.clone(), sec)
                .is_none_or(|old| *first > old + 12)
            {
                times.push(*first)
            }
        }
        recent.push_back((sec, p));
        Ok(())
    })?;
    if groups.is_empty() {
        return Err(NoLabels.into());
    }
    seal(id, &groups)
}
fn strip(a: &[u8]) -> Option<Vec<u8>> {
    let mut best = 0;
    let mut peak = 0;
    let mut bins = [0i32; 284];
    let mut sum = 0;
    for y in 0..284 {
        for x in 172..510 {
            let i = (y * 680 + x) * 3;
            let r = a[i] as i32;
            if a[i + 2] as i32 - r > 65 && a[i + 1] as i32 - r > 36 && a[i + 1] > 112 {
                bins[y] += 1
            }
        }
        sum += bins[y];
        if y >= 21 {
            sum -= bins[y - 21]
        }
        if sum > best {
            best = sum;
            peak = y.saturating_sub(10);
        }
    }
    if !(180..=2200).contains(&best) {
        return None;
    }
    // Keep the leading nickname on older, left-aligned banners.
    let left = if (peak.saturating_sub(10)..=(peak + 10).min(283))
        .flat_map(|y| (110..175).map(move |x| (y * 680 + x) * 3))
        .filter(|&i| {
            a[i + 2].saturating_sub(a[i]) > 65
                && a[i + 1].saturating_sub(a[i]) > 36
                && a[i + 1] > 112
        })
        .count()
        > 36
    {
        110
    } else {
        175
    };
    let mut p = vec![255; 800 * 80];
    for (i, v) in p.iter_mut().enumerate() {
        let y = (peak + i / 1600).saturating_sub(20).min(283);
        *v = ((200 - a[(y * 680 + left + i % 800 / 2) * 3 + 1] as i32) * 2).clamp(0, 255) as u8;
    }
    Some(p)
}
pub fn frames(
    path: &Path,
    gpu: bool,
    mut cb: impl FnMut(Vec<u8>, u32) -> Result<()>,
) -> Result<()> {
    let mut f = BufReader::new(std::fs::File::open(path)?);
    let len = f.get_ref().metadata()?.len();
    let mut header = vec![0; len.min(65536) as usize];
    f.read_exact(&mut header)?;
    f.rewind()?;
    if header.windows(4).any(|w| w == b"sidx") && header.windows(4).any(|w| w == b"mvex") {
        dash::stream(f, 3, gpu, |frame, t| cb(dash::rgb(frame), t))?;
        return Ok(());
    }
    let mut mp = mp4::Mp4Reader::read_header(f, len).context("MP4를 열 수 없습니다.")?;
    let (&id, tr) = mp
        .tracks()
        .iter()
        .find(|(_, t)| t.sequence_parameter_set().is_ok())
        .context("H.264 MP4 파일이 필요합니다.")?;
    let scale = tr.timescale() as u64;
    ensure!(scale > 0 && tr.width() <= 4096 && tr.height() <= 4096);
    let mut packet = Vec::new();
    for v in [tr.sequence_parameter_set()?, tr.picture_parameter_set()?] {
        packet.extend([0, 0, 0, 1]);
        packet.extend(v)
    }
    let mut d = dash::Video::new(gpu)?;
    let mut next = 0;
    let mut times = std::collections::VecDeque::new();
    let mut emit = |f: &dash::Frame, t: u64| -> Result<()> {
        if t >= next * scale {
            cb(dash::rgb(f), next as u32)?;
            next += 3;
        }
        Ok(())
    };
    for i in 1..=mp.sample_count(id)? {
        let sample = mp.read_sample(id, i)?.context("MP4 프레임 누락")?;
        times.push_back(sample.start_time);
        let mut a = sample.bytes.as_ref();
        while !a.is_empty() {
            ensure!(a.len() >= 4);
            let n = u32::from_be_bytes(a[..4].try_into()?) as usize;
            ensure!(n > 0 && n <= a.len() - 4);
            packet.extend([0, 0, 0, 1]);
            packet.extend(&a[4..4 + n]);
            a = &a[4 + n..];
        }
        d.feed(Some(&packet), |f| {
            emit(f, times.pop_front().context("시각 누락")?)
        })?;
        packet.clear();
    }
    d.feed(None, |f| emit(f, times.pop_front().context("시각 누락")?))?;
    ensure!(times.is_empty(), "불완전한 MP4 영상");
    Ok(())
}
