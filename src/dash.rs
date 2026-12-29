//! Sequential AVC fMP4 video-only reader. Keep only one fragment at a time.
use anyhow::{Context, Result, ensure};
use openh264::{
    decoder::{DecodeOptions, DecodedYUV, Decoder, Flush},
    formats::YUVSource,
};
use std::io::Read;
pub struct Frame<'a> {
    pub w: usize,
    pub h: usize,
    pub sy: usize,
    pub y: &'a [u8],
    u: &'a [u8],
    v: &'a [u8],
    su: usize,
    sv: usize,
    step: usize,
}
fn cpu<'a>(f: &'a DecodedYUV) -> Frame<'a> {
    let (w, h) = f.dimensions();
    let (sy, su, sv) = f.strides();
    Frame {
        w,
        h,
        sy,
        su,
        sv,
        y: f.y(),
        u: f.u(),
        v: f.v(),
        step: 1,
    }
}
pub enum Video {
    Software(Decoder),
    Gpu(rusty_nvdec::Decoder),
}
impl Video {
    pub fn new(gpu: bool) -> Result<Self> {
        if gpu {
            return Ok(Self::Gpu(
                rusty_nvdec::Decoder::new(&rusty_nvdec::Config::new(rusty_nvdec::Codec::H264))
                    .context("NVDEC 초기화 실패 · GPU를 끄고 다시 시도하세요.")?,
            ));
        }
        Ok(Self::Software(Decoder::new()?))
    }
    pub fn feed(
        &mut self,
        packet: Option<&[u8]>,
        mut show: impl FnMut(&Frame) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::Software(dec) => {
                if let Some(bytes) = packet {
                    if let Some(f) = dec.decode_with_options(
                        bytes,
                        DecodeOptions::new().flush_after_decode(Flush::NoFlush),
                    )? {
                        show(&cpu(&f))?
                    }
                } else {
                    for f in dec.flush_remaining()? {
                        show(&cpu(&f))?
                    }
                }
            }
            Self::Gpu(dec) => {
                if let Some(bytes) = packet {
                    dec.send_packet(bytes, None)?
                } else {
                    dec.finish()?
                }
                while let Some(f) = dec.receive_frame()? {
                    let v = f.as_ref();
                    let i = f.info();
                    let stride = i.stride();
                    ensure!(i.format == rusty_nvdec::PixelFormat::Nv12);
                    show(&Frame {
                        w: i.width as usize,
                        h: i.height as usize,
                        sy: stride,
                        su: stride,
                        sv: stride,
                        y: v.luma(),
                        u: v.chroma(),
                        v: &v.chroma()[1..],
                        step: 2,
                    })?;
                }
            }
        }
        Ok(())
    }
}
fn num(p: &[u8], i: usize, n: usize) -> Result<usize> {
    Ok(p.get(i..i + n)
        .context("truncated MP4")?
        .iter()
        .fold(0, |a, &b| a * 256 + b as usize))
}
fn find(p: &[u8], tag: &[u8]) -> Result<usize> {
    p.windows(4).position(|s| s == tag).context("MP4 header")
}
fn atom(input: &mut impl Read) -> Result<([u8; 4], Vec<u8>)> {
    let mut h = [0; 8];
    input.read_exact(&mut h)?;
    let len = num(&h, 0, 4)?;
    ensure!((8..=64 * 1024 * 1024).contains(&len), "invalid box size");
    let mut buf = vec![0; len - 8];
    input.read_exact(&mut buf)?;
    Ok((h[4..].try_into()?, buf))
}
pub fn stream(
    mut input: impl Read,
    step: u32,
    gpu: bool,
    mut emit: impl FnMut(&Frame, u32, u32) -> Result<()>,
) -> Result<usize> {
    let mut config = Vec::new();
    let index = loop {
        let (kind, p) = atom(&mut input)?;
        match &kind {
            b"moov" => {
                let mut i = find(&p, b"avcC")? + 9;
                for mask in [31, 255] {
                    let n = num(&p, i, 1)? & mask;
                    i += 1;
                    for _ in 0..n {
                        let size = num(&p, i, 2)?;
                        i += 2;
                        config.extend([0, 0, 0, 1]);
                        config.extend(p.get(i..i + size).context("config")?);
                        i += size
                    }
                }
            }
            b"sidx" => break p,
            _ => (),
        }
    };
    ensure!(!config.is_empty() && step > 0);
    let scale = num(&index, 8, 4)?;
    ensure!(scale > 0);
    let pos = 12 + if index[0] == 0 { 8 } else { 16 };
    let count = num(&index, pos + 2, 2)?;
    ensure!(count > 0);
    let duration = (0..count)
        .try_fold(0u64, |acc, i| -> Result<u64> {
            Ok(acc + num(&index, pos + 8 + 12 * i, 4)? as u64)
        })?
        .div_ceil(scale as u64);
    ensure!((1..=86400).contains(&duration));
    let mut pts = 0usize;
    let mut next = 0u32;
    let mut decoder = Video::new(gpu)?;
    let mut times = std::collections::VecDeque::new();
    let mut show = |frame: &Frame, time: f64| -> Result<()> {
        if time >= next as f64 {
            emit(frame, next, duration as u32)?;
            next += step;
        }
        Ok(())
    };
    for f in 0..count {
        let len = num(&index, pos + 4 + 12 * f, 4)?;
        let dur = num(&index, pos + 8 + 12 * f, 4)?;
        ensure!((8..=64 * 1024 * 1024).contains(&len) && dur > 0);
        let mut p = vec![0; len];
        input.read_exact(&mut p)?;
        let n = num(&p, find(&p, b"trun")? + 8, 4)?;
        ensure!((1..=20000).contains(&n));
        let mut i = find(&p, b"mdat")? + 4;
        let end = i.checked_sub(8).context("mdat")? + num(&p, i - 8, 4)?;
        ensure!(end <= len);
        let mut packet = config.clone();
        let mut frames = 0;
        while i < end {
            let size = num(&p, i, 4)?;
            i += 4;
            ensure!(size > 0 && i + size <= end);
            let kind = p[i] & 31;
            packet.extend([0, 0, 0, 1]);
            packet.extend(&p[i..i + size]);
            i += size;
            if matches!(kind, 1 | 5) {
                times.push_back(
                    (pts as f64 + (frames as f64 + 0.5) * dur as f64 / n as f64) / scale as f64,
                );
                frames += 1;
                decoder.feed(Some(&packet), |frame| {
                    show(frame, times.pop_front().context("timestamp")?)
                })?;
                packet.clear()
            }
        }
        ensure!(frames == n, "frame count {frames}/{n}");
        pts += dur;
    }
    decoder.feed(None, |frame| {
        show(frame, times.pop_front().context("timestamp")?)
    })?;
    ensure!(times.is_empty(), "missing decoded frames");
    Ok((next / step) as usize)
}
pub fn rgb(f: &Frame) -> Vec<u8> {
    let (w, h) = (f.w, f.h);
    let (sy, su, sv) = (f.sy, f.su, f.sv);
    let mut out = Vec::with_capacity(680 * 284 * 3);
    for row in 196..480 {
        let y = row * h / 720;
        for col in 0..680 {
            let x = col * w / 1280;
            let l = (f.y[y * sy + x] as i32 - 16) * 298;
            let u = f.u[y / 2 * su + x / 2 * f.step] as i32 - 128;
            let v = f.v[y / 2 * sv + x / 2 * f.step] as i32 - 128;
            for value in [l + 409 * v, l - 100 * u - 208 * v, l + 516 * u] {
                out.push(((value + 128) >> 8).clamp(0, 255) as u8)
            }
        }
    }
    out
}
