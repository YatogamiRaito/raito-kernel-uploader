//! Dirty flash (verileri silmeden üzerine kurulum) uyumluluk kontrolü.
//!
//! Başka bir ROM'dan Raito ROM'a dirty flash ancak şu koşulların hepsi tutarsa mümkündür:
//!
//! 1. Aynı telefon: SM-G780G / SM-G781B. Bunu `installer.rs` zaten denetler; ROM paketi de
//!    `ro.boot.em.model` ile kendisi denetler (s20fe-oneui9 rom patch'i, `TARGET_ASSERT_MODEL`).
//! 2. Kernel güvenlik seviyesi düşmemeli: yeni zip'teki boot.img başlığındaki `os_version` ve
//!    `os_patch_level`, telefondaki boot bölümündekine eşit ya da daha yeni olmalı. Keymaster daha yüksek
//!    bir seviye gördükten sonra düşüğünü reddeder ve /data çözülemez
//!    (s20fe-kernel build.sh:47-51, README.r8q.md:47).
//! 3. Aynı şifreleme tabanı: önceki ROM, r8q için derlenmiş UN1CA tabanlı bir ROM olmalı (aynı G780G BTU
//!    vendor'ı, aynı fstab ve vold yolu). Stok ya da başka bir ROM'dan gelince factory reset şart
//!    (s20fe-oneui9 README:170-171).
//! 4. Android sürümü yalnızca ileri gider (zip'teki META-INF/com/android/metadata `post-sdk-level`).
//! 5. Resmi destek yalnızca önceki Raito sürümlerinden (README:150-151). Başka bir UN1CA sürümünden geçiş
//!    1-4'ü sağlasa da cihazda denenmedi (uygulama imzaları: resmi UN1CA özel anahtar, Raito AOSP test
//!    anahtarı; One UI 8 -> 9 veri geçişi). Bu yüzden sonuç "bilinmiyor"dur ve Format Data önerilir.
//!
//! /data boşsa (Format Data yapılmışsa) kurulum temiz kurulumdur ve koşullara bakılmaz.
//!
//! Bu modül telefonda hiçbir şeyi değiştirmez: yalnızca `getprop`, dosya varlığı ve boot bölümünün ilk
//! 64 baytını okur.

use std::cmp::Ordering;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Android'de çalıştırılan okuma komutu. Çift tırnak yok: Windows'ta argüman aktarımı sade kalsın.
pub const ANDROID_PROBE: &str = "for p in ro.unica.version ro.unica.device ro.build.version.release ro.build.version.oneui ro.build.display.id; do echo $p=$(getprop $p); done; echo raito_props=$(getprop | grep -ci raito); for f in /vendor/bin/init.raito.repair.sh /system/bin/raito_redexopt.sh; do [ -e $f ] && echo raito_file=$f; done; true";

/// Recovery'de (root kabuk) çalıştırılan okuma komutu: boot bölümünün başlığı, /data durumu ve Raito izi.
pub const RECOVERY_PROBE: &str = "b=/dev/block/by-name/boot; [ -e $b ] || b=/dev/block/bootdevice/by-name/boot; H=$(dd if=$b bs=64 count=1 2>/dev/null | od -An -tx1 -v 2>/dev/null | tr -d ' \\n'); case $H in '') H=$(dd if=$b bs=64 count=1 2>/dev/null | xxd -p 2>/dev/null | tr -d '\\n');; esac; echo boot=$H; if grep -q ' /data ' /proc/mounts; then if [ -e /data/system ]; then echo data=used; else echo data=empty; fi; else echo data=unmounted; fi; [ -e /cache/recovery/last_raito-repair.txt ] && echo raito=yes; [ -d /data/adb/modules ] && echo modules=$(ls /data/adb/modules 2>/dev/null | wc -l); for t in magisk ksu ap; do [ -d /data/adb/$t ] && echo root=$t; done; for m in /data/adb/modules/*; do [ -d $m ] || continue; f=; [ -e $m/disable ] && f=${f}d; [ -e $m/remove ] && f=${f}r; [ -d $m/zygisk ] && f=${f}z; echo module=${m##*/}:$f; done; true";

// ---------------------------------------------------------------------------------------------
// boot.img başlığı
// ---------------------------------------------------------------------------------------------

/// boot.img başlığındaki Android sürümü (A.B.C) ve güvenlik yaması (yıl, ay).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootVersion {
    pub os: (u8, u8, u8),
    pub patch: (u16, u8),
}

