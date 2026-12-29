use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use ring::{
    aead, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroU32,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use unicode_normalization::UnicodeNormalization;

pub const BASE: &str = "https://morialuluka.com/goarosa/";
pub fn valid(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"_-".contains(&x))
}
pub fn clock(t: u32) -> String {
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}
pub fn parse_clock(text: &str) -> Option<u32> {
    let values: Vec<u32> = text
        .trim()
        .split(':')
        .map(|s| s.parse())
        .collect::<Result<_, _>>()
        .ok()?;
    match values.as_slice() {
        [h, m, s] if *h < 24 && *m < 60 && *s < 60 => Some(h * 3600 + m * 60 + s),
        _ => None,
    }
}
pub fn agent() -> ureq::Agent {
    ureq::builder()
        .redirects(0)
        .timeout(Duration::from_secs(20))
        .user_agent("GoarosaCollector/1.1 (Windows)")
        .build()
}
pub fn get(path: &str) -> Result<Value> {
    let response = agent()
        .get(&format!("{BASE}{path}"))
        .set("X-Requested-With", "goarosa")
        .call()
        .map_err(|_| anyhow::anyhow!("목록을 받지 못했습니다. 잠시 뒤 다시 시도하세요."))?;
    Ok(response.into_json()?)
}
pub fn send(payload: &Value) -> Result<()> {
    let body = serde_json::to_vec(payload)?;
    ensure!(body.len() <= 65536, "결과가 업로드 허용 크기를 넘었습니다.");
    match agent()
        .post(&format!("{BASE}community"))
        .set("X-Requested-With", "goarosa-collector")
        .set("Content-Type", "application/json")
        .send_bytes(&body)
    {
        Ok(r) if r.status() == 202 => Ok(()),
        Err(ureq::Error::Status(409, _)) => bail!("이미 접수한 기록입니다."),
        Err(ureq::Error::Status(429, _)) => bail!("접수 한도에 도달했습니다. 잠시 후 확인하세요."),
        _ => bail!("전송을 확인할 수 없습니다."),
    }
}
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| anyhow::anyhow!("난수 생성 실패"))?;
    Ok(out)
}
pub fn pair(name: &str, amount: u32) -> String {
    let n: String = name.nfc().filter(|c| !c.is_whitespace()).collect();
    json!([n.to_lowercase(), amount]).to_string()
}
fn key(pair: &str, salt: &[u8]) -> aead::LessSafeKey {
    let mut k = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(150000).unwrap(),
        salt,
        pair.as_bytes(),
        &mut k,
    );
    aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &k).unwrap())
}
pub fn seal(id: &str, groups: &BTreeMap<String, Vec<u32>>) -> Result<Value> {
    let salt = random::<16>()?;
    let mut labels = vec![];
    for (p, times) in groups {
        let iv = random::<12>()?;
        let mut body = serde_json::to_vec(times)?;
        key(p, &salt)
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(iv),
                aead::Aad::from(id.as_bytes()),
                &mut body,
            )
            .map_err(|_| anyhow::anyhow!("암호화 실패"))?;
        labels.push(B64.encode([iv.as_slice(), &body].concat()));
    }
    labels.sort();
    Ok(json!({"archive":id,"index":{"v":1,"salt":B64.encode(salt),"labels":labels}}))
}
fn unlock(id: &str, index: &Value, p: &str) -> Result<Vec<u32>> {
    let salt = B64.decode(index["salt"].as_str().context("salt")?)?;
    let k = key(p, &salt);
    for v in index["labels"].as_array().context("labels")? {
        let mut raw = B64.decode(v.as_str().context("record")?)?;
        if raw.len() < 29 {
            continue;
        }
        let (iv, cipher) = raw.split_at_mut(12);
        if let Ok(bytes) = k.open_in_place(
            aead::Nonce::try_assume_unique_for_key(iv).unwrap(),
            aead::Aad::from(id.as_bytes()),
            cipher,
        ) {
            let ts: Vec<u32> = serde_json::from_slice(bytes)?;
            return Ok(ts.into_iter().filter(|s| *s < 86400).collect());
        }
    }
    Ok(vec![])
}
#[derive(Clone)]
pub struct Hit {
    pub date: String,
    pub time: String,
    pub source: String,
    pub id: String,
    pub sec: u32,
    pub why: &'static str,
    pub banner: Option<u32>,
}
pub fn archives(data: &Value) -> Vec<(String, String)> {
    let mut list = vec![];
    if let Some(map) = data["archives"].as_object() {
        for (date, ids) in map.iter().rev() {
            for id in ids
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| valid(s))
            {
                list.push((date.clone(), id.into()))
            }
        }
    }
    list
}
fn add_banner(hits: &mut BTreeMap<u32, (&'static str, Option<u32>)>, sec: u32, index: &Value) {
    let t = sec as u64 * 10;
    let mut near = index["starts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .filter(|&x| x < 864000 && x + 30 >= t && x <= t + 120);
    let (start, why) = match (near.next(), near.next()) {
        (Some(x), None) => ((x / 10) as u32, "화면 전환 추정"),
        _ => (sec, "문구만 일치 · 시작 미확인"),
    };
    if !hits
        .range(sec.min(start)..=sec.max(start))
        .any(|(_, (_, b))| b.is_none())
    {
        hits.entry(start).or_insert((why, Some(sec)));
    }
}

#[test]
fn banner_playback() {
    let mut hits = BTreeMap::from([(100, ("공개 기록", None))]);
    add_banner(&mut hits, 98, &json!({"starts":[1001]}));
    add_banner(&mut hits, 4872, &json!({"starts":[48797]}));
    add_banner(&mut hits, 5000, &json!({"starts":[50010,50050]}));
    add_banner(&mut hits, 6000, &json!({}));
    assert_eq!(hits[&100], ("공개 기록", None));
    assert_eq!(hits[&4879].1, Some(4872));
    assert_eq!(
        hits.keys().copied().collect::<Vec<_>>(),
        [100, 4879, 5000, 6000]
    );
}
pub fn read_csv(path: &Path, data: &Value, stop: &AtomicBool) -> Result<Vec<Hit>> {
    ensure!(
        path.metadata()?.len() <= 16777216,
        "16MB 이하의 CSV를 선택하세요."
    );
    let bytes = std::fs::read(path)?;
    let s = match std::str::from_utf8(&bytes) {
        Ok(s) => s.into(),
        Err(_) => encoding_rs::EUC_KR.decode(&bytes).0,
    };
    let mut csv = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(s.as_bytes());
    let h = csv.headers()?.clone();
    let col = |name: &str| {
        h.iter()
            .position(|s| s == name)
            .context("투네이션 CSV 열을 확인하세요.")
    };
    let (creator, kind, time, content) =
        (col("크리에이터")?, col("종류")?, col("시간")?, col("내용")?);
    let name = col("이름").or_else(|_| col("닉네임")).ok();
    let amount = col("금액").ok();
    let re = regex::Regex::new(
        r"^(?:\w+://)?(?:(?:(?:www|m|music)\.)?youtube\.com/(?:watch\?(?:[^#]*&)?v=|shorts/|embed/)|(?:www\.)?youtu\.be/)([a-zA-Z0-9_-]{11})(?:$|[?&#/])",
    )?;
    let mut out = vec![];
    let mut indexes = HashMap::new();
    let mut seen = HashMap::new();
    for row in csv.records() {
        if stop.load(Ordering::Relaxed) {
            bail!("검색을 중지했습니다.")
        }
        let row = row.context("CSV 행을 확인하세요.")?;
        if &row[creator] != "과로사1" || &row[kind] != "영상 후원" {
            continue;
        }
        let Some((day, t)) = row[time].split_once(' ') else {
            continue;
        };
        let Some(caps) = re.captures(&row[content]) else {
            continue;
        };
        let src = &caps[1];
        let nick = name.and_then(|i| row.get(i)).unwrap_or("");
        let sum = amount
            .and_then(|i| row.get(i))
            .and_then(|s| s.replace(',', "").parse::<u32>().ok())
            .unwrap_or(0);
        let mut ids: Vec<_> = data["archives"][day]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| valid(s))
            .collect();
        if ids.is_empty() {
            ids.push("")
        }
        for id in ids {
            let mut hits = BTreeMap::new();
            for event in data["events"].as_array().into_iter().flatten() {
                if event["date"] == day && event["source"] == src && event["archive"] == id {
                    if let Some(sec) = event["seconds"].as_f64() {
                        hits.insert(sec as u32, ("공개 기록", None));
                    }
                }
            }
            let mut status = if id.is_empty() {
                "등록된 방송 없음"
            } else {
                "직접 탐색"
            };
            if !nick.is_empty()
                && sum > 0
                && data["label_ids"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x == id))
            {
                let key = pair(nick, sum);
                let times = seen.entry((id, key.clone())).or_insert_with(|| {
                    let index = indexes
                        .entry(id)
                        .or_insert_with(|| get(&format!("feature/labels/{id}")).ok());
                    index.as_ref().and_then(|idx| unlock(id, idx, &key).ok())
                });
                if let Some(ts) = times
                    && let Some(Some(index)) = indexes.get(id)
                {
                    for &sec in ts.iter() {
                        add_banner(&mut hits, sec, index);
                    }
                } else {
                    status = "문구 대조 실패"
                }
            }
            if hits.is_empty() {
                hits.insert(0, (status, None));
            }
            for (sec, (why, banner)) in hits {
                out.push(Hit {
                    date: day.into(),
                    time: t.into(),
                    source: src.into(),
                    id: id.into(),
                    sec,
                    why,
                    banner,
                });
            }
            ensure!(out.len() <= 50000, "CSV를 나누어 주세요.");
        }
    }
    Ok(out)
}
#[test]
fn roundtrip() {
    let p = pair("테 스트", 4600);
    let value = seal("AAAAAAAAAAA", &BTreeMap::from([(p.clone(), vec![4872])])).unwrap();
    assert_eq!(
        unlock("AAAAAAAAAAA", &value["index"], &p).unwrap(),
        vec![4872]
    );
    assert!(
        unlock("BBBBBBBBBBB", &value["index"], &p)
            .unwrap()
            .is_empty()
    );
}
