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
    notify: impl Fn(u32, usize, u32) + Send,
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
        BufReader::new(err).lines().map_while(Result::ok).any(|l| {
            l.contains("HTTP Error 429")
                || l.contains("HTTP 429")
                || l.contains("Too Many Requests")
        })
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
#[derive(Default)]
struct Summary {
    done: usize,
    skipped: std::collections::BTreeSet<String>,
    consecutive: usize,
}
impl Summary {
    fn text(&self) -> String {
        format!("{}개 완료 · {}개 보류", self.done, self.skipped.len())
    }
}
fn claim_next(
    summary: &std::sync::Mutex<Summary>,
    stop: &AtomicBool,
    halt: &AtomicBool,
) -> Result<Option<Lease>> {
    let mut deferred = Vec::new();
    while !stop.load(Ordering::Relaxed) && !halt.load(Ordering::Relaxed) {
        let Some(job) = Lease::claim()? else {
            return Ok(None);
        };
        let state = summary.lock().unwrap();
        if !state.skipped.contains(&job.id) {
            return Ok(Some(job));
        }
        ensure!(
            deferred.len() < state.skipped.len(),
            "다른 방송을 배정받지 못했습니다."
        );
        deferred.push(job);
    }
    Ok(None)
}
pub fn run(tx: Sender<Event>, stop: Arc<AtomicBool>, gpu: bool, parallel: usize) -> Result<Event> {
    run_with(tx, stop, gpu, parallel, &send)
}
fn run_with(
    tx: Sender<Event>,
    stop: Arc<AtomicBool>,
    gpu: bool,
    parallel: usize,
    submit: &(impl Fn(&Value) -> Result<()> + Sync),
) -> Result<Event> {
    ensure!((1..=4).contains(&parallel));
    let paths = tools::prepare(&stop)?;
    let _ = tx.send(Event::Progress("0개 완료 · 0개 보류".into()));
    let summary = std::sync::Mutex::new(Summary::default());
    let claims = std::sync::Mutex::new(());
    let halt = AtomicBool::new(false);
    let lane = |slot: usize| -> Result<()> {
        for _ in 0..slot * 40 {
            if stop.load(Ordering::Relaxed) || halt.load(Ordering::Relaxed) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(200));
        }
        loop {
            let job = {
                let _guard = claims.lock().unwrap();
                let Some(job) = claim_next(&summary, &stop, &halt)? else {
                    break;
                };
                job
            };
            if stop.load(Ordering::Relaxed) || halt.load(Ordering::Relaxed) {
                break;
            }
            let id = &job.id;
            let report = |msg: String, fraction: f32| {
                let _ = tx.send(Event::Lane(slot, format!("{id}   ·   {msg}"), fraction));
            };
            report("연결 중".into(), 0.);
            let out = collect(
                id,
                &paths,
                gpu,
                &stop,
                |t, n, total| {
                    let f = (t as f32 / total.max(1) as f32).min(1.);
                    report(
                        format!(
                            "{} / {}   ·   {:.1}%   ·   문구 {n}그룹",
                            clock(t),
                            clock(total),
                            100. * f
                        ),
                        f,
                    )
                },
                || job.call("renew").map(|_| ()),
            );
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let text = match out {
                Err(e) if e.is::<ocr::NoLabels>() => {
                    let mut s = summary.lock().unwrap();
                    s.skipped.insert(id.clone());
                    s.consecutive += 1;
                    ensure!(
                        s.consecutive < 3 && s.skipped.len() < 8,
                        "반복 확인된 문구가 없어 새 배정을 중지했습니다."
                    );
                    s.text()
                }
                other => {
                    let payload = other?;
                    report("전송 중".into(), 1.);
                    submit(&payload)?;
                    let mut s = summary.lock().unwrap();
                    s.done += 1;
                    s.consecutive = 0;
                    s.text()
                }
            };
            let _ = tx.send(Event::Progress(text));
            report("다음 방송 확인 중".into(), 1.);
            drop(job);
        }
        Ok(())
    };
    let errors = thread::scope(|scope| {
        let mut handles = Vec::new();
        for slot in 0..parallel {
            let (lane, halt, tx) = (&lane, &halt, &tx);
            handles.push(scope.spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lane(slot)))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("분석 오류")));
                if let Err(e) = &result {
                    halt.store(true, Ordering::Relaxed);
                    let _ = tx.send(Event::Lane(slot, format!("새 배정 중단 · {e}"), 0.));
                } else {
                    let _ = tx.send(Event::Lane(slot, String::new(), 0.));
                }
                result
            }));
        }
        handles
            .into_iter()
            .filter_map(|h| h.join().unwrap().err())
            .collect::<Vec<_>>()
    });
    let status = if stop.load(Ordering::Relaxed) {
        "중지".to_owned()
    } else if let Some(e) = errors.first() {
        e.to_string()
    } else {
        "배정할 방송이 없습니다.".to_owned()
    };
    Ok(Event::Finish(format!(
        "{status} · {}",
        summary.lock().unwrap().text()
    )))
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
        |t, _, total| {
            assert!(total >= t);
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

#[test]
#[ignore = "Briefly leases four live archives and cancels without submitting"]
fn parallel_preview() {
    let budget = cpu::Budget::new().unwrap();
    budget.set(50).unwrap();
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = stop.clone();
    let worker =
        thread::spawn(move || run_with(tx, cancel, true, 4, &|_| bail!("preview cannot submit")));
    let mut ids: [String; 4] = Default::default();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(110) {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(Event::Lane(i, text, f)) if f > 0. && f < 1. => {
                if ids[i].is_empty() {
                    println!("{i} {text}");
                    ids[i] = text
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                }
                if ids.iter().all(|s| !s.is_empty()) {
                    break;
                }
            }
            Ok(Event::Lane(_, text, _)) if !text.is_empty() => println!("{text}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    stop.store(true, Ordering::Relaxed);
    let Event::Finish(msg) = worker.join().unwrap().unwrap() else {
        panic!()
    };
    println!("{msg}");
    assert!(ids.iter().all(|s| valid(s)));
    assert_eq!(
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        4
    );
}

#[test]
fn parallel_bounds() {
    for n in [0, 5] {
        let (tx, _) = mpsc::channel();
        assert!(run(tx, Arc::default(), false, n).is_err());
    }
}

#[test]
#[ignore = "Full video-only stream. No claims, submissions or saved video."]
fn verify_onsets() {
    let stop = AtomicBool::new(false);
    let paths = tools::prepare(&stop).unwrap();
    let id = std::env::var("OCR_ARCHIVE").unwrap();
    let value = collect(
        &id,
        &paths,
        true,
        &stop,
        |sec, n, total| {
            if sec % 600 == 0 {
                println!("{sec}/{total} {n} groups");
            }
        },
        || Ok(()),
    )
    .unwrap();
    let starts = value["index"]["starts"].as_array().unwrap();
    println!(
        "{} groups {} edges",
        value["index"]["labels"].as_array().unwrap().len(),
        starts.len()
    );
    assert!(!starts.is_empty());
    assert!(starts.windows(2).all(|w| w[0].as_u64() < w[1].as_u64()));
    if let Ok(path) = std::env::var("OCR_EDGES") {
        std::fs::write(path, serde_json::to_vec(starts).unwrap()).unwrap();
    }
}
