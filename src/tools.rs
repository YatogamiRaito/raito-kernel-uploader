//! adb'yi bulma ya da Google'dan indirme (install.ps1 adım 1).
//!
//! Birebir davranış:
//!   1. PATH'te adb varsa onu kullan (`Get-Command adb`).
//!   2. Yoksa uygulama klasöründeki `platform-tools/adb(.exe)`.
//!   3. O da yoksa Google'ın resmi platform-tools zip'ini geçici klasöre indir, uygulama klasörüne aç,
//!      geçici dosyayı sil.
//!
//! Ek kontroller: disk alanı, klasör yazılabilir mi (değilse kullanıcı veri klasörü), indirmenin
//! boyutu, zip'ten gerçekten adb çıktı mı, adb çalışıyor mu.

use crate::error::{Result, fail};
use crate::platform::Platform;
use crate::ui::{Throttle, Ui, human_bytes};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// İndirme ve açma için istenen en az boş alan (platform-tools açılmış hali ~30 MB).
const MIN_FREE_BYTES: u64 = 100 * 1024 * 1024;

/// PATH içinde adb arar (`Get-Command adb -ErrorAction SilentlyContinue`).
pub fn find_in_path(platform: &dyn Platform) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let names = platform.executable_names("adb");
    for dir in std::env::split_paths(&path_var) {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Klasöre yazılabiliyor mu? (ek kontrol: Program Files gibi korumalı klasörler için)
pub fn is_writable_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".rku-write-test-{}", std::process::id()));
    match File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// adb'yi bulur ya da indirir. `here` = install.ps1'deki `$Here` (uygulamanın bulunduğu klasör).
pub fn locate_or_install_adb(
    ui: &Ui,
    platform: &dyn Platform,
    here: &Path,
    adb_override: Option<&Path>,
) -> Result<PathBuf> {
    // Ek: --adb ile elle verilen yol (test ve özel kurulumlar için).
    if let Some(path) = adb_override {
        if !path.is_file() {
            return fail(format!(
                "The adb given with --adb was not found: {}",
                path.display()
            ));
        }
        return Ok(path.to_path_buf());
    }

    if let Some(found) = find_in_path(platform) {
        return Ok(found);
    }

    // install.ps1: $ToolsDir = Join-Path $Here 'platform-tools'
    let local = here.join("platform-tools").join(platform.adb_file_name());
    if local.is_file() {
        return Ok(local);
    }
    // Ek: daha önce kullanıcı klasörüne indirildiyse onu kullan.
    let data_dir = platform.user_data_dir();
    if let Some(dir) = &data_dir {
        let cached = dir.join("platform-tools").join(platform.adb_file_name());
        if cached.is_file() {
            return Ok(cached);
        }
    }

    // Hedef klasör: önce uygulama klasörü (betikle aynı), yazılamıyorsa kullanıcı veri klasörü.
    let target_dir = if is_writable_dir(here) {
        here.to_path_buf()
    } else {
        match data_dir {
            Some(dir) if is_writable_dir(&dir) => {
                ui.yellow(&format!(
                    "    The app folder {} is not writable; platform-tools go to {} instead.",
                    here.display(),
                    dir.display()
                ));
                dir
            }
            _ => {
                return fail(format!(
                    "Cannot write to {} to store adb. Move this app to a folder you own (for example \
                     Downloads) or install Android platform-tools yourself and add adb to PATH.",
                    here.display()
                ));
            }
        }
    };

    let tmp = std::env::temp_dir().join("platform-tools.zip");
    for dir in [&target_dir, &std::env::temp_dir()] {
        if let Some(free) = platform.free_space(dir)
            && free < MIN_FREE_BYTES
        {
            return fail(format!(
                "Not enough free disk space in {} ({} free, at least {} needed for platform-tools).",
                dir.display(),
                human_bytes(free),
                human_bytes(MIN_FREE_BYTES)
            ));
        }
    }

    let url = platform.platform_tools_url();
    ui.say(&format!(
        "Downloading Android platform-tools from Google ({url})"
    ));
    if let Err(e) = download(ui, url, &tmp) {
        let _ = fs::remove_file(&tmp);
        return fail(format!(
            "Could not download platform-tools: {e}. Check the internet connection (or a proxy/firewall) \
             and try again, or install platform-tools yourself and add adb to PATH."
        ));
    }
    let extracted = extract(&tmp, &target_dir);
    let _ = fs::remove_file(&tmp); // install.ps1: Remove-Item $tmp
    if let Err(e) = extracted {
        return fail(format!(
            "Could not unpack platform-tools into {}: {e}",
            target_dir.display()
        ));
    }

    let adb = target_dir
        .join("platform-tools")
        .join(platform.adb_file_name());
    if !adb.is_file() {
        return fail(format!(
            "platform-tools was unpacked but {} is missing. An antivirus may have removed it; \
             allow it or install platform-tools yourself.",
            adb.display()
        ));
    }
    let _ = platform.make_executable(&adb);
    Ok(adb)
}

