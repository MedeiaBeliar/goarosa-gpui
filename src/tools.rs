use anyhow::{Context, Result, ensure};
use ring::digest::{SHA256, digest};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
pub(crate) fn hash(b: &[u8]) -> String {
    digest(&SHA256, b)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn install(name: &str, url: &str, expected: &str, stop: &AtomicBool) -> Result<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LocalAppData")?)
        .join("GoarosaCollector")
        .join(expected);
    fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    if path.exists() {
        ensure!(
            hash(&fs::read(&path)?) == expected,
            "도구 파일 검증 실패 · {}",
            path.display()
        );
        return Ok(path);
    }
    let mut input = ureq::builder()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(25))
        .build()
        .get(url)
        .call()
        .map_err(|_| anyhow::anyhow!("GitHub에서 {name}을 받을 수 없습니다."))?
        .into_reader();
    let mut buf = [0; 65536];
    let mut bytes = vec![];
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "중지했습니다.");
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes.extend(&buf[..n]);
        ensure!(bytes.len() < 150_000_000);
    }
    if url.ends_with(".zip") {
        ensure!(
            hash(&bytes) == "a450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d",
            "Deno ZIP 검증 실패"
        );
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        bytes = vec![];
        archive
            .by_name(name)?
            .take(250_000_000)
            .read_to_end(&mut bytes)?;
    }
    ensure!(hash(&bytes) == expected, "{name} SHA-256 검증 실패");
    let temp = dir.join(format!("{}.tmp", std::process::id()));
    let mut out = fs::File::create_new(&temp)?;
    out.write_all(&bytes)?;
    drop(out);
    fs::rename(temp, &path)?;
    Ok(path)
}
pub fn prepare(stop: &AtomicBool) -> Result<(PathBuf, PathBuf)> {
    let yt = install(
        "yt-dlp.exe",
        "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe",
        "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6",
        stop,
    )?;
    let deno = install(
        "deno.exe",
        "https://github.com/denoland/deno/releases/download/v2.9.10/deno-x86_64-pc-windows-msvc.zip",
        "428008ea031e5de664a50d321e1f628bde45d6d40d333e861868b1af412340b2",
        stop,
    )?;
    Ok((yt, deno))
}
