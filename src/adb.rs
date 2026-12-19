//! adb sarmalayıcısı.
//!
//! install.ps1'deki `Adb-Text` fonksiyonunun birebir karşılığı `Adb::text`: stderr atılır, stdout'un
//! satırları ayırıcısız birleştirilir (`-join ''`) ve baştaki/sondaki boşluk kırpılır. Hata (adb
//! başlatılamadı, telefon yeniden başlıyor) betiği durdurmaz; boş metin döner.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;

pub struct Adb {
    path: PathBuf,
    hide_windows: bool,
}

/// `adb devices` çıktısındaki bir satır.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEntry {
    pub serial: String,
    pub state: String,
}

impl Adb {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Adb {
            path: path.into(),
            hide_windows: false,
        }
    }

    /// Grafik arayüzde uygulamanın konsolu yoktur; Windows her adb çağrısı için yeni bir konsol penceresi
    /// açmasın diye pencere gizlenir. Diğer sistemlerde etkisi yok.
    pub fn hide_windows(mut self, hide: bool) -> Self {
        self.hide_windows = hide;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn base_command(&self) -> Command {
        #[allow(unused_mut)]
        let mut cmd = Command::new(&self.path);
        #[cfg(windows)]
        if self.hide_windows {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = self.base_command();
        cmd.args(args).stdin(Stdio::null());
        cmd
    }

    /// Ham stdout satırları (stderr atılır). Başlatılamazsa boş liste.
    pub fn lines(&self, args: &[&str]) -> Vec<String> {
        match self.command(args).stderr(Stdio::null()).output() {
            Ok(out) => String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(|l| l.trim_end_matches('\r').to_string())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// install.ps1: `function Adb-Text { ((& $adb @args 2>$null) -join '').Trim() }`
    pub fn text(&self, args: &[&str]) -> String {
        join_like_powershell(&self.lines(args))
    }

    /// install.ps1: `function Get-State { Adb-Text get-state }`
    pub fn state(&self) -> String {
        self.text(&["get-state"])
    }

    /// Çıktıyı yok sayarak çalıştırır (`$null = & $adb kill-server 2>$null`).
    pub fn quiet(&self, args: &[&str]) {
        let _ = self
            .command(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    /// Çıktısı doğrudan konsola akar (`& $adb sideload $Zip`). Çıkış kodunu döner; başlatılamazsa Err.
    pub fn run_inherit(&self, args: &[&str]) -> std::io::Result<i32> {
        let status = self
            .command(args)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()?;
        // Sinyalle ölen süreçte kod yoktur; PowerShell'de bu durum sıfırdan farklı bir koddur.
        Ok(status.code().unwrap_or(-1))
    }

    /// `adb sideload <zip>`: ilerleme doğrudan konsola akar. Yol OsStr olarak geçer (Türkçe karakterli yollar için).
    pub fn sideload(&self, zip: &Path) -> std::io::Result<i32> {
        let status = self
            .base_command()
            .arg("sideload")
            .arg(zip)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()?;
        Ok(status.code().unwrap_or(-1))
    }

    /// `sideload` gibi, ama çıktısı konsola değil `on_text`'e gider. adb ilerlemeyi `\r` ile aynı satıra
    /// yazdığı için her `\r` ya da `\n` bir metin parçasını bitirir. stdout ve stderr birlikte okunur.
    pub fn sideload_captured(&self, zip: &Path, on_text: impl FnMut(&str)) -> std::io::Result<i32> {
        self.captured(&[OsStr::new("sideload"), zip.as_os_str()], on_text)
    }

    /// Her komut için `sideload_captured` gibi: stdout ve stderr `\r`/`\n` parçaları hâlinde `on_text`'e gider.
    pub fn captured(&self, args: &[&OsStr], mut on_text: impl FnMut(&str)) -> std::io::Result<i32> {
        let mut child = self
            .base_command()
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (tx, rx) = mpsc::channel();
        if let Some(out) = child.stdout.take() {
            forward_text(out, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            forward_text(err, tx);
        }
        // İki okuyucu da bitince (adb kapanınca) kanal kapanır ve döngü sona erer.
        for text in rx {
            on_text(&text);
        }
        Ok(child.wait()?.code().unwrap_or(-1))
    }

    /// stdout ve stderr birlikte (önce stdout); çıkış kodu. adb başlatılamazsa Err.
    pub fn output(&self, args: &[&str]) -> std::io::Result<(i32, String)> {
        let out = self.command(args).output()?;
        let mut text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        let err = String::from_utf8_lossy(&out.stderr);
        if !err.trim().is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&err.replace("\r\n", "\n"));
        }
        Ok((out.status.code().unwrap_or(-1), text))
    }

    /// `adb version` ilk satırı. adb hiç çalışmıyorsa None (ek kontrol).
    pub fn version(&self) -> Option<String> {
        let out = self
            .command(&["version"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// `adb devices` listesi (ek kontrol: yetkisiz, çevrimdışı, birden fazla cihaz).
    pub fn devices(&self) -> Vec<DeviceEntry> {
        parse_devices(&self.lines(&["devices"]))
    }
}

/// Akışı ayrı bir iş parçacığında okur; boş olmayan her `\r`/`\n` parçasını kanala verir.
fn forward_text(mut from: impl Read + Send + 'static, to: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let mut pending = Vec::new();
        let mut buf = [0u8; 4096];
        let send = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes).trim().to_string();
            if !text.is_empty() {
                let _ = to.send(text);
            }
        };
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                if b == b'\r' || b == b'\n' {
                    send(&pending);
                    pending.clear();
                } else {
                    pending.push(b);
                }
            }
            // İlerleme satırı bir sonraki '\r'yi beklemeden gösterilsin.
            if pending.trim_ascii_end().ends_with(b"%)") {
                send(&pending);
                pending.clear();
            }
        }
        send(&pending);
    });
}

/// PowerShell'in `(dizi -join '').Trim()` davranışı.
pub fn join_like_powershell(lines: &[String]) -> String {
    lines.concat().trim().to_string()
}

/// `adb devices` çıktısını ayrıştırır. Başlık satırını ve daemon mesajlarını atlar.
pub fn parse_devices(lines: &[String]) -> Vec<DeviceEntry> {
    lines
        .iter()
        .filter(|l| !l.starts_with('*') && !l.starts_with("List of devices"))
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let serial = parts.next()?;
            let state = parts.collect::<Vec<_>>().join(" ");
            if state.is_empty() {
                return None;
            }
            Some(DeviceEntry {
                serial: serial.to_string(),
                state,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn join_matches_powershell() {
        assert_eq!(join_like_powershell(&v(&["  recovery  "])), "recovery");
        assert_eq!(join_like_powershell(&v(&["a", "b", " rc=0 "])), "ab rc=0");
        assert_eq!(join_like_powershell(&[]), "");
    }

    #[test]
    fn progress_is_split_on_carriage_returns() {
        let (tx, rx) = mpsc::channel();
        let out: &[u8] =
            b"\rserving: 'a.zip'  (~0%)    \rserving: 'a.zip'  (~1%)    \r\nTotal xfer: 1.00x";
        forward_text(out, tx);
        assert_eq!(
            rx.iter().collect::<Vec<_>>(),
            [
                "serving: 'a.zip'  (~0%)",
                "serving: 'a.zip'  (~1%)",
                "Total xfer: 1.00x"
            ]
        );
    }

    #[test]
    fn parses_devices() {
        let out = v(&[
            "* daemon not running; starting now at tcp:5037",
            "* daemon started successfully",
            "List of devices attached",
            "R58N123ABC\tsideload",
            "R58N456DEF\tunauthorized",
            "emulator-5554\tno permissions (user in plugdev group; see [http://developer.android.com/tools/device.html])",
            "",
        ]);
        let d = parse_devices(&out);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].state, "sideload");
        assert_eq!(d[1].state, "unauthorized");
        assert!(d[2].state.starts_with("no permissions"));
    }
}
