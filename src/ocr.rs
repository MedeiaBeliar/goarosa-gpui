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
    let mut samples = Vec::new();
    let mut value = analyze(id, stop, progress, |cb| frames(path, gpu, &mut samples, cb))?;
    value["index"]["starts"] = serde_json::json!(crate::player::starts(&samples));
    Ok(value)
}
pub fn stream(
    input: impl Read,
    id: &str,
    gpu: bool,
    stop: &AtomicBool,
    progress: impl Fn(u32, usize, u32),
) -> Result<Value> {
    let duration = std::cell::Cell::new(0);
    let mut samples = Vec::new();
    let mut value = analyze(
        id,
        stop,
        |sec, n| progress(sec, n, duration.get()),
        |cb| {
            dash::stream(input, gpu, |frame, t, total| {
                duration.set(total);
                observe(frame, t, &mut samples, cb)
            })?;
            Ok(())
        },
    )?;
    value["index"]["starts"] = serde_json::json!(crate::player::starts(&samples));
    Ok(value)
}
fn observe(
    f: &dash::Frame,
    t: u32,
    samples: &mut Vec<[u8; 40]>,
    cb: &mut dyn FnMut(Vec<u8>, u32) -> Result<()>,
) -> Result<()> {
    ensure!(t < 864000);
    samples.push(crate::player::features(f.y, f.w, f.h, f.sy));
    if t % 30 == 0 {
        cb(dash::rgb(f), t / 10)?;
    }
    Ok(())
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
    regex::Regex::new(r"^[|·.\-]?(?:와[!！])?([가-힣ㄱ-ㅎa-zA-Z0-9_.]{1,25})[|]?님(?:이|께서|가)?([0-9]{1,3}(?:[,.，][0-9]{3})+|[0-9]{3,4})(?:캐시|캐쉬|원|[개케컈]시로후원)").unwrap()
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
    let mut alert = Alert::default();
    let mut previous: Option<(String, u32)> = None;
    decode(&mut |rgb, sec| {
        if stop.load(Ordering::Relaxed) {
            bail!("수집을 중지했습니다.")
        }
        progress(sec, groups.len());
        let tracking = sec.saturating_sub(alert.last) <= 6 && alert.matches(&rgb);
        if tracking {
            alert.last = sec;
        }
        let Some(line) = Line::locate(&rgb) else {
            return Ok(());
        };
        if !tracking {
            alert.finish(&mut groups, &mut previous);
            alert = Alert {
                start: sec,
                mask: line.mask.clone(),
                ..Default::default()
            };
        }
        alert.last = sec;
        if alert.tries >= 15 || alert.votes.values().any(|&n| n >= 6) {
            return Ok(());
        }
        for mode in 0..2 {
            let (pixels, w, h) = line.pixels(&rgb, mode, alert.tries);
            let buf = CryptographicBuffer::CreateFromByteArray(&pixels)?;
            let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Gray8, w, h)?;
            let text = engine
                .RecognizeAsync(&bmp)?
                .join()?
                .Text()?
                .to_string()
                .replace(char::is_whitespace, "");
            let Some(m) = pattern.captures(&text) else {
                continue;
            };
            let Ok(amount) = m[2].replace([',', '，', '.'], "").parse::<u32>() else {
                continue;
            };
            if amount < 100 {
                continue;
            }
            if text.contains("후원감사") {
                continue;
            }
            let mut name = m[1].trim_matches('.').to_owned();
            if name.is_empty() {
                continue;
            }
            if line.circles && name.chars().all(|c| "ㅇ0Oo○".contains(c)) {
                name = "ㅇㅇ".into()
            }
            if !name.starts_with('_') && line.under_start {
                name.insert(0, '_')
            }
            if !name.ends_with('_') && line.under_end && line.under_start {
                name.push('_')
            }
            let key = pair(&name, amount);
            *alert.votes.entry(key).or_default() += 1;
            break;
        }
        alert.tries += 1;
        Ok(())
    })?;
    alert.finish(&mut groups, &mut previous);
    if groups.is_empty() {
        return Err(NoLabels.into());
    }
    seal(id, &groups)
}
#[derive(Default)]
struct Alert {
    start: u32,
    last: u32,
    tries: usize,
    mask: Vec<usize>,
    votes: BTreeMap<String, usize>,
}
impl Alert {
    fn matches(&self, a: &[u8]) -> bool {
        !self.mask.is_empty()
            && self.mask.iter().filter(|&&i| cyan(a, i, 42)).count() * 100 >= self.mask.len() * 58
    }
    fn finish(
        &self,
        groups: &mut BTreeMap<String, Vec<u32>>,
        previous: &mut Option<(String, u32)>,
    ) {
        let Some((key, &best)) = self.votes.iter().max_by_key(|(_, n)| **n) else {
            return;
        };
        if best < 2 || self.votes.values().filter(|&&v| v == best).count() != 1 {
            return;
        }
        let continued = previous
            .as_ref()
            .is_some_and(|(p, last)| p == key && self.start.saturating_sub(*last) <= 6);
        *previous = Some((key.clone(), self.last));
        if continued {
            return;
        }
        let times = groups.entry(key.clone()).or_default();
        if times.last().is_none_or(|&old| self.start > old + 12) {
            times.push(self.start)
        }
    }
}
struct Line {
    left: usize,
    y: usize,
    mask: Vec<usize>,
    circles: bool,
    under_start: bool,
    under_end: bool,
}
fn cyan(a: &[u8], i: usize, delta: u8) -> bool {
    a[i + 2].saturating_sub(a[i]) > delta
        && a[i + 1].saturating_sub(a[i]) > delta / 2
        && a[i + 1] > 95
}
impl Line {
    fn locate(a: &[u8]) -> Option<Self> {
        let mut best = 0;
        let mut peak = 0;
        let mut bins = [0i32; 284];
        let mut sum = 0;
        for y in 0..284 {
            for x in 145..530 {
                if cyan(a, (y * 680 + x) * 3, 65) {
                    bins[y] += 1
                }
            }
            sum += bins[y];
            if y >= 23 {
                sum -= bins[y - 23]
            }
            if sum > best {
                best = sum;
                peak = y.saturating_sub(11)
            }
        }
        if !(145..=2500).contains(&best) {
            return None;
        }
        if peak.abs_diff(268) <= 6 {
            peak = 268;
        }
        if peak.abs_diff(180) <= 5 {
            peak = 180;
        }
        let small = (peak.saturating_sub(10)..=(peak + 10).min(283))
            .flat_map(|y| (144..174).map(move |x| (y * 680 + x) * 3))
            .filter(|&i| cyan(a, i, 65))
            .count()
            > 60
            && peak < 245;
        let mut left = if small { 143 } else { 176 };
        let mut mask = vec![];
        let mut ends = vec![];
        let mut upper = 0;
        let mut center = 0;
        let anchor = if small { 139 } else { 172 };
        let strong = |x: usize, y: usize| {
            let i = (y * 680 + x) * 3;
            cyan(a, i, 85) && a[i + 2] > 155 && a[i] < 150
        };
        for y in peak.saturating_sub(12)..=(peak + 15).min(283) {
            let mut run = 0;
            for x in anchor..525 {
                let i = (y * 680 + x) * 3;
                if strong(x, y) {
                    if x >= left + 4 && a[i + 2] > 175 && a[i] < 107 {
                        mask.push(i);
                    }
                    if x < anchor + 65 {
                        if y.abs_diff(peak) > 7 {
                            upper += 1
                        } else {
                            center += 1
                        }
                    }
                }
                if y >= peak + 9 && y <= peak + 13 && x < 410 {
                    if cyan(a, i, 55) && (4..=17).all(|dy| !strong(x, y.saturating_sub(dy))) {
                        run += 1
                    } else {
                        run = 0
                    }
                    if run == if small { 8 } else { 9 } {
                        ends.push(x - anchor)
                    }
                }
            }
        }
        if let Some(min) = mask.iter().map(|i| i / 3 % 680).min() {
            let leading = (peak.saturating_sub(10)..=(peak + 10).min(283))
                .flat_map(|y| (146..174).map(move |x| (x, y)))
                .filter(|&(x, y)| strong(x, y))
                .count();
            if !small
                && min <= 185
                && (95..320).contains(&leading)
                && (peak.saturating_sub(10)..=(peak + 10).min(283)).any(|y| strong(149, y))
            {
                left = 142;
            } else if min > left + 28 && min < left + 70 {
                left = min - 5;
            }
        }
        if mask.len() < 80 {
            return None;
        }
        Some(Self {
            left,
            y: peak,
            circles: (upper < 16 && center > 45) || {
                let mid: Vec<_> = mask.iter().filter(|&&i| i / 3 % 680 < left + 56).collect();
                mid.len() >= 42
                    && mid
                        .iter()
                        .filter(|&&&i| (i / 3 / 680).abs_diff(peak) > 7)
                        .count()
                        < 8
            },
            mask,
            under_start: ends.iter().any(|x| *x < 26),
            under_end: ends.iter().any(|x| *x >= 26),
        })
    }
    fn pixels(&self, a: &[u8], mode: usize, tries: usize) -> (Vec<u8>, i32, i32) {
        let z = if tries % 4 == 3 { 3 } else { 2 };
        let mut p = vec![255; 380 * 40 * z * z];
        for j in 0..29 {
            let y = (self.y + j).saturating_sub(14).min(283);
            for x in 0..355 {
                let i = (y * 680 + self.left + x + (tries % 3) * 2) * 3;
                let g = a[i + 1] as i32;
                let v = if mode == 0 {
                    (200 - g) * 2
                } else {
                    (175 - g) * 6
                };
                for dy in 0..z {
                    let idx = ((j + 6) * z + dy) * 380 * z + (x + 10) * z;
                    p[idx..idx + z].fill(v.clamp(0, 255) as u8);
                }
            }
        }
        (p, (380 * z) as i32, (40 * z) as i32)
    }
}
pub fn frames(
    path: &Path,
    gpu: bool,
    samples: &mut Vec<[u8; 40]>,
    mut cb: impl FnMut(Vec<u8>, u32) -> Result<()>,
) -> Result<()> {
    let mut f = BufReader::new(std::fs::File::open(path)?);
    let len = f.get_ref().metadata()?.len();
    let mut header = vec![0; len.min(65536) as usize];
    f.read_exact(&mut header)?;
    f.rewind()?;
    if header.windows(4).any(|w| w == b"sidx") && header.windows(4).any(|w| w == b"mvex") {
        dash::stream(f, gpu, |frame, t, _| observe(frame, t, samples, &mut cb))?;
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
        if t.saturating_mul(10) >= next * scale {
            observe(f, next as u32, samples, &mut cb)?;
            next += 1;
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

#[cfg(test)]
mod banner_tests {
    use super::*;
    #[test]
    fn require_consensus_and_merge_continuous_banner() {
        let mut groups = BTreeMap::new();
        let mut prev = None;
        let mut alert = Alert {
            start: 3,
            last: 30,
            ..Default::default()
        };
        alert.votes.insert("test".into(), 1);
        alert.finish(&mut groups, &mut prev);
        assert!(groups.is_empty());
        alert.votes.insert("test".into(), 2);
        alert.votes.insert("other".into(), 2);
        alert.finish(&mut groups, &mut prev);
        assert!(groups.is_empty());
        alert.votes.insert("test".into(), 3);
        alert.finish(&mut groups, &mut prev);
        alert.start = 33;
        alert.last = 60;
        alert.finish(&mut groups, &mut prev);
        alert.start = 78;
        alert.last = 84;
        alert.finish(&mut groups, &mut prev);
        assert_eq!(groups["test"], [3, 78]);
    }
    #[test]
    fn top_edge_is_safe() {
        let mut a = vec![0u8; 680 * 284 * 3];
        for y in 0..7 {
            for x in 190..240 {
                let i = (y * 680 + x) * 3;
                a[i + 1] = 180;
                a[i + 2] = 240;
            }
        }
        if let Some(line) = Line::locate(&a) {
            let _ = line.pixels(&a, 0, 0);
        }
    }
}
