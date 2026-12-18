//! adb sarmalayıcısı.
//!
//! install.ps1'deki `Adb-Text` fonksiyonunun birebir karşılığı `Adb::text`: stderr atılır, stdout'un
//! satırları ayırıcısız birleştirilir (`-join ''`) ve baştaki/sondaki boşluk kırpılır. Hata (adb
//! başlatılamadı, telefon yeniden başlıyor) betiği durdurmaz; boş metin döner.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub struct Adb {
    path: PathBuf,
}

/// `adb devices` çıktısındaki bir satır.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEntry {
    pub serial: String,
    pub state: String,
}

impl Adb {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Adb { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.path);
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
        let status = Command::new(&self.path)
            .arg("sideload")
            .arg(zip)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()?;
        Ok(status.code().unwrap_or(-1))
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