/// HTTPS istemcisi. Sistem sertifika deposu ve sistem proxy ortam değişkenleri kullanılır.
pub fn agent(timeout: Duration) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .user_agent(concat!("raito-kernel-uploader/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

/// `url`'yi `dest`'e indirir; `on(alınan, toplam)`. Bağlantı yarıda koptuysa hata verir.
pub fn fetch_to(url: &str, dest: &Path, on: &mut dyn FnMut(u64, Option<u64>)) -> io::Result<()> {
    let response = agent(Duration::from_secs(15 * 60))
        .get(url)
        .call()
        .map_err(|e| io::Error::other(e.to_string()))?;
    let total = response.body().content_length();
    let mut reader = response.into_body().into_reader();
    let mut file = File::create(dest)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        on(done, total);
    }
    file.flush()?;
    // Ek: bağlantı yarıda koptuysa eksik dosyayla devam etme.
    if let Some(t) = total
        && done != t
    {
        return Err(io::Error::other(format!(
            "the download ended early ({} of {})",
            human_bytes(done),
            human_bytes(t)
        )));
    }
    Ok(())
}

fn download(ui: &Ui, url: &str, dest: &Path) -> io::Result<()> {
    let mut throttle = Throttle::new();
    let mut got = 0;
    fetch_to(url, dest, &mut |done, total| {
        got = done;
        if throttle.ready() {
            match total {
                Some(t) => ui.progress_at(
                    &format!("{} / {}", human_bytes(done), human_bytes(t)),
                    done,
                    t,
                ),
                None => ui.progress(&human_bytes(done)),
            }
        }
    })?;
    ui.progress(&format!("{} downloaded", human_bytes(got)));
    Ok(())
}

/// Expand-Archive -Force karşılığı: var olan dosyaların üzerine yazar.
fn extract(zip_path: &Path, dest: &Path) -> io::Result<()> {
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| io::Error::other(e.to_string()))?;
    archive
        .extract(dest)
        .map_err(|e| io::Error::other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_dir_is_writable() {
        assert!(is_writable_dir(&std::env::temp_dir()));
    }

    #[test]
    fn extract_overwrites_existing_files() {
        let dir = std::env::temp_dir().join(format!("rku-extract-{}", std::process::id()));
        let out = dir.join("out");
        fs::create_dir_all(out.join("platform-tools")).unwrap();
        fs::write(out.join("platform-tools/adb"), b"old").unwrap();

        let zip_path = dir.join("pt.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts: zip::write::SimpleFileOptions = Default::default();
            w.start_file("platform-tools/adb", opts).unwrap();
            w.write_all(b"new").unwrap();
            w.finish().unwrap();
        }
        extract(&zip_path, &out).unwrap();
        assert_eq!(fs::read(out.join("platform-tools/adb")).unwrap(), b"new");
        fs::remove_dir_all(&dir).ok();
    }
}