impl fmt::Display for BootVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (a, b, c) = self.os;
        let (y, m) = self.patch;
        write!(f, "Android {a}.{b}.{c}, patch level {y}-{m:02}")
    }
}

/// mkbootimg'in `os_version` alanı: üst 21 bit A.B.C (7'şer bit), alt 11 bit ((yıl-2000)<<4)|ay.
pub fn decode_os_version(v: u32) -> Option<BootVersion> {
    if v == 0 {
        return None;
    }
    let os = v >> 11;
    let p = v & 0x7ff;
    let month = (p & 0xf) as u8;
    if !(1..=12).contains(&month) {
        return None;
    }
    Some(BootVersion {
        os: (
            ((os >> 14) & 0x7f) as u8,
            ((os >> 7) & 0x7f) as u8,
            (os & 0x7f) as u8,
        ),
        patch: ((p >> 4) as u16 + 2000, month),
    })
}

/// Testler ve belgeleme için ters işlem.
#[cfg(test)]
pub fn encode_os_version(os: (u8, u8, u8), patch: (u16, u8)) -> u32 {
    let osv = ((os.0 as u32) << 14) | ((os.1 as u32) << 7) | os.2 as u32;
    let p = (((patch.0 - 2000) as u32) << 4) | patch.1 as u32;
    (osv << 11) | p
}

fn le_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// boot.img başlığını okur. Başlık v0-v2'de `os_version` 44. baytta, v3/v4'te 16. baytta durur;
/// `header_version` hep 40. baytta.
pub fn parse_boot_header(bytes: &[u8]) -> Option<BootVersion> {
    if bytes.len() < 48 || &bytes[..8] != b"ANDROID!" {
        return None;
    }
    let header_version = le_u32(bytes, 40)?;
    let at = if header_version >= 3 { 16 } else { 44 };
    decode_os_version(le_u32(bytes, at)?)
}

/// `od`/`xxd` çıktısını (boşluklu ya da bitişik onaltılık) baytlara çevirir.
pub fn parse_hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map_while(|b| (b as char).to_digit(16).map(|d| d as u8))
        .collect();
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[hi, lo]| (hi << 4) | lo)
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Sürüm zip'i
// ---------------------------------------------------------------------------------------------

/// Kurulacak sürüm hakkında zip'ten okunanlar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub boot: Option<BootVersion>,
    /// `post-sdk-level` (UN1CA bunu ana Android sürümüyle doldurur, ör. 17).
    pub android: Option<u32>,
    pub device: Option<String>,
}

/// Sayının baştaki rakamları: "17", "16.0" -> 16.
fn leading_number(s: &str) -> Option<u32> {
    let digits: String = s.trim().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// META-INF/com/android/metadata (anahtar=değer satırları).
pub fn parse_ota_metadata(text: &str, info: &mut ReleaseInfo) {
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "post-sdk-level" => info.android = leading_number(v),
            "pre-device" if !v.trim().is_empty() => info.device = Some(v.trim().to_string()),
            _ => {}
        }
    }
}

/// Zip'in kökündeki boot.img'nin başlığını ve OTA metadata'sını okur. Okunamayan alan `None` kalır.
pub fn read_release_info(zip: &Path) -> ReleaseInfo {
    let mut info = ReleaseInfo::default();
    let Ok(file) = File::open(zip) else {
        return info;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return info;
    };
    if let Ok(entry) = archive.by_name("boot.img") {
        let mut head = Vec::with_capacity(64);
        if entry.take(64).read_to_end(&mut head).is_ok() {
            info.boot = parse_boot_header(&head);
        }
    }
    if let Ok(entry) = archive.by_name("META-INF/com/android/metadata") {
        let mut text = String::new();
        if entry.take(64 * 1024).read_to_string(&mut text).is_ok() {
            parse_ota_metadata(&text, &mut info);
        }
    }
    info
}

// ---------------------------------------------------------------------------------------------
// Telefon
// ---------------------------------------------------------------------------------------------

/// Telefonda kurulu ROM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstalledRom {
    /// Raito ROM (Raito'ya özgü bir prop ya da dosya bulundu).
    Raito,
    /// Raito izi olmayan, r8q için derlenmiş UN1CA tabanlı ROM.
    Un1ca { version: String },
    /// UN1CA tabanlı ama başka bir cihaz için derlenmiş.
    Un1caOtherDevice { device: String },
    /// UN1CA izi olmayan One UI (stok ya da Samsung tabanlı başka bir ROM).
    OneUi { version: String },
    /// One UI de UN1CA da değil (AOSP tabanlı ROM vb.).
    Other { name: String },
    /// Okunamadı (telefon recovery ya da sideload modunda, ya da getprop cevap vermedi).
    Unknown,
}

