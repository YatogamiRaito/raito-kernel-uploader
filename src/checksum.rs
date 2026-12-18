//! Zip doğrulama: .sha256 dosyası ve SHA-256 hesaplama (install.ps1 adım 2) + ek kontroller.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// install.ps1: `$shaFile = "$Zip.sha256"` (uzantı eklenir, değiştirilmez).
pub fn sha_file_for(zip: &Path) -> PathBuf {
    let mut s = zip.as_os_str().to_owned();
    s.push(".sha256");
    PathBuf::from(s)
}

/// install.ps1: `((Get-Content $shaFile -Raw).Trim() -split '\s+')[0].ToLower()`
/// Get-Content UTF-8 BOM'u atar; burada da atılır. Boş dosyada "" döner (betikte de öyle).
pub fn expected_hash(content: &str) -> String {
    content
        .trim_start_matches('\u{feff}')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase()
}

/// .sha256 dosyasındaki ikinci alan (sha256sum biçimi: "<hash>  <dosya adı>"), varsa.
pub fn named_file(content: &str) -> Option<String> {
    let mut parts = content.trim_start_matches('\u{feff}').split_whitespace();
    parts.next()?;
    parts.next().map(|s| s.trim_start_matches('*').to_string())
}

/// Ek kontrol: geçerli bir SHA-256 onaltılık değer mi (64 karakter).
pub fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Dosyanın SHA-256'sını küçük harf onaltılık olarak hesaplar. `progress(okunan, toplam)` çağrılır.
pub fn sha256_file(path: &Path, mut progress: impl FnMut(u64, u64)) -> io::Result<String> {
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done, total);
    }
    Ok(to_hex(&hasher.finalize()))
}

pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Ek kontrol: dosya bir zip arşivi gibi başlıyor mu ("PK\x03\x04" yerel dosya başlığı).
pub fn looks_like_zip(path: &Path) -> io::Result<bool> {
    let mut magic = [0u8; 4];
    let mut file = File::open(path)?;
    let n = file.read(&mut magic)?;
    Ok(n == 4 && &magic == b"PK\x03\x04")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_expected_hash_like_powershell() {
        let h = "ABCDEF0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789";
        assert_eq!(
            expected_hash(&format!("{h}  S20FE.zip\n")),
            h.to_lowercase()
        );
        assert_eq!(
            expected_hash(&format!("\u{feff}  {h}\r\n")),
            h.to_lowercase()
        );
        assert_eq!(expected_hash("   \n"), "");
    }

    #[test]
    fn reads_file_name() {
        assert_eq!(named_file("abc  a.zip").as_deref(), Some("a.zip"));
        assert_eq!(named_file("abc *a.zip").as_deref(), Some("a.zip"));
        assert_eq!(named_file("abc"), None);
    }

    #[test]
    fn validates_hash_format() {
        assert!(is_valid_sha256(&"a".repeat(64)));
        assert!(!is_valid_sha256(&"a".repeat(63)));
        assert!(!is_valid_sha256(&"g".repeat(64)));
    }

    #[test]
    fn hashes_known_value() {
        let dir = std::env::temp_dir().join(format!("rku-sha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("abc.bin");
        std::fs::write(&p, b"abc").unwrap();
        let h = sha256_file(&p, |_, _| {}).unwrap();
        assert_eq!(
            h,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sha_file_appends_extension() {
        assert_eq!(
            sha_file_for(Path::new("dir/S20FE.zip")),
            PathBuf::from("dir/S20FE.zip.sha256")
        );
    }
}
