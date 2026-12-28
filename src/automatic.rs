use super::*;
use anyhow::{Context, Result, bail, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::Instant,
};
struct Lease {
    token: String,
    id: String,
}
impl Lease {
    fn call(&self, action: &str) -> Result<Value> {
        let r = agent()
            .post(&format!("{BASE}community/job"))
            .set("X-Requested-With", "goarosa-collector")
            .send_json(json!({"action":action,"token":self.token,"archive":self.id}))
            .map_err(|_| anyhow::anyhow!("작업 배정 또는 갱신 실패 · 잠시 후 다시 시도하세요."))?;
        Ok(r.into_json()?)
    }
    fn claim() -> Result<Option<Self>> {
        let mut key = [0; 16];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| anyhow::anyhow!("작업 번호 생성 실패"))?;
        let mut job = Self {
            token: key.iter().map(|b| format!("{b:02x}")).collect(),
            id: String::new(),
        };
        let result = job.call("claim")?;
        let Some(id) = result["archive"].as_str() else {
            return Ok(None);
        };
        ensure!(valid(id));
        job.id = id.to_owned();
        Ok(Some(job))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if !self.id.is_empty() {
            let _ = self.call("release");
        }
    }
}
fn collect(
    id: &str,
    paths: &(PathBuf, PathBuf),
    gpu: bool,
    stop: &AtomicBool,
    notify: impl Fn(u32, usize) + Send,
    renew: impl Fn() -> Result<()>,
) -> Result<Value> {
    ensure!(valid(id));
    let mut child = Command::new(&paths.0)
        .creation_flags(0x08000000)
        .args([
            "--ignore-config",
            "--no-cache-dir",
            "--no-playlist",
            "--no-progress",
            "--quiet",
            "--fixup",
            "never",
            "--downloader",
            "native",
            "--js-runtimes",
            &format!("deno:{}", paths.1.display()),
            "--socket-timeout",
            "20",
            "--retries",
            "0",
            "--extractor-retries",
            "0",
            "--fragment-retries",
            "0",
            "--sleep-requests",
            "2",
            "-f",
            "136",
            "-o",
            "-",
            &format!("https://www.youtube.com/watch?v={id}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("스트리밍 도구 실행 실패")?;
    let tree = cpu::Budget::stream(&child).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let input = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let limited = thread::spawn(move || {
        BufReader::new(err)
            .lines()
            .map_while(Result::ok)
            .any(|l| l.contains("429") || l.contains("Too Many Requests"))
    });
    let result = thread::scope(|scope| -> Result<Value> {
        let handle = scope.spawn(move || {
            ocr::stream(
                BufReader::with_capacity(256 * 1024, input),
                id,
                gpu,
                stop,
                notify,
            )
        });
        let mut tick = Instant::now();
        let mut lost = false;
        while !handle.is_finished() {
            if stop.load(Ordering::Relaxed) {
                tree.cancel();
                break;
            }
            if tick.elapsed() > Duration::from_secs(90) {
                if renew().is_err() {
                    lost = true;
                    tree.cancel();
                    break;
                }
                tick = Instant::now();
            }
            thread::sleep(Duration::from_millis(250));
        }
        let data = handle
            .join()
            .map_err(|_| anyhow::anyhow!("영상 분석 오류"))?;
        ensure!(!lost, "배정 갱신 실패로 중단했습니다.");
        data
    });
    if result.as_ref().is_err_and(|e| !e.is::<ocr::NoLabels>()) {
        tree.cancel();
    }
    let status = child.wait()?;
    let throttled = limited.join().unwrap_or(false);
    ensure!(!stop.load(Ordering::Relaxed), "수집을 중지했습니다.");
    ensure!(!throttled, "YouTube 429 요청 제한 · 자동 수집 중단");
    if !status.success()
        && result
            .as_ref()
            .is_err_and(|e| e.downcast_ref::<std::io::Error>().is_some())
    {
        bail!("YouTube 720p 영상 스트림을 읽지 못했습니다.")
    }
    if !status.success() && result.as_ref().is_err_and(|e| e.is::<ocr::NoLabels>()) {
        bail!("불완전한 영상으로 전송하지 않았습니다.")
    }
    let value = result?;
    ensure!(status.success(), "불완전한 영상으로 전송하지 않았습니다.");
    Ok(value)
}
pub fn run(tx: Sender<Event>, stop: Arc<AtomicBool>, gpu: bool) -> Result<Event> {
    let paths = tools::prepare(&stop)?;
    let mut done = 0;
    let mut skipped = std::collections::BTreeSet::new();
    let mut consecutive = 0;
    while !stop.load(Ordering::Relaxed) {
        // Hold previous empty assignments only while asking for a different archive.
        let mut deferred = Vec::new();
        let job = loop {
            let Some(job) = Lease::claim()? else {
                return Ok(Event::Finish(format!(
                    "배정할 방송이 없습니다. · {done}개 완료 · 빈 결과 {}개 보류",
                    skipped.len()
                )));
            };
            if !skipped.contains(&job.id) {
                break job;
            }
            if deferred.len() >= skipped.len() {
                bail!("다른 방송을 배정받지 못했습니다.")
            }
            deferred.push(job);
        };
        drop(deferred);
        let id = &job.id;
        let report = |msg| {
            let _ = tx.send(Event::Progress(format!(
                "{done}개 완료 · {}개 보류 · {id} · {msg}",
                skipped.len()
            )));
        };
        report("스트리밍 연결 중".to_owned());
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let payload = match collect(
            id,
            &paths,
            gpu,
            &stop,
            |t, n| report(format!("{} · 문구 {n}그룹", clock(t))),
            || job.call("renew").map(|_| ()),
        ) {
            Err(e) if e.is::<ocr::NoLabels>() => {
                skipped.insert(id.clone());
                consecutive += 1;
                if consecutive >= 3 || skipped.len() >= 8 {
                    bail!(
                        "반복 확인된 문구가 없어 자동 수집 중단 · {done}개 완료 · {}개 보류",
                        skipped.len()
                    )
                }
                continue;
            }
            other => other?,
        };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        send(&payload)?;
        consecutive = 0;
        drop(job);
        done += 1;
    }
    Ok(Event::Finish(format!("중지 · {done}개 완료")))
}

#[test]
#[ignore = "Uses the production queue briefly and reads 24 seconds of video without submitting"]
fn live_preview() {
    let stop = AtomicBool::new(false);
    let paths = tools::prepare(&stop).unwrap();
    let job = Lease::claim().unwrap().unwrap();
    job.call("renew").unwrap();
    println!("assigned {}", job.id);
    let other = Lease::claim().unwrap();
    assert!(other.as_ref().is_none_or(|j| j.id != job.id));
    drop(other);
    let at = std::sync::atomic::AtomicU32::new(0);
    let result = collect(
        &job.id,
        &paths,
        true,
        &stop,
        |t, _| {
            at.store(t, Ordering::Relaxed);
            if t >= 24 {
                stop.store(true, Ordering::Relaxed)
            }
        },
        || Ok(()),
    );
    println!("preview {}s {:?}", at.load(Ordering::Relaxed), result.err());
    assert!(at.load(Ordering::Relaxed) >= 24);
}