impl fmt::Display for InstalledRom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstalledRom::Raito => write!(f, "Raito ROM"),
            InstalledRom::Un1ca { version } => write!(f, "UN1CA {version}"),
            InstalledRom::Un1caOtherDevice { device } => {
                write!(f, "a UN1CA build for another device ({device})")
            }
            InstalledRom::OneUi { version } if version.is_empty() => write!(f, "One UI"),
            InstalledRom::OneUi { version } => write!(f, "One UI ({version})"),
            InstalledRom::Other { name } if name.is_empty() => write!(f, "another ROM"),
            InstalledRom::Other { name } => write!(f, "another ROM ({name})"),
            InstalledRom::Unknown => write!(f, "unknown"),
        }
    }
}

/// /data bölümünün durumu (yalnızca recovery'de okunabilir).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataState {
    Used,
    Empty,
    Unknown,
}

/// Telefondan okunanlar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneFacts {
    pub rom: InstalledRom,
    /// Kurulu ROM'un ana Android sürümü (ro.build.version.release).
    pub android: Option<u32>,
    pub boot: Option<BootVersion>,
    pub data: DataState,
    /// /data/adb/modules altındaki root modülü sayısı (okunabildiyse).
    pub root_modules: Option<u32>,
    /// /data/adb altında klasörü bulunan root araçları.
    pub root_tools: Vec<RootTool>,
    /// /data/adb/modules altındaki modüller.
    pub modules: Vec<RootModule>,
}

/// /data/adb altındaki klasöründen tanınan root aracı. Klasör, aracın kurulduğunu kesin
/// gösterir; araç kaldırıldıktan sonra da kalabilir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootTool {
    /// /data/adb/magisk
    Magisk,
    /// /data/adb/ksu (KernelSU ve çatalları; Raito'nun BakaSU'su dahil)
    KernelSu,
    /// /data/adb/ap
    APatch,
}

impl fmt::Display for RootTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RootTool::Magisk => "Magisk",
            RootTool::KernelSu => "KernelSU",
            RootTool::APatch => "APatch",
        })
    }
}

/// /data/adb/modules/<id>. Bayraklar, Magisk, KernelSU ve APatch'te aynı anlamdaki dosyalardır.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootModule {
    pub id: String,
    /// `disable` dosyası var: modül kapalı.
    pub disabled: bool,
    /// `remove` dosyası var: bir sonraki açılışta silinecek.
    pub removing: bool,
    /// `zygisk/` klasörü var: Zygisk gerekir.
    pub zygisk: bool,
}

impl RootModule {
    fn active(&self) -> bool {
        !self.disabled && !self.removing
    }
}

impl Default for PhoneFacts {
    fn default() -> Self {
        PhoneFacts {
            rom: InstalledRom::Unknown,
            android: None,
            boot: None,
            data: DataState::Unknown,
            root_modules: None,
            root_tools: Vec::new(),
            modules: Vec::new(),
        }
    }
}

