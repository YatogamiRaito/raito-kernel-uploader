//! GitHub'daki sürümler: uygulamanın kendi yeni sürümü ve ilk kurulumun dosyaları. Yalnızca herkese açık sürüm bilgisi
//! okunur; telefon ya da kullanıcı hakkında hiçbir şey gönderilmez.

use crate::checksum;
use crate::tools;
use crate::ui::{Throttle, human_bytes};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const OWNER: &str = "YatogamiRaito";
const SELF_REPO: &str = "raito-kernel-uploader";
pub const RECOVERY_REPO: &str = "skyward";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// GitHub'ın dosya için kaydettiği SHA-256; yoksa dosya doğrulanamaz.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub page: String,
    pub assets: Vec<Asset>,
}

pub fn releases_page(repo: &str) -> String {
    format!("https://github.com/{OWNER}/{repo}/releases/latest")
}

/// `GET /repos/{owner}/{repo}/releases/latest` cevabı.
pub fn parse_release(json: &str) -> Option<Release> {
    let v: Value = serde_json::from_str(json).ok()?;
    let text = |v: &Value, key: &str| v.get(key)?.as_str().map(str::to_string);
    let prefix = format!("https://github.com/{OWNER}/");
    let assets = v
        .get("assets")?
        .as_array()?
        .iter()
        .filter_map(|a| {
            let name = text(a, "name")?;
            // Ad bir dosya adı olarak kullanılacak: yol ayırıcısı taşıyan alınmaz.
            if name.contains(['/', '\\', ':']) || name.starts_with('.') {
                return None;
            }
            Some(Asset {
                name,
                url: text(a, "browser_download_url").filter(|u| u.starts_with(&prefix))?,
                size: a.get("size")?.as_u64()?,
                sha256: text(a, "digest")
                    .and_then(|d| d.strip_prefix("sha256:").map(str::to_ascii_lowercase))
                    .filter(|h| checksum::is_valid_sha256(h)),
            })
        })
        .collect();
    Some(Release {
        tag: text(&v, "tag_name")?,
        page: text(&v, "html_url").filter(|u| u.starts_with(&prefix))?,
        assets,
    })
}

pub fn latest(repo: &str, timeout: Duration) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{OWNER}/{repo}/releases/latest");
    let body = tools::agent(timeout)
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .into_body()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    parse_release(&body).ok_or_else(|| "GitHub's answer could not be read".to_string())
}

/// `v0.1.2`, `0.1.2` -> (0, 1, 2)
fn version(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.trim().trim_start_matches('v').splitn(3, '.');
    let mut next = || parts.next()?.parse().ok();
    Some((next()?, next()?, next()?))
}

pub fn is_newer(tag: &str, current: &str) -> bool {
    matches!((version(tag), version(current)), (Some(t), Some(c)) if t > c)
}

/// Bu uygulamanın daha yeni bir sürümü varsa. Ağ yoksa sessizce None: kurulum internete bağlı değildir.
pub fn newer_self() -> Option<Release> {
    latest(SELF_REPO, Duration::from_secs(6))
        .ok()
        .filter(|r| is_newer(&r.tag, env!("CARGO_PKG_VERSION")))
}

