use crate::{Event, tools::hash};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{Cursor, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    sync::mpsc::Sender,
    thread,
    time::Duration,
};
const RELEASES: &str = "https://github.com/MedeiaBeliar/goarosa-gpui/releases";
const KEY: &str = "mr+E1F1xz9Qt8evpQIpDYevmKZjhgBwBD9uGKZNTZqY=";
const EXE: &str = "goarosa-collector.exe";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn version(s: &str) -> Result<[u32; 3]> {
    let mut fields = s.split('.');
    let mut out = [0; 3];
    for n in &mut out {
        let text = fields.next().context("version")?;
        *n = text.parse()?;
        ensure!(n.to_string() == text);
    }
    ensure!(fields.next().is_none());
    Ok(out)
}

fn download(url: &str, max: u64) -> Result<Vec<u8>> {
    let resp = ureq::builder()
        .timeout(Duration::from_secs(120))
        .timeout_connect(Duration::from_secs(10))
        .user_agent(concat!("GoarosaCollector/", env!("CARGO_PKG_VERSION")))
        .build()
        .get(url)
        .call()?;
    ensure!(resp.status() == 200 && resp.get_url().starts_with("https://"));
    let mut bytes = Vec::new();
    resp.into_reader().take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max);
    Ok(bytes)
}

fn verify(m: &Value, key: &[u8]) -> Result<String> {
    let v = m["version"].as_str().context("version")?;
    version(v)?;
    let sum = m["sha256"].as_str().context("sha256")?;
    ensure!(sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()));
    let name = format!("goarosa-gpui-windows-x64-v{v}.zip");
    let sig = STANDARD.decode(m["signature"].as_str().context("signature")?)?;
    let line = format!("{sum}  {name}\n");
    UnparsedPublicKey::new(&ED25519, key)
        .verify(line.as_bytes(), &sig)
        .map_err(|_| anyhow::anyhow!("release signature"))?;
    Ok(name)
}
fn unpack(zip: Vec<u8>, sum: &str) -> Result<Vec<u8>> {
    ensure!(hash(&zip) == sum, "release checksum");
    let mut archive = zip::ZipArchive::new(Cursor::new(zip))?;
    let file = archive.by_name(EXE)?;
    ensure!(file.is_file() && (1024..=100_000_000).contains(&file.size()));
    let mut bytes = Vec::new();
    let size = file.size();
    file.take(size + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == size && bytes.starts_with(b"MZ"));
    Ok(bytes)
}

// Windows allows a mapped image to be renamed but can refuse overwriting it.
// Stage on the same volume and retain the original for rollback.
fn install(path: &Path, bytes: &[u8]) -> Result<()> {
    let pid = std::process::id();
    let stage = path.with_extension(format!("{pid}.new"));
    let old = path.with_extension(format!("{pid}.previous"));
    ensure!(!old.exists());
    let mut file = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&stage)?;
    let result = (move || -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        use std::io::Seek;
        file.rewind()?;
        let mut check = Vec::new();
        file.read_to_end(&mut check)?;
        ensure!(check == bytes);
        drop(file);
        fs::rename(path, &old)?;
        if let Err(e) = fs::rename(path.with_extension(format!("{pid}.new")), path) {
            fs::rename(&old, path)?;
            return Err(e.into());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}
fn check(path: &Path, current: &str, original: &str) -> Result<Option<String>> {
    let data = download(&format!("{RELEASES}/latest/download/update.json"), 4096)?;
    let manifest: Value = serde_json::from_slice(&data)?;
    let file = verify(&manifest, &STANDARD.decode(KEY)?)?;
    let v = manifest["version"].as_str().unwrap();
    if version(v)? <= version(current)? {
        return Ok(None);
    }
    let zip = download(&format!("{RELEASES}/download/v{v}/{file}"), 64_000_000)?;
    let bytes = unpack(zip, manifest["sha256"].as_str().unwrap())?;
    replace(path, original, &bytes)?;
    Ok(Some(v.to_owned()))
}
fn replace(path: &Path, original: &str, bytes: &[u8]) -> Result<()> {
    let mut lock = OpenOptions::new().read(true).open(path)?;
    lock.try_lock()?;
    let mut old = Vec::new();
    lock.read_to_end(&mut old)?;
    ensure!(hash(&old) == original, "installation changed");
    install(path, bytes)
}
pub fn start(tx: Sender<Event>) {
    thread::spawn(move || {
        let Ok(path) = std::env::current_exe() else {
            return;
        };
        if path.file_name().and_then(|s| s.to_str()) != Some(EXE) {
            return;
        }
        let Ok(bytes) = fs::read(&path) else { return };
        let original = hash(&bytes);
        drop(bytes);
        loop {
            if let Ok(Some(v)) = check(&path, VERSION, &original) {
                let _ = tx.send(Event::Updated(v));
                break;
            }
            thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;
    #[test]
    fn signed_release() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[11; 32]).unwrap();
        let key = pair.public_key().as_ref();
        let checksum = hash(b"original");
        let line = format!("{checksum}  goarosa-gpui-windows-x64-v1.2.3.zip\n");
        let mut m = json!({"version":"1.2.3","sha256":checksum,"signature":STANDARD.encode(pair.sign(line.as_bytes()))});
        assert!(verify(&m, key).is_ok());
        assert!(unpack(b"changed".to_vec(), &checksum).is_err());
        assert!(verify(&m, &STANDARD.decode(KEY).unwrap()).is_err());
        m["version"] = json!("9.2.3");
        assert!(verify(&m, key).is_err());
        assert!(version("1.10.0").unwrap() > version("1.9.9").unwrap());
        assert!(version("1.2.3/../").is_err());
    }
    #[test]
    fn held_image() {
        if std::env::var_os("GOAROSA_TEST_HOLD").is_some() {
            thread::sleep(Duration::from_secs(15));
        }
    }
    #[test]
    fn running_swap() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("goarosa-swap-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join(EXE);
        fs::copy(std::env::current_exe()?, &path)?;
        let old = hash(&fs::read(&path)?);
        let mut child = std::process::Command::new(&path)
            .args(["--exact", "update::tests::held_image"])
            .env("GOAROSA_TEST_HOLD", "1")
            .spawn()?;
        thread::sleep(Duration::from_millis(350));
        let result = replace(&path, &old, b"new image");
        let running = child.try_wait()?.is_none();
        let _ = child.kill();
        child.wait()?;
        let contents = fs::read(&path)?;
        fs::remove_file(&path)?;
        let old_path = path.with_extension(format!("{}.previous", std::process::id()));
        if result.is_ok() {
            assert_eq!(hash(&fs::read(&old_path)?), old);
            fs::remove_file(old_path)?;
        }
        fs::remove_dir(dir)?;
        result?;
        assert!(running);
        assert_eq!(contents, b"new image");
        Ok(())
    }
    #[test]
    #[ignore = "Downloads the published release to a disposable file"]
    fn published() -> Result<()> {
        let path = std::env::temp_dir().join(format!("goarosa-update-{}.exe", std::process::id()));
        fs::File::create_new(&path)?;
        let result = check(&path, "1.1.3", &hash(&[]));
        let contents = fs::read(&path)?;
        fs::remove_file(&path)?;
        if matches!(result, Ok(Some(_))) {
            fs::remove_file(path.with_extension(format!("{}.previous", std::process::id())))?;
        }
        assert_eq!(result?.as_deref(), Some(VERSION));
        assert_eq!(
            hash(&contents),
            hash(&fs::read("target/release/goarosa-collector.exe")?)
        );
        Ok(())
    }
}
