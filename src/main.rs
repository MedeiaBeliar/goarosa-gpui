#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod automatic;
mod cpu;
mod dash;
mod model;
mod ocr;
mod tools;
mod update;
use gpui::{
    App, Application, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    relative, rgb, size,
};
use model::*;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};
enum Event {
    Updated(String),
    Lane(usize, String, f32),
    Catalog(Value),
    Rows(Vec<Hit>),
    Ready(Value),
    Progress(String),
    Finish(String),
}
struct Panel {
    tx: Sender<Event>,
    rx: Receiver<Event>,
    busy: bool,
    stop: Arc<AtomicBool>,
    info: String,
    version: String,
    data: Arc<Value>,
    archives: Vec<(String, String)>,
    archive: usize,
    rows: Vec<Hit>,
    row: usize,
    index: Option<Value>,
    gpu: bool,
    cpu: Option<cpu::Budget>,
    limit: u32,
    shared: bool,
    parallel: usize,
    lanes: [(String, f32); 4],
}
fn cancelled() -> anyhow::Result<Event> {
    Ok(Event::Finish("취소했습니다.".into()))
}
// A native modal pumps Windows messages. Never run it on the GPUI update thread:
// the periodic event receiver would re-enter AsyncApp with an outstanding borrow.
fn confirm(msg: &str) -> bool {
    rfd::MessageDialog::new()
        .set_title("과로사 영도 수집기")
        .set_description(msg)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}