/// Dosyayı `dir`'e indirir ve GitHub'ın SHA-256'sıyla karşılaştırır. Aynı dosya zaten oradaysa yeniden indirmez.
/// Yarım ya da bozuk dosya asıl adıyla bırakılmaz.
pub fn fetch(asset: &Asset, dir: &Path, on: &mut dyn FnMut(&str, f32)) -> Result<PathBuf, String> {
    let want = asset
        .sha256
        .as_deref()
        .ok_or_else(|| format!("GitHub gives no SHA-256 for {}", asset.name))?;
    let same = |p: &Path| checksum::sha256_file(p, |_, _| {}).is_ok_and(|h| h == want);
    let dest = dir.join(&asset.name);
    if dest.is_file() && same(&dest) {
        return Ok(dest);
    }
    fs::create_dir_all(dir).map_err(|e| format!("Cannot write to {}: {e}", dir.display()))?;
    let part = dir.join(format!("{}.part", asset.name));
    let mut throttle = Throttle::new();
    let result = tools::fetch_to(&asset.url, &part, &mut |done, _| {
        if throttle.ready() {
            on(
                &format!(
                    "{}: {} / {}",
                    asset.name,
                    human_bytes(done),
                    human_bytes(asset.size)
                ),
                (done as f64 / asset.size.max(1) as f64) as f32,
            );
        }
    })
    .map_err(|e| format!("Could not download {}: {e}", asset.name))
    .and_then(|()| {
        if same(&part) {
            fs::rename(&part, &dest).map_err(|e| format!("Cannot write {}: {e}", dest.display()))
        } else {
            Err(format!(
                "{} is damaged: its SHA-256 is not the one GitHub lists. Download it again.",
                asset.name
            ))
        }
    });
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result.map(|()| dest)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const SKYWARD: &str = r#"{"tag_name":"r8q-2026.12.19","html_url":"https://github.com/YatogamiRaito/skyward/releases/tag/r8q-2026.12.19","assets":[
{"name":"Skyward-r8q-eb741de-2026.12.19-AP.tar.md5","size":10,"digest":"sha256:AAaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","browser_download_url":"https://github.com/YatogamiRaito/skyward/releases/download/r8q-2026.12.19/Skyward-r8q-eb741de-2026.12.19-AP.tar.md5"},
{"name":"Skyward-r8q-eb741de-2026.12.19-readonly-AP.tar.md5","size":10,"digest":null,"browser_download_url":"https://github.com/YatogamiRaito/skyward/releases/download/r8q-2026.12.19/Skyward-r8q-eb741de-2026.12.19-readonly-AP.tar.md5"},
{"name":"vbmeta-disabled-SM-G780G.tar.md5","size":10,"digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","browser_download_url":"https://github.com/YatogamiRaito/skyward/releases/download/r8q-2026.12.19/vbmeta-disabled-SM-G780G.tar.md5"},
{"name":"../evil","size":1,"browser_download_url":"https://github.com/YatogamiRaito/skyward/x"},
{"name":"elsewhere.tar","size":1,"browser_download_url":"https://example.com/elsewhere.tar"}]}"#;

    #[test]
    fn releases_are_parsed_and_odd_assets_left_out() {
        let r = parse_release(SKYWARD).unwrap();
        assert_eq!(r.tag, "r8q-2026.12.19");
        let names: Vec<&str> = r.assets.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names.len(), 3, "{names:?}");
        assert_eq!(r.assets[0].sha256.as_deref(), Some("a".repeat(64).as_str()));
        assert_eq!(r.assets[1].sha256, None);
        assert_eq!(parse_release("{\"message\":\"rate limit\"}"), None);
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("v0.1.9", "0.2.0"));
        assert!(!is_newer("nightly", "0.2.0"));
    }

    #[test]
    fn a_file_without_a_checksum_is_never_fetched() {
        let r = parse_release(SKYWARD).unwrap();
        let dir = std::env::temp_dir().join(format!("rku-nosha-{}", std::process::id()));
        assert!(fetch(&r.assets[1], &dir, &mut |_, _| {}).is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn a_file_already_there_is_checked_not_downloaded() {
        let dir = std::env::temp_dir().join(format!("rku-have-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.tar.md5"), b"abc").unwrap();
        let asset = Asset {
            name: "a.tar.md5".into(),
            // Bağlanılamayan adres: indirmeye kalkarsa test düşer.
            url: "https://127.0.0.1:1/a".into(),
            size: 3,
            sha256: Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into()),
        };
        assert!(fetch(&asset, &dir, &mut |_, _| {}).is_ok());
        fs::write(dir.join("a.tar.md5"), b"abd").unwrap();
        assert!(fetch(&asset, &dir, &mut |_, _| {}).is_err());
        assert!(!dir.join("a.tar.md5.part").exists());
        fs::remove_dir_all(&dir).ok();
    }
}
