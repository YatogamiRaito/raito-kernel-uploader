//! ROM indirme: yalnızca iskelet (yol haritası README'de).
//!
//! Hedef: uygulama Raito ROM'un GitHub Releases sayfasından son sürümü bulup zip'i ve .sha256'sını indirsin,
//! ardından aynı kurulum akışına versin. Kaynak bir trait arkasında; ileride ayna sunucular veya
//! s20fe-updates deposundaki OTA bildirimi aynı arayüzle eklenebilir.

// İskelet: arayüz şimdiden tanımlı, kullanan kod yol haritasında.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use thiserror::Error;

/// Bir sürümdeki indirilebilir dosya.
#[derive(Debug, Clone)]
pub struct RomAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// Bir ROM sürümü: zip ve onu doğrulayan .sha256.
#[derive(Debug, Clone)]
pub struct RomRelease {
    pub tag: String,
    pub zip: RomAsset,
    pub sha256: Option<RomAsset>,
}

#[derive(Debug, Error)]
pub enum RomError {
    #[error("ROM download is not available yet in this version")]
    NotImplemented,
    #[error("network error: {0}")]
    Network(String),
    #[error("no release zip found in {0}")]
    NoAsset(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// ROM sürümlerinin kaynağı.
pub trait RomSource {
    /// Kullanıcıya gösterilen ad.
    fn name(&self) -> String;
    /// En son sürüm.
    fn latest(&self) -> Result<RomRelease, RomError>;
    /// Sürümün zip'ini ve .sha256'sını `dest` klasörüne indirir; zip'in yolunu döner.
    /// Dönen yol doğrudan `installer::Options::zip` olarak kullanılabilir.
    fn download(
        &self,
        release: &RomRelease,
        dest: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<PathBuf, RomError>;
}

/// GitHub Releases kaynağı (varsayılan: YatogamiRaito/s20fe-oneui9).
pub struct GithubReleases {
    pub owner: String,
    pub repo: String,
}

impl Default for GithubReleases {
    fn default() -> Self {
        GithubReleases {
            owner: "YatogamiRaito".into(),
            repo: "s20fe-oneui9".into(),
        }
    }
}

impl GithubReleases {
    pub fn releases_page(&self) -> String {
        format!("https://github.com/{}/{}/releases", self.owner, self.repo)
    }
}

impl RomSource for GithubReleases {
    fn name(&self) -> String {
        format!("GitHub {}/{}", self.owner, self.repo)
    }

    // TODO(yol haritası): GET https://api.github.com/repos/{owner}/{repo}/releases/latest,
    // "S20FE-OneUI9-*.zip" ve aynı adlı ".sha256" varlığını seç.
    fn latest(&self) -> Result<RomRelease, RomError> {
        Err(RomError::NotImplemented)
    }

    // TODO(yol haritası): devam ettirilebilir indirme (Range), boş alan kontrolü, bitince checksum.
    fn download(
        &self,
        _release: &RomRelease,
        _dest: &Path,
        _progress: &mut dyn FnMut(u64, u64),
    ) -> Result<PathBuf, RomError> {
        Err(RomError::NotImplemented)
    }
}