impl Panel {
    fn new(cx: &mut Context<Self>) -> Self {
        let (tx, rx) = mpsc::channel();
        update::start(tx.clone());
        let cpu = cpu::Budget::new().ok().filter(|b| b.set(40).is_ok());
        let mut panel = Self {
            tx,
            rx,
            cpu,
            limit: 40,
            busy: false,
            stop: Arc::default(),
            info: String::new(),
            version: format!("v{}", env!("CARGO_PKG_VERSION")),
            data: Arc::new(Value::Null),
            archives: vec![],
            archive: 0,
            rows: vec![],
            row: 0,
            index: None,
            gpu: false,
            shared: false,
            parallel: 1,
            lanes: Default::default(),
        };
        cx.spawn(async move |this, cx| {
            loop {
                gpui::Timer::after(Duration::from_millis(100)).await;
                if this
                    .update(cx, |s, cx| {
                        while let Ok(event) = s.rx.try_recv() {
                            if !matches!(event, Event::Updated(_)) {
                                s.busy = matches!(event, Event::Progress(_) | Event::Lane(..));
                            }
                            match event {
                                Event::Updated(v) => s.version = format!("다음 실행 시 v{v}"),
                                Event::Catalog(v) => {
                                    s.archives = archives(&v);
                                    s.data = Arc::new(v);
                                    s.archive = 0;
                                    s.index = None;
                                    s.info = format!(
                                        "방송 {}개 · 기기에서 분석합니다.",
                                        s.archives.len()
                                    );
                                }
                                Event::Rows(rows) => {
                                    s.rows = rows;
                                    s.row = 0;
                                    s.info = format!("과로사1 영상 후원 · 결과 {}개", s.rows.len());
                                }
                                Event::Ready(index) => {
                                    s.info = format!(
                                        "문구 {}그룹 · 아직 전송하지 않았습니다.",
                                        index["index"]["labels"].as_array().unwrap().len()
                                    );
                                    s.index = Some(index);
                                }
                                Event::Lane(i, text, ratio) => s.lanes[i] = (text, ratio),
                                Event::Finish(status) => {
                                    s.lanes = Default::default();
                                    s.info = status;
                                }
                                Event::Progress(status) => s.info = status,
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        panel.reload();
        panel
    }
    // Dialogs, file pickers and I/O all run on a dedicated worker.
    fn work(
        &mut self,
        label: &str,
        f: impl FnOnce(Sender<Event>, Arc<AtomicBool>) -> anyhow::Result<Event> + Send + 'static,
    ) {
        self.info = label.into();
        self.busy = true;
        self.stop = Arc::default();
        let stop = self.stop.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let ev = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(tx.clone(), stop)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("분석 실패 · 파일 형식을 확인하세요.")));
            let _ = tx.send(ev.unwrap_or_else(|e| Event::Finish(e.to_string())));
        });
    }
    fn reload(&mut self) {
        self.work("방송 목록 불러오는 중", |_, _| {
            Ok(Event::Catalog(get("data")?))
        })
    }
    fn act(&mut self, key: &str, cx: &mut Context<Self>) {
        if key == "stop" {
            self.stop.store(true, Ordering::Relaxed);
            self.info = "중지 요청됨".into();
            return;
        }
        if key == "less" || key == "more" {
            let v = if key == "less" {
                self.limit.saturating_sub(5).max(5)
            } else {
                (self.limit + 5).min(100)
            };
            if self.cpu.as_ref().is_some_and(|b| b.set(v).is_ok()) {
                self.limit = v
            } else {
                self.info = "CPU 제한을 적용할 수 없습니다.".into()
            }
            return;
        }
        if self.busy {
            return;
        }
        let clip = || {
            cx.read_from_clipboard()
                .and_then(|x| x.text())
                .unwrap_or_default()
        };
        match key {
            "csvTab" => self.shared = false,
            "ocrTab" => self.shared = true,
            "reload" => self.reload(),
            "gpu" => {
                self.gpu = !self.gpu;
                self.info = if self.gpu {
                    "NVIDIA NVDEC · 지원 드라이버가 필요합니다."
                } else {
                    "CPU 디코딩 · OpenH264"
                }
                .into()
            }
            "clear" => {
                self.rows.clear();
                self.row = 0;
                self.info = "내역을 지웠습니다.".into();
            }
            "csv" => {
                if self.archives.is_empty() {
                    self.reload();
                    return;
                }
                let data = self.data.clone();
                self.work("CSV 파일을 선택하세요.", move |tx, stop| {
                    let Some(p) = rfd::FileDialog::new()
                        .add_filter("CSV", &["csv"])
                        .pick_file()
                    else {
                        return cancelled();
                    };
                    if stop.load(Ordering::Relaxed) {
                        return cancelled();
                    }
                    let _ = tx.send(Event::Progress("과로사1 영상 후원 대조 중…".into()));
                    Ok(Event::Rows(read_csv(&p, &data, &stop)?))
                });
            }
            "prev" | "next" => {
                let (i, len) = if self.shared {
                    self.index = None;
                    (&mut self.archive, self.archives.len())
                } else {
                    (&mut self.row, self.rows.len())
                };
                if len > 0 {
                    *i = (*i + if key == "prev" { len - 1 } else { 1 }) % len
                }
            }
            "choose" => {
                let text = clip();
                if let Some(n) = self.archives.iter().position(|(_, id)| {
                    text.trim() == id
                        || text.contains(&format!("v={id}"))
                        || text.contains(&format!("youtu.be/{id}"))
                }) {
                    self.archive = n;
                    self.index = None;
                    self.info = "방송을 선택했습니다.".into();
                } else {
                    self.info = "등록된 방송 링크나 방송 ID를 복사해 주세요.".into()
                }
            }
            "file" => {
                let Some((day, id)) = self.archives.get(self.archive).cloned() else {
                    return;
                };
                let gpu = self.gpu;
                self.work("영상을 선택하세요.", move |tx, stop| {
                    let Some(file) = rfd::FileDialog::new()
                        .add_filter("H.264 MP4", &["mp4", "m4v"])
                        .pick_file()
                    else {
                        return cancelled();
                    };
                    if stop.load(Ordering::Relaxed)
                        || !confirm(&format!("{day} · {id} 방송이 처음부터 포함된 영상인가요?"))
                        || stop.load(Ordering::Relaxed)
                    {
                        return cancelled();
                    }
                    let _ = tx.send(Event::Progress("후원 문구 읽는 중…".into()));
                    let payload = ocr::scan(&file, &id, gpu, &stop, |sec, n| {
                        let _ = tx.send(Event::Progress(format!(
                            "분석 위치 {} · 문구 {n}그룹",
                            clock(sec)
                        )));
                    })?;
                    Ok(Event::Ready(payload))
                });
            }
            "one" => self.parallel = 1,
            "two" => self.parallel = 2,
            "three" => self.parallel = 3,
            "four" => self.parallel = 4,
            "auto" => {
                let parallel = self.parallel;
                let gpu = self.gpu;
                self.work("자동 수집 시작 여부를 확인하세요.",move |tx,stop|{
                if !confirm(
                    &format!("최대 {parallel}편씩 미수집 방송을 스트리밍하고 암호화된 문구 시점을 자동으로 제보할까요? 영상은 저장하지 않습니다. 방송당 수 GB의 통신량이 발생할 수 있습니다. 처음에는 GitHub에서 yt-dlp와 Deno를 받아 검증합니다. 중지하면 분석 중인 모든 방송의 배정을 반환합니다. 닉네임과 금액을 아는 사람은 시점을 확인할 수 있습니다."),
                ) || stop.load(Ordering::Relaxed){return cancelled()}
                    let _=tx.send(Event::Progress("스트리밍 도구 준비 중…".into()));
                    automatic::run(tx, stop, gpu, parallel)
                });
            }
            "share" => {
                let Some(body) = self.index.clone() else {
                    return;
                };
                self.work("공유 여부를 확인하세요.",move |tx,stop|{
                if !confirm(
                    "방송 ID와 암호화된 문구 시점을 관리자 검토용으로 보낼까요? 닉네임·금액을 추측하면 시점을 확인할 수 있습니다.",
                ) || stop.load(Ordering::Relaxed){return cancelled()}
                    let _=tx.send(Event::Progress("보내는 중…".into()));
                    send(&body)?;
                    Ok(Event::Finish("관리자 검토용으로 접수됐습니다.".into()))
                });
            }
            "site" => cx.open_url(BASE),
            "archive" => {
                if let Some((_, id)) = self.archives.get(self.archive) {
                    cx.open_url(&format!("https://www.youtube.com/watch?v={id}"))
                }
            }
            _ => {
                if let Some(h) = self.rows.get_mut(self.row) {
                    if !valid(&h.id) {
                        return;
                    }
                    match key {
                        "paste" => {
                            if let Some(t) = parse_clock(&clip()) {
                                h.sec = t
                            } else {
                                self.info = "시:분:초 형식으로 복사해 주세요.".into()
                            }
                        }
                        "ocr2" | "ocr3" | "ocr7" => {
                            if let Some(start) = h.banner {
                                let delay = match key {
                                    "ocr2" => 2,
                                    "ocr3" => 3,
                                    _ => 7,
                                };
                                h.sec = (start + delay).min(86399);
                            }
                        }
                        "back" => h.sec = h.sec.saturating_sub(1),
                        "forward" => h.sec = (h.sec + 1).min(86399),
                        "play" => cx.open_url(&format!(
                            "https://www.youtube.com/watch?v={}&t={}",
                            h.id, h.sec
                        )),
                        "report" => {
                            let msg = format!(
                                "{} 방송 {}를 직접 확인하셨나요? 날짜·방송 ID·원본 ID·재생 위치만 전송합니다.",
                                h.date,
                                clock(h.sec)
                            );
                            let body = json!({"date":h.date,"source":h.source,"archive":h.id,"seconds":h.sec});
                            self.work("제보 여부를 확인하세요.", move |tx, stop| {
                                if !confirm(&msg) || stop.load(Ordering::Relaxed) {
                                    return cancelled();
                                }
                                let _ = tx.send(Event::Progress("제보 중…".into()));
                                send(&body)?;
                                Ok(Event::Finish("시각 제보가 접수됐습니다.".into()))
                            });
                        }
                        _ => (),
                    }
                }
            }
        }
    }
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let btn = |k: &'static str, label: &str, on: bool| {
            let enabled = (!self.busy || matches!(k, "stop" | "less" | "more"))
                && (k != "share" || self.index.is_some())
                && (k != "stop" || self.busy);
            div()
                .id(k)
                .rounded_md()
                .px_3()
                .py_2()
                .text_sm()
                .bg(rgb(if on { 0x2458ca } else { 0xe9effa }))
                .text_color(rgb(if on { 0xffffff } else { 0x23406a }))
                .child(label.to_string())
                .when(enabled, |b| {
                    b.cursor_pointer()
                        .hover(|s| s.opacity(0.78))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(k, cx);
                            cx.notify()
                        }))
                })
                .when(!enabled, |b| b.opacity(0.45))
        };
        let row = || div().flex().flex_wrap().items_center().gap_2();
        let mut card = div()
            .flex()
            .flex_col()
            .gap_4()
            .rounded_xl()
            .bg(rgb(0xffffff))
            .p_5();
        if self.shared {
            card = card.child(
                row()
                    .child("동시 수집")
                    .child(btn("one", "1편", self.parallel == 1))
                    .child(btn("two", "2편", self.parallel == 2))
                    .child(btn("three", "3편", self.parallel == 3))
                    .child(btn("four", "4편", self.parallel == 4))
                    .child(btn("auto", "자동 수집 시작", true)),
            );
            if self.lanes.iter().any(|(line, _)| !line.is_empty()) {
                for (i, (line, fraction)) in self.lanes.iter().enumerate() {
                    if line.is_empty() {
                        continue;
                    }
                    card = card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().child(format!("{}   ·   {}", i + 1, line)))
                            .child(
                                div()
                                    .h(px(5.))
                                    .w_full()
                                    .rounded_md()
                                    .bg(rgb(0xe9effa))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(*fraction))
                                            .rounded_md()
                                            .bg(rgb(0x2458ca)),
                                    ),
                            ),
                    );
                }
            } else {
                card=card.child(div().text_sm().child("YouTube 720p · 완료 후 다음 방송 자동 배정 · 동시 수집 수에 따라 통신량과 메모리 사용량이 늘어납니다."))
                .child(row().child(btn("prev","이전",false)).child(self.archives.get(self.archive).map(|(d,id)|format!("{d}   ·   {id}")).unwrap_or_default()).child(btn("next","다음",false)).child(btn("choose","방송 링크 붙여넣기",false)))
                .child(row().child(btn("archive","방송 열기",false)).child(btn("file","로컬 영상 선택",false)).child(btn("share","결과 공유",false)))
                .child(div().text_sm().child("공유 시 방송 ID와 암호화된 문구 시점을 전송합니다. 닉네임과 금액을 아는 사람은 시점을 확인할 수 있습니다."));
            }
        } else {
            card=card.child(row().child(btn("csv","후원 CSV 선택",true)).child(btn("clear","내역 지우기",false)))
 .child(div().text_sm().child("투네이션 내정보 → 후원내역 → CSV 다운로드 · CSV 원본과 닉네임은 전송하지 않습니다."));
            if let Some(h) = self.rows.get(self.row) {
                card = card
                    .child(
                        row()
                            .child(btn("prev", "이전", false))
                            .child(format!(
                                "{} / {}   ·   {} {}   ·   {}",
                                self.row + 1,
                                self.rows.len(),
                                h.date,
                                h.time,
                                h.why
                            ))
                            .child(btn("next", "다음", false)),
                    )
                    .child(format!(
                        "원본 {}    방송 {}    {}",
                        h.source,
                        h.id,
                        clock(h.sec)
                    ))
                    .when_some(h.banner, |card, start| {
                        card.child(
                            row()
                                .child(format!("문구 감지 {}", clock(start)))
                                .child(btn("ocr2", "+2초", h.sec == start + 2))
                                .child(btn("ocr3", "+3초", h.sec == start + 3))
                                .child(btn("ocr7", "+7초", h.sec == start + 7)),
                        )
                    })
                    .child(
                        row()
                            .child(btn("back", "−1초", false))
                            .child(btn("forward", "+1초", false))
                            .child(btn("paste", "시각 붙여넣기", false))
                            .child(btn("play", "▶ 방송 확인", true))
                            .child(btn("report", "시각 제보", false)),
                    );
            } else {
                card = card.child("공개 기록과 후원 문구에서 내 영도를 찾으세요.")
            }
        }
        div()
            .id("root")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(0xf4f7fc))
            .text_color(rgb(0x152947))
            .font_family("Malgun Gothic")
            .p_6()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                row()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("과로사 영도 수집기"),
                    )
                    .child(div().text_sm().child(self.version.clone()))
                    .child(btn("site", "영도 파인더 ↗", false)),
            )
            .child(
                row()
                    .child(btn("csvTab", "내 후원 찾기", !self.shared))
                    .child(btn("ocrTab", "공동 OCR 수집", self.shared))
                    .child(btn("reload", "목록 새로고침", false)),
            )
            .child(card)
            .child(
                row()
                    .child(btn("less", "−", false))
                    .child(if self.cpu.is_some() {
                        format!("CPU 상한 {}%", self.limit)
                    } else {
                        "CPU 제한 불가".into()
                    })
                    .child(btn("more", "+", false))
                    .child(btn(
                        "gpu",
                        if self.gpu {
                            "NVDEC 켜짐"
                        } else {
                            "GPU 디코딩 꺼짐"
                        },
                        self.gpu,
                    ))
                    .child(btn("stop", "중지", false)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x2154ba))
                    .child(self.info.clone()),
            )
    }
}
fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(830.), px(650.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(Panel::new),
        )
        .unwrap();
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        cx.activate(true);
    });
}