fn kv(lines: &[String]) -> Vec<(String, String)> {
    lines
        .iter()
        .filter_map(|l| {
            let (k, v) = l.trim().split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

fn get<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

/// `ANDROID_PROBE` çıktısından kurulu ROM'u ve Android sürümünü çıkarır.
pub fn parse_android_probe(lines: &[String]) -> PhoneFacts {
    let pairs = kv(lines);
    let mut facts = PhoneFacts::default();
    let release = get(&pairs, "ro.build.version.release");
    facts.android = leading_number(release);
    if release.is_empty() {
        // getprop hiç cevap vermediyse hiçbir şey bilinmiyor.
        return facts;
    }
    let raito = get(&pairs, "raito_props")
        .parse::<u32>()
        .is_ok_and(|n| n > 0)
        || pairs
            .iter()
            .any(|(k, v)| k == "raito_file" && !v.is_empty());
    let unica_version = get(&pairs, "ro.unica.version");
    let unica_device = get(&pairs, "ro.unica.device");
    facts.rom = if raito {
        InstalledRom::Raito
    } else if !unica_version.is_empty() || !unica_device.is_empty() {
        if !unica_device.is_empty() && !unica_device.eq_ignore_ascii_case("r8q") {
            InstalledRom::Un1caOtherDevice {
                device: unica_device.to_string(),
            }
        } else {
            InstalledRom::Un1ca {
                version: unica_version.to_string(),
            }
        }
    } else if !get(&pairs, "ro.build.version.oneui").is_empty() {
        InstalledRom::OneUi {
            version: get(&pairs, "ro.build.display.id").to_string(),
        }
    } else {
        InstalledRom::Other {
            name: get(&pairs, "ro.build.display.id").to_string(),
        }
    };
    facts
}

/// `RECOVERY_PROBE` çıktısını, Android'de okunmuş bilgilerin (varsa) üzerine ekler.
pub fn apply_recovery_probe(lines: &[String], facts: &mut PhoneFacts) {
    let pairs = kv(lines);
    facts.boot = parse_boot_header(&parse_hex(get(&pairs, "boot")));
    facts.data = match get(&pairs, "data") {
        "used" => DataState::Used,
        "empty" => DataState::Empty,
        _ => DataState::Unknown,
    };
    if facts.rom == InstalledRom::Unknown && get(&pairs, "raito") == "yes" {
        facts.rom = InstalledRom::Raito;
    }
    facts.root_modules = get(&pairs, "modules").parse().ok();
    facts.root_tools = pairs
        .iter()
        .filter(|(k, _)| k == "root")
        .filter_map(|(_, v)| match v.as_str() {
            "magisk" => Some(RootTool::Magisk),
            "ksu" => Some(RootTool::KernelSu),
            "ap" => Some(RootTool::APatch),
            _ => None,
        })
        .collect();
    facts.modules = pairs
        .iter()
        .filter(|(k, _)| k == "module")
        .filter_map(|(_, v)| {
            let (id, flags) = v.rsplit_once(':')?;
            (!id.is_empty()).then(|| RootModule {
                id: id.to_string(),
                disabled: flags.contains('d'),
                removing: flags.contains('r'),
                zygisk: flags.contains('z'),
            })
        })
        .collect();
}

fn name_list(names: &[&str]) -> String {
    const MAX: usize = 8;
    let mut out = names
        .iter()
        .take(MAX)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > MAX {
        out.push_str(&format!(" and {} more", names.len() - MAX));
    }
    out
}

/// Root araçları ve modüller için notlar. Karar vermez: bir modülün açılışı bozup
/// bozmayacağı önceden bilinemez, yalnızca ne olduğu ve kurtarma yolu kesin.
fn root_notes(phone: &PhoneFacts) -> Vec<String> {
    let mut notes = Vec::new();
    for tool in &phone.root_tools {
        if *tool != RootTool::KernelSu {
            notes.push(format!(
                "{tool} was installed on this phone. It will not run on Raito, because the Raito kernel replaces it and has its own root (BakaSU). Its files in /data/adb stay."
            ));
        }
    }
    let active: Vec<&RootModule> = phone.modules.iter().filter(|m| m.active()).collect();
    let rescue = "If the phone does not start, press Volume Down a few times while the Samsung logo is shown: modules are disabled for that boot.";
    if !active.is_empty() {
        let names: Vec<&str> = active.iter().map(|m| m.id.as_str()).collect();
        notes.push(format!(
            "{} root module(s) are turned on: {}. They stay in /data/adb/modules and may start with BakaSU on Raito. {rescue}",
            active.len(),
            name_list(&names)
        ));
        let zygisk: Vec<&str> = active
            .iter()
            .filter(|m| m.zygisk)
            .map(|m| m.id.as_str())
            .collect();
        if !zygisk.is_empty() {
            notes.push(format!(
                "Zygisk module(s) need Zygisk Next on Raito: {}.",
                name_list(&zygisk)
            ));
        }
    } else if phone.modules.is_empty()
        && let Some(n) = phone.root_modules.filter(|n| *n > 0)
    {
        notes.push(format!(
            "{n} root module(s) from the installed ROM are in /data/adb/modules. {rescue}"
        ));
    }
    notes
}

// ---------------------------------------------------------------------------------------------
// Karar
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Dirty flash destekleniyor (ya da /data boş, temiz kurulum).
    Supported,
    /// Dirty flash yapılırsa veriler açılmaz: önce Format Data gerekir.
    FormatRequired,
    /// Karar verilemedi ya da denenmemiş bir geçiş: Format Data önerilir.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub outcome: Outcome,
    /// Kullanıcıya gösterilecek gerekçeler (İngilizce, kısa cümleler).
    pub reasons: Vec<String>,
    /// Sonucu değiştirmeyen uyarılar.
    pub notes: Vec<String>,
}

fn cmp_patch(a: (u16, u8), b: (u16, u8)) -> Ordering {
    a.cmp(&b)
}

/// Koşul 2: telefondaki kernel seviyesi yeni sürümünkinden yüksekse dirty flash olmaz.
/// `Some(true)`: sorun yok, `Some(false)`: seviye düşüyor, `None`: karşılaştırılamadı.
fn kernel_level_ok(
    phone: Option<BootVersion>,
    release: Option<BootVersion>,
    why: &mut Vec<String>,
) -> Option<bool> {
    let (Some(p), Some(r)) = (phone, release) else {
        return None;
    };
    if p.os > r.os {
        why.push(format!(
            "The kernel on the phone reports Android {}.{}.{}, the release's kernel {}.{}.{}. Keymaster refuses an older version, so the data could not be unlocked.",
            p.os.0, p.os.1, p.os.2, r.os.0, r.os.1, r.os.2
        ));
        return Some(false);
    }
    if cmp_patch(p.patch, r.patch) == Ordering::Greater {
        why.push(format!(
            "The kernel on the phone has security patch level {}-{:02}, the release's kernel {}-{:02}. Keymaster refuses an older level, so the data could not be unlocked.",
            p.patch.0, p.patch.1, r.patch.0, r.patch.1
        ));
        return Some(false);
    }
    Some(true)
}

/// Tüm koşulları uygular. Saf fonksiyon: birim testleri bunu doğrudan çağırır.
pub fn decide(phone: &PhoneFacts, release: &ReleaseInfo) -> Verdict {
    let mut reasons = Vec::new();
    let mut notes = Vec::new();

    notes.extend(root_notes(phone));

    // /data boşsa geri getirilecek veri yok: her ROM'dan temiz kurulum.
    if phone.data == DataState::Empty {
        reasons.push("The data partition is empty (formatted), so this is a clean install.".into());
        return Verdict {
            outcome: Outcome::Supported,
            reasons,
            notes,
        };
    }

    // Koşul 3: şifreleme tabanı.
    let from = phone.rom.to_string();
    match &phone.rom {
        InstalledRom::OneUi { .. }
        | InstalledRom::Other { .. }
        | InstalledRom::Un1caOtherDevice { .. } => {
            reasons.push(format!(
                "The phone runs {from}. Raito ROM keeps the data only when it is installed over Raito ROM or a UN1CA build for the S20 FE; from any other ROM the data cannot be unlocked."
            ));
            if matches!(phone.rom, InstalledRom::OneUi { .. }) {
                reasons.push("Coming from stock One UI, follow the first install steps in the Raito ROM README (recovery and vbmeta first).".into());
            }
            return Verdict {
                outcome: Outcome::FormatRequired,
                reasons,
                notes,
            };
        }
        _ => {}
    }

    // Koşul 4: Android sürümü geri gidemez.
    if let (Some(p), Some(r)) = (phone.android, release.android)
        && p > r
    {
        reasons.push(format!(
            "The phone runs Android {p} and this release is Android {r}. Data from a newer Android version cannot be used by an older one."
        ));
        return Verdict {
            outcome: Outcome::FormatRequired,
            reasons,
            notes,
        };
    }

    // Koşul 2: kernel güvenlik seviyesi.
    let kernel = kernel_level_ok(phone.boot, release.boot, &mut reasons);
    if kernel == Some(false) {
        return Verdict {
            outcome: Outcome::FormatRequired,
            reasons,
            notes,
        };
    }
    if kernel.is_none() {
        let missing = match (phone.boot, release.boot) {
            (None, None) => "the phone's kernel and the release's kernel",
            (None, Some(_)) => "the phone's kernel",
            _ => "the release's kernel",
        };
        notes.push(format!(
            "The security patch level of {missing} could not be read, so it was not compared."
        ));
    } else if let (Some(p), Some(r)) = (phone.boot, release.boot)
        && (p.os, p.patch) != (r.os, r.patch)
    {
        notes.push(format!(
            "After this install the phone cannot go back to its current kernel ({}) without Format Data.",
            p
        ));
    }

    // Koşul 5: resmi destek.
    match &phone.rom {
        InstalledRom::Raito if kernel == Some(true) => {
            reasons.push("Raito ROM is installed and the kernel level does not go down: updating keeps the data.".into());
            Verdict {
                outcome: Outcome::Supported,
                reasons,
                notes,
            }
        }
        InstalledRom::Raito => {
            reasons.push(
                "Raito ROM is installed: updating from an earlier release keeps the data.".into(),
            );
            Verdict {
                outcome: Outcome::Supported,
                reasons,
                notes,
            }
        }
        InstalledRom::Un1ca { .. } => {
            reasons.push(format!(
                "The phone runs {from}, the base of Raito ROM{}. Installing over it has not been tested, so Format Data is recommended.",
                if kernel == Some(true) { ", and the kernel level does not go down" } else { "" }
            ));
            Verdict {
                outcome: Outcome::Unknown,
                reasons,
                notes,
            }
        }
        _ => {
            reasons.push(
                "The installed ROM could not be identified (the phone did not start in Android). Data is kept only when the phone already runs Raito ROM; coming from any other ROM, Format Data first.".into(),
            );
            Verdict {
                outcome: Outcome::Unknown,
                reasons,
                notes,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    fn bv(os: (u8, u8, u8), patch: (u16, u8)) -> BootVersion {
        BootVersion { os, patch }
    }

    fn header(version: u32, os_version: u32) -> Vec<u8> {
        let mut h = vec![0u8; 64];
        h[..8].copy_from_slice(b"ANDROID!");
        h[40..44].copy_from_slice(&version.to_le_bytes());
        let at = if version >= 3 { 16 } else { 44 };
        h[at..at + 4].copy_from_slice(&os_version.to_le_bytes());
        h
    }

    #[test]
    fn os_version_round_trip() {
        let v = encode_os_version((16, 0, 0), (2026, 9));
        assert_eq!(decode_os_version(v), Some(bv((16, 0, 0), (2026, 9))));
        assert_eq!(decode_os_version(0), None);
        // ay 0 geçersiz
        assert_eq!(decode_os_version(16 << 25), None);
    }

    #[test]
    fn boot_header_v2_and_v4() {
        let v = encode_os_version((16, 0, 0), (2026, 10));
        assert_eq!(
            parse_boot_header(&header(2, v)),
            Some(bv((16, 0, 0), (2026, 10)))
        );
        assert_eq!(
            parse_boot_header(&header(4, v)),
            Some(bv((16, 0, 0), (2026, 10)))
        );
        assert_eq!(parse_boot_header(b"not a boot image"), None);
        assert_eq!(parse_boot_header(&header(2, v)[..40]), None);
    }

    #[test]
    fn hex_from_od_and_xxd() {
        assert_eq!(parse_hex("41 4e 44\n52"), vec![0x41, 0x4e, 0x44, 0x52]);
        assert_eq!(parse_hex("414e4452"), b"ANDR".to_vec());
        assert_eq!(parse_hex(""), Vec::<u8>::new());
        assert_eq!(parse_hex("41zz"), vec![0x41]);
    }

    #[test]
    fn ota_metadata_parsed() {
        let mut info = ReleaseInfo::default();
        parse_ota_metadata(
            "ota-type=BLOCK\npost-sdk-level=17\npre-device=r8q\npost-security-patch-level=2026-10-05\n",
            &mut info,
        );
        assert_eq!(info.android, Some(17));
        assert_eq!(info.device.as_deref(), Some("r8q"));
    }

    #[test]
    fn android_probe_identifies_roms() {
        let raito = parse_android_probe(&s(&[
            "ro.unica.version=3.2.1-raito",
            "ro.unica.device=r8q",
            "ro.build.version.release=17",
            "raito_props=1",
        ]));
        assert_eq!(raito.rom, InstalledRom::Raito);
        assert_eq!(raito.android, Some(17));

        let raito_file = parse_android_probe(&s(&[
            "ro.unica.version=3.2.1-abc",
            "ro.build.version.release=17",
            "raito_props=0",
            "raito_file=/vendor/bin/init.raito.repair.sh",
        ]));
        assert_eq!(raito_file.rom, InstalledRom::Raito);

        let unica = parse_android_probe(&s(&[
            "ro.unica.version=3.2.1-9f8add9e",
            "ro.unica.device=r8q",
            "ro.build.version.release=16",
            "ro.build.version.oneui=80000",
            "raito_props=0",
        ]));
        assert_eq!(
            unica.rom,
            InstalledRom::Un1ca {
                version: "3.2.1-9f8add9e".into()
            }
        );

        let other_device = parse_android_probe(&s(&[
            "ro.unica.version=3.2.1-9f8add9e",
            "ro.unica.device=r9q",
            "ro.build.version.release=16",
        ]));
        assert!(matches!(
            other_device.rom,
            InstalledRom::Un1caOtherDevice { .. }
        ));

        let stock = parse_android_probe(&s(&[
            "ro.unica.version=",
            "ro.build.version.release=13",
            "ro.build.version.oneui=50101",
            "ro.build.display.id=TP1A.220624.014.G780GXXSFEYC1",
            "raito_props=0",
        ]));
        assert!(matches!(stock.rom, InstalledRom::OneUi { .. }));

        let lineage = parse_android_probe(&s(&[
            "ro.build.version.release=15",
            "ro.build.display.id=lineage_r8q-userdebug",
        ]));
        assert!(matches!(lineage.rom, InstalledRom::Other { .. }));

        assert_eq!(parse_android_probe(&[]).rom, InstalledRom::Unknown);
    }

    #[test]
    fn recovery_probe_parsed() {
        let v = encode_os_version((16, 0, 0), (2026, 9));
        let hex: String = header(2, v).iter().map(|b| format!("{b:02x}")).collect();
        let mut facts = PhoneFacts::default();
        apply_recovery_probe(
            &s(&[
                &format!("boot={hex}"),
                "data=used",
                "raito=yes",
                "modules=2",
            ]),
            &mut facts,
        );
        assert_eq!(facts.boot, Some(bv((16, 0, 0), (2026, 9))));
        assert_eq!(facts.data, DataState::Used);
        assert_eq!(facts.rom, InstalledRom::Raito);
        assert_eq!(facts.root_modules, Some(2));

        // Android'de UN1CA görüldüyse recovery'deki eski Raito raporu bunu değiştirmez.
        let mut un1ca = PhoneFacts {
            rom: InstalledRom::Un1ca {
                version: "3.2.1".into(),
            },
            ..PhoneFacts::default()
        };
        apply_recovery_probe(&s(&["boot=", "data=unmounted", "raito=yes"]), &mut un1ca);
        assert!(matches!(un1ca.rom, InstalledRom::Un1ca { .. }));
        assert_eq!(un1ca.boot, None);
        assert_eq!(un1ca.data, DataState::Unknown);
    }

    fn release(patch: (u16, u8)) -> ReleaseInfo {
        ReleaseInfo {
            boot: Some(bv((16, 0, 0), patch)),
            android: Some(17),
            device: Some("r8q".into()),
        }
    }

    fn phone(rom: InstalledRom, android: u32, patch: (u16, u8)) -> PhoneFacts {
        PhoneFacts {
            rom,
            android: Some(android),
            boot: Some(bv((16, 0, 0), patch)),
            data: DataState::Used,
            ..PhoneFacts::default()
        }
    }

    #[test]
    fn raito_update_is_supported() {
        let v = decide(
            &phone(InstalledRom::Raito, 17, (2026, 9)),
            &release((2026, 9)),
        );
        assert_eq!(v.outcome, Outcome::Supported);
        assert!(v.notes.is_empty());
    }

    #[test]
    fn raito_with_newer_kernel_needs_format() {
        // Kullanıcı daha yeni seviyeli başka bir kernel kurmuş: Raito'nun kernel'i seviyeyi düşürür.
        let v = decide(
            &phone(InstalledRom::Raito, 17, (2026, 10)),
            &release((2026, 9)),
        );
        assert_eq!(v.outcome, Outcome::FormatRequired);
        assert!(v.reasons[0].contains("2026-10"), "{:?}", v.reasons);
    }

    #[test]
    fn un1ca_321_same_level_is_untested() {
        let v = decide(
            &phone(
                InstalledRom::Un1ca {
                    version: "3.2.1-9f8add9e".into(),
                },
                16,
                (2026, 9),
            ),
            &release((2026, 9)),
        );
        assert_eq!(v.outcome, Outcome::Unknown);
        assert!(v.reasons[0].contains("not been tested"), "{:?}", v.reasons);
    }

    #[test]
    fn un1ca_with_october_kernel_needs_format() {
        let v = decide(
            &phone(
                InstalledRom::Un1ca {
                    version: "3.2.1-9f8add9e".into(),
                },
                16,
                (2026, 10),
            ),
            &release((2026, 9)),
        );
        assert_eq!(v.outcome, Outcome::FormatRequired);
    }

    #[test]
    fn newer_android_needs_format() {
        let v = decide(
            &phone(
                InstalledRom::Un1ca {
                    version: "6.0.0".into(),
                },
                18,
                (2026, 9),
            ),
            &release((2026, 9)),
        );
        assert_eq!(v.outcome, Outcome::FormatRequired);
    }

    #[test]
    fn stock_and_other_roms_need_format() {
        for rom in [
            InstalledRom::OneUi {
                version: "G780GXXSFEYC1".into(),
            },
            InstalledRom::Other {
                name: "lineage".into(),
            },
            InstalledRom::Un1caOtherDevice {
                device: "r9q".into(),
            },
        ] {
            let v = decide(&phone(rom, 13, (2025, 3)), &release((2026, 9)));
            assert_eq!(v.outcome, Outcome::FormatRequired);
        }
    }

    #[test]
    fn empty_data_is_a_clean_install() {
        let mut p = phone(
            InstalledRom::OneUi {
                version: String::new(),
            },
            13,
            (2027, 1),
        );
        p.data = DataState::Empty;
        assert_eq!(decide(&p, &release((2026, 9))).outcome, Outcome::Supported);
    }

    #[test]
    fn unknown_rom_is_unknown_unless_kernel_goes_down() {
        let mut p = phone(InstalledRom::Unknown, 0, (2026, 9));
        p.android = None;
        assert_eq!(decide(&p, &release((2026, 9))).outcome, Outcome::Unknown);
        p.boot = Some(bv((16, 0, 0), (2026, 11)));
        assert_eq!(
            decide(&p, &release((2026, 9))).outcome,
            Outcome::FormatRequired
        );
    }

    #[test]
    fn missing_levels_are_noted() {
        let mut p = phone(InstalledRom::Raito, 17, (2026, 9));
        p.boot = None;
        let v = decide(&p, &release((2026, 9)));
        assert_eq!(v.outcome, Outcome::Supported);
        assert!(v.notes.iter().any(|n| n.contains("could not be read")));
    }

    #[test]
    fn newer_release_level_is_noted() {
        let v = decide(
            &phone(InstalledRom::Raito, 17, (2026, 9)),
            &release((2026, 12)),
        );
        assert_eq!(v.outcome, Outcome::Supported);
        assert!(v.notes.iter().any(|n| n.contains("cannot go back")));
    }

    #[test]
    fn root_modules_are_noted() {
        let mut p = phone(InstalledRom::Raito, 17, (2026, 9));
        p.root_modules = Some(3);
        let v = decide(&p, &release((2026, 9)));
        assert!(v.notes.iter().any(|n| n.contains("3 root module")));
    }

    #[test]
    fn root_tools_and_modules_parsed() {
        let mut facts = PhoneFacts::default();
        apply_recovery_probe(
            &s(&[
                "data=used",
                "modules=4",
                "root=magisk",
                "root=ksu",
                "module=zygisksu:z",
                "module=playintegrityfix:zd",
                "module=old_mod:r",
                "module=sound:",
            ]),
            &mut facts,
        );
        assert_eq!(facts.root_tools, vec![RootTool::Magisk, RootTool::KernelSu]);
        assert_eq!(facts.modules.len(), 4);
        assert!(facts.modules[0].zygisk && facts.modules[0].active());
        assert!(facts.modules[1].disabled && !facts.modules[1].active());
        assert!(facts.modules[2].removing);
        assert_eq!(facts.modules[3].id, "sound");
    }

    #[test]
    fn root_notes_name_active_modules_and_foreign_root() {
        let mut p = phone(
            InstalledRom::Un1ca {
                version: "3.2.1".into(),
            },
            17,
            (2026, 9),
        );
        p.root_modules = Some(3);
        p.root_tools = vec![RootTool::Magisk];
        p.modules = vec![
            RootModule {
                id: "zygisksu".into(),
                zygisk: true,
                ..Default::default()
            },
            RootModule {
                id: "off".into(),
                disabled: true,
                ..Default::default()
            },
            RootModule {
                id: "sound".into(),
                ..Default::default()
            },
        ];
        let v = decide(&p, &release((2026, 9)));
        assert!(
            v.notes
                .iter()
                .any(|n| n.starts_with("Magisk was installed"))
        );
        assert!(
            v.notes
                .iter()
                .any(|n| n.contains("2 root module(s) are turned on: zygisksu, sound."))
        );
        assert!(
            v.notes
                .iter()
                .any(|n| n.contains("Zygisk Next on Raito: zygisksu."))
        );
        assert!(!v.notes.iter().any(|n| n.contains("off")));
    }

    #[test]
    fn only_disabled_modules_give_no_module_note() {
        let mut p = phone(InstalledRom::Raito, 17, (2026, 9));
        p.root_modules = Some(1);
        p.root_tools = vec![RootTool::KernelSu];
        p.modules = vec![RootModule {
            id: "a".into(),
            disabled: true,
            ..Default::default()
        }];
        let v = decide(&p, &release((2026, 9)));
        assert!(
            !v.notes
                .iter()
                .any(|n| n.contains("module") || n.contains("KernelSU"))
        );
    }

    #[test]
    fn long_module_list_is_cut() {
        let names: Vec<String> = (0..10).map(|i| format!("m{i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        assert!(name_list(&refs).ends_with("m7 and 2 more"));
    }
}