#[test]
#[ignore = "requires a local H.264 sample, NVIDIA driver, and Korean OCR"]
fn verify_local() {
    use windows::{Globalization::Language, Media::Ocr::OcrEngine, core::HSTRING};
    let _engine =
        OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from("ko")).unwrap())
            .unwrap();
    let path = std::path::PathBuf::from(std::env::var_os("TEST_VIDEO").unwrap());
    let mut frames = [vec![], vec![]];
    for gpu in [false, true] {
        let t = std::time::Instant::now();
        ocr::frames(&path, gpu, |frame, time| {
            frames[gpu as usize].push((time, frame));
            Ok(())
        })
        .unwrap();
        println!(
            "NVDEC={gpu} frames={} time={:?}",
            frames[gpu as usize].len(),
            t.elapsed()
        );
    }
    assert!(!frames[0].is_empty());
    assert_eq!(frames[0].len(), frames[1].len());
    for (a, b) in frames[0].iter().zip(&frames[1]) {
        assert_eq!(a.0, b.0);
        let delta: u64 =
            a.1.iter()
                .zip(&b.1)
                .map(|(a, b)| a.abs_diff(*b) as u64)
                .sum();
        assert!(delta < a.1.len() as u64);
    }
}
#[test]
#[ignore = "reads the public archive catalog"]
fn verify_catalog() {
    let d = get("data").unwrap();
    assert!(!archives(&d).is_empty());
    println!("archives {}", archives(&d).len());
}
#[test]
fn check_csv() {
    let path = std::env::temp_dir().join(format!("goarosa-{}.csv", std::process::id()));
    std::fs::write(&path,"시간,크리에이터,이름,금액,종류,내용\n2025-01-01 15:01:05,과로사1,가,1000,영상 후원,video://youtu.be/AAAAAAAAAAA\n2025-01-01 15:02:05,과로사11,가,1000,영상 후원,video://youtu.be/BBBBBBBBBBB").unwrap();
    let rows=read_csv(&path,&json!({"archives":{"2025-01-01":["CCCCCCCCCCC"]},"events":[{"date":"2025-01-01","archive":"CCCCCCCCCCC","source":"AAAAAAAAAAA","seconds":42}]}),&AtomicBool::new(false)).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sec, 42);
}
