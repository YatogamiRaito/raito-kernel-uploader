//! Kurulumdan önce ne gerekiyor? İki ayrı soru, ikisi de telefona bir şey gönderilmeden cevaplanır:
//!
//! 1. **Stok firmware gerekli mi?** Zip modem, önyükleyici gibi firmware bölümlerini yazmaz ve yeterince yeni bir
//!    firmware ister (G780GXXU3DVK5, G781BXXU4GVK6, G7810ZCU3GVK7, G7810ZHU3GVK6, G781NKSU3FVK6). Bootloader daha eskiyse önce güncel stok kurulmalı; yeterliyse
//!    hangi ROM'dan gelinirse gelinsin stok kurmak gerekmez. Sınırlar zip'in updater-script'inden okunur ve onunla
//!    aynı biçimde karşılaştırılır (`verify_no_downgrade`).
//! 2. **Format Data gerekli mi?** Veriler yalnızca Raito ROM'un üzerine Raito ROM kurulunca korunur. UN1CA dahil başka
//!    her ROM'dan gelirken önce Format Data gerekir. Tek ek koşul: Raito'nun daha eski bir sürümü kernel güvenlik
//!    seviyesini ya da Android'i düşürüyorsa veriler yine açılmaz (keymaster eski seviyeyi reddeder).
//!
//! Kurulu ROM yalnızca çalışan Android'den okunur. Telefon recovery ya da sideload modunda bağlandıysa tahmin
//! edilmez, kullanıcıya sorulur. Bu modül telefonda hiçbir şeyi değiştirmez.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Android'de çalıştırılan okuma komutu. Çift tırnak yok: Windows'ta argüman aktarımı sade kalsın.
pub const ANDROID_PROBE: &str = "for p in ro.unica.version ro.unica.device ro.raito.thermal_profiles ro.build.version.release ro.build.version.oneui ro.build.display.id; do echo $p=$(getprop $p); done; [ -e /vendor/bin/init.raito.repair.sh ] && echo raito_file=yes; true";

/// Recovery'de (root kabuk) çalıştırılan okuma komutu: boot bölümünün başlığı, /data durumu ve root modülleri.
pub const RECOVERY_PROBE: &str = "b=/dev/block/by-name/boot; [ -e $b ] || b=/dev/block/bootdevice/by-name/boot; H=$(dd if=$b bs=64 count=1 2>/dev/null | od -An -tx1 -v 2>/dev/null | tr -d ' \\n'); case $H in '') H=$(dd if=$b bs=64 count=1 2>/dev/null | xxd -p 2>/dev/null | tr -d '\\n');; esac; echo boot=$H; if grep -q ' /data ' /proc/mounts; then if [ -e /data/system ]; then echo data=used; else echo data=empty; fi; else echo data=unmounted; fi; [ -d /data/adb/modules ] && echo modules=$(ls /data/adb/modules 2>/dev/null | wc -l); for t in magisk ksu ap; do [ -d /data/adb/$t ] && echo root=$t; done; for m in /data/adb/modules/*; do [ -d $m ] || continue; f=; [ -e $m/disable ] && f=${f}d; [ -e $m/remove ] && f=${f}r; [ -d $m/zygisk ] && f=${f}z; echo module=${m##*/}:$f; done; true";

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

/// Zip'te updater-script okunamazsa kullanılan en düşük bootloader sürümleri (README'deki değerler).
const DEFAULT_MIN_FIRMWARE: [&str; 5] = [
    "G780GXXU3DVK5",
    "G781BXXU4GVK6",
    "G7810ZCU3GVK7",
    "G7810ZHU3GVK6",
    "G781NKSU3FVK6",
];

/// Kurulacak sürüm hakkında zip'ten okunanlar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub boot: Option<BootVersion>,
    /// `post-sdk-level` (UN1CA bunu ana Android sürümüyle doldurur, ör. 17).
    pub android: Option<u32>,
    pub device: Option<String>,
    /// Her model ve bölge için istenen en düşük bootloader sürümü.
    pub min_firmware: Vec<String>,
    /// updater-script'in kabul ettiği modeller (`SM-G780G`...). Boş: zip model adı vermiyor.
    pub models: Vec<String>,
}

impl Default for ReleaseInfo {
    fn default() -> Self {
        ReleaseInfo {
            boot: None,
            android: None,
            device: None,
            min_firmware: DEFAULT_MIN_FIRMWARE.map(String::from).to_vec(),
            models: Vec::new(),
        }
    }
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

/// updater-script'teki `verify_no_downgrade(getprop("ro.boot.bootloader"), "G780GXXU3DVK5")` sınırları.
pub fn parse_min_firmware(script: &str) -> Vec<String> {
    script
        .split("verify_no_downgrade(")
        .skip(1)
        .filter_map(|rest| rest.split('"').nth(3))
        .filter(|v| is_bootloader_version(v))
        .map(String::from)
        .collect()
}

/// updater-script'in ilk denetimi: `getprop("ro.boot.em.model") == "SM-G780G" || ... || abort("E3004: ...")`.
pub fn parse_models(script: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for rest in script.split("getprop(\"ro.boot.em.model\")").skip(1) {
        let Some(name) = rest
            .trim_start()
            .strip_prefix("==")
            .and_then(|r| r.split('"').nth(1))
        else {
            continue;
        };
        if name.starts_with("SM-") && !models.iter().any(|m| m == name) {
            models.push(name.to_string());
        }
    }
    models
}

/// Zip bu modeli kendisi reddediyorsa (E3004) kabul ettiği modeller. Zip model adı vermiyorsa None: karar zip'in.
pub fn refused_model<'a>(model: &str, release: &'a ReleaseInfo) -> Option<&'a [String]> {
    (!release.models.is_empty() && !release.models.iter().any(|m| m.eq_ignore_ascii_case(model)))
        .then_some(release.models.as_slice())
}

/// Zip'teki boot.img başlığını, OTA metadata'sını ve updater-script'i okur. Okunamayan alan varsayılanında kalır.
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
    let mut text = |name: &str| {
        let mut text = String::new();
        let entry = archive.by_name(name).ok()?;
        entry.take(256 * 1024).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if let Some(metadata) = text("META-INF/com/android/metadata") {
        parse_ota_metadata(&metadata, &mut info);
    }
    if let Some(script) = text("META-INF/com/google/android/updater-script") {
        let found = parse_min_firmware(&script);
        if !found.is_empty() {
            info.min_firmware = found;
        }
        info.models = parse_models(&script);
    }
    info
}

// ---------------------------------------------------------------------------------------------
// 1. Stok firmware
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Firmware {
    /// Yeterince yeni: stok kurmak gerekmez.
    Ok { current: String },
    /// Zip bu firmware'i reddeder: önce güncel stok kurulmalı.
    TooOld { current: String, min: String },
    /// Bootloader okunamadı (sideload) ya da zip bu bölge için sınır vermiyor.
    NotChecked { current: Option<String> },
}

/// `G780GXXU3DVK5`: model (5), bölge (2), tür, geri alma sayısı, ana sürüm, yıl, ay, yapı.
fn is_bootloader_version(v: &str) -> bool {
    v.len() == 13
        && v.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// updater'daki `verify_no_downgrade` ile aynı karşılaştırma (UN1CA bootable_deprecated-ota, samsung.cpp):
/// geri alma sayısı büyükse eski sayılmaz; yoksa ana sürüm, yıl, ay ve yapı sırayla bakılır.
fn is_older(current: &str, min: &str) -> bool {
    let (c, m) = (current.as_bytes(), min.as_bytes());
    c[8] <= m[8] && c[9..13] < m[9..13]
}

pub fn check_firmware(bootloader: Option<&str>, release: &ReleaseInfo) -> Firmware {
    let current = bootloader.map(|b| b.trim().to_ascii_uppercase());
    let Some(cur) = current.as_deref().filter(|c| is_bootloader_version(c)) else {
        return Firmware::NotChecked { current };
    };
    match release.min_firmware.iter().find(|m| m[..7] == cur[..7]) {
        Some(min) if is_older(cur, min) => Firmware::TooOld {
            current: cur.into(),
            min: min.clone(),
        },
        Some(_) => Firmware::Ok {
            current: cur.into(),
        },
        None => Firmware::NotChecked { current },
    }
}

// ---------------------------------------------------------------------------------------------
// Telefon
// ---------------------------------------------------------------------------------------------

/// Telefonda kurulu ROM. Verileri yalnızca `Raito` korur; diğerleri kullanıcıya adıyla gösterilsin diye ayrıdır.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstalledRom {
    Raito {
        version: String,
    },
    Un1ca {
        version: String,
    },
    /// Stok ya da Samsung tabanlı başka bir ROM.
    OneUi {
        version: String,
    },
    Other {
        name: String,
    },
    /// Okunamadı (telefon recovery ya da sideload modunda, ya da getprop cevap vermedi).
    Unknown,
}

impl fmt::Display for InstalledRom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, detail) = match self {
            InstalledRom::Raito { version } => ("Raito ROM", version),
            InstalledRom::Un1ca { version } => ("UN1CA", version),
            InstalledRom::OneUi { version } => ("One UI", version),
            InstalledRom::Other { name } => ("another ROM", name),
            InstalledRom::Unknown => return f.write_str("unknown"),
        };
        if detail.is_empty() {
            f.write_str(name)
        } else {
            write!(f, "{name} {detail}")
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

/// 1.0.0'dan önceki Raito sürümleri adını tarihten alır: `3.2.1-2026.12.18`, `3.2.1-2026.12.09-2`. UN1CA'da commit
/// kodu durur: `3.2.1-9f8add9e`. 1.0.0 ve sonrasının adı UN1CA'nınkine benzer; onları prop ayırt eder.
fn has_release_date(version: &str) -> bool {
    let Some((_, tag)) = version.split_once('-') else {
        return false;
    };
    let date: Vec<&str> = tag.split('-').next().unwrap_or("").split('.').collect();
    date.len() == 3
        && [4, 2, 2]
            .iter()
            .zip(&date)
            .all(|(len, part)| part.len() == *len && part.bytes().all(|b| b.is_ascii_digit()))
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
    let version = get(&pairs, "ro.unica.version").to_string();
    let device = get(&pairs, "ro.unica.device");
    // Raito'ya özgü prop ve dosya 2026.12.15'ten beri var; öncekileri tarihli sürüm adı ve Android 17 ayırt eder.
    let raito = device.eq_ignore_ascii_case("r8q")
        && (!get(&pairs, "ro.raito.thermal_profiles").is_empty()
            || get(&pairs, "raito_file") == "yes"
            || (has_release_date(&version) && facts.android >= Some(17)));
    let build = get(&pairs, "ro.build.display.id").to_string();
    facts.rom = if raito {
        InstalledRom::Raito { version }
    } else if !version.is_empty() || !device.is_empty() {
        InstalledRom::Un1ca { version }
    } else if !get(&pairs, "ro.build.version.oneui").is_empty() {
        InstalledRom::OneUi { version: build }
    } else {
        InstalledRom::Other { name: build }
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
// 2. Format Data
// ---------------------------------------------------------------------------------------------

/// Kurulu ROM okunamadığında kullanıcının verdiği cevap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Raito,
    Formatted,
    OtherRom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatData {
    /// Raito ROM'un üzerine Raito ROM: uygulamalar ve veriler kalır.
    NotNeeded,
    /// /data zaten boş: temiz kurulum.
    Done,
    /// Önce Format Data yapılmalı; yapılmadan kurulursa veriler kilitli kalır.
    Required,
    /// Kurulu ROM okunamadı; kullanıcıya sorulmalı.
    Ask,
}

/// İki sorunun cevabı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub firmware: Firmware,
    pub format: FormatData,
    /// Kullanıcıya gösterilecek gerekçeler (İngilizce, kısa cümleler).
    pub reasons: Vec<String>,
    /// Sonucu değiştirmeyen uyarılar.
    pub notes: Vec<String>,
}

impl Plan {
    /// Kurulumdan önce kullanıcının yapması gereken bir şey var.
    pub fn blocked(&self) -> bool {
        matches!(self.firmware, Firmware::TooOld { .. }) || self.format == FormatData::Required
    }
}

/// Raito'dan Raito'ya geçişte verileri kilitleyecek bir düşüş varsa gerekçesi.
fn goes_back(phone: &PhoneFacts, release: &ReleaseInfo) -> Option<String> {
    if let (Some(p), Some(r)) = (phone.android, release.android)
        && p > r
    {
        return Some(format!(
            "The phone runs Android {p} and this release is Android {r}. Data of a newer Android cannot be used by an older one."
        ));
    }
    if let (Some(p), Some(r)) = (phone.boot, release.boot)
        && (p.os > r.os || p.patch > r.patch)
    {
        return Some(format!(
            "The kernel on the phone is newer ({p}) than the kernel of this release ({r}). The phone's key storage refuses to go back, so the data could not be unlocked."
        ));
    }
    None
}

/// Saf fonksiyon: birim testleri bunu doğrudan çağırır.
pub fn decide(
    phone: &PhoneFacts,
    release: &ReleaseInfo,
    firmware: Firmware,
    answer: Option<Answer>,
) -> Plan {
    let mut reasons = Vec::new();
    let mut notes = Vec::new();

    match &firmware {
        Firmware::TooOld { current, min } => reasons.push(format!(
            "The firmware on the phone ({current}) is older than this release needs ({min})."
        )),
        Firmware::NotChecked { current: Some(c) } => notes.push(format!(
            "This release states no lowest firmware version for {c}, so it was not compared."
        )),
        Firmware::NotChecked { current: None } => notes.push(
            "The firmware version cannot be read in sideload mode. The zip checks it too and stops with E3003 when it is too old.".into(),
        ),
        Firmware::Ok { .. } => {}
    }

    let is_raito = match phone.rom {
        InstalledRom::Raito { .. } => Some(true),
        InstalledRom::Unknown => answer.map(|a| a == Answer::Raito),
        _ => Some(false),
    };
    let format = if phone.data == DataState::Empty {
        reasons.push("The data partition is empty, so this is a clean install.".into());
        FormatData::Done
    } else if phone.rom == InstalledRom::Unknown && answer == Some(Answer::Formatted) {
        if phone.data == DataState::Used {
            reasons.push(
                "The data partition is not empty: it still holds the data of a system.".into(),
            );
            FormatData::Required
        } else {
            reasons.push("You already did Format Data, so this is a clean install.".into());
            FormatData::Done
        }
    } else {
        match is_raito {
            None => FormatData::Ask,
            Some(false) => {
                let from = match &phone.rom {
                    InstalledRom::Unknown => "another ROM".to_string(),
                    rom => rom.to_string(),
                };
                reasons.push(format!(
                    "The phone runs {from}. Apps and data are kept only when Raito ROM is updated; from any other ROM, UN1CA included, the data has to be formatted first."
                ));
                FormatData::Required
            }
            Some(true) => match goes_back(phone, release) {
                Some(why) => {
                    reasons.push(why);
                    FormatData::Required
                }
                None => {
                    reasons.push("Raito ROM is installed: this is an update.".into());
                    if phone.boot.is_none() || release.boot.is_none() {
                        notes.push("The kernel level could not be read, so it was not compared. Do not install an older release over a newer one.".into());
                    }
                    FormatData::NotNeeded
                }
            },
        }
    };
    // Format Data /data/adb'yi de siler; modül notları yalnızca veriler kalıyorsa anlamlı.
    if format == FormatData::NotNeeded {
        notes.extend(root_notes(phone));
    }
    Plan {
        firmware,
        format,
        reasons,
        notes,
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
    fn firmware_limits_are_read_from_the_zip_script() {
        let script = r#"is_substring("G780GXX", getprop("ro.boot.bootloader")) && verify_no_downgrade(getprop("ro.boot.bootloader"), "G780GXXU3DVK5") && abort("E3003: ...");
is_substring("G781BXX", getprop("ro.boot.bootloader")) && verify_no_downgrade(getprop("ro.boot.bootloader"), "G781BXXU4GVK6") && abort("E3003: ...");"#;
        assert_eq!(
            parse_min_firmware(script),
            ["G780GXXU3DVK5", "G781BXXU4GVK6"]
        );
        assert!(parse_min_firmware("ui_print(\"hi\");").is_empty());
    }

    #[test]
    fn models_are_read_from_the_zip_script() {
        let script = r#"getprop("ro.boot.em.model") == "SM-G780G" || getprop("ro.boot.em.model") == "SM-G781B" || abort("E3004: This package is for \"r8q\" devices; this is a \"" + getprop("ro.product.device") + "\".");"#;
        let release = ReleaseInfo {
            models: parse_models(script),
            ..Default::default()
        };
        assert_eq!(release.models, ["SM-G780G", "SM-G781B"]);
        assert_eq!(refused_model("SM-G781B", &release), None);
        assert_eq!(
            refused_model("SM-G781N", &release),
            Some(["SM-G780G".to_string(), "SM-G781B".to_string()].as_slice())
        );
        // Model adı vermeyen zip: karar zip'in kendisinde.
        assert!(
            parse_models(r#"getprop("ro.product.device") == "r8q" || abort("E3004: ...");"#)
                .is_empty()
        );
        assert_eq!(refused_model("SM-G781N", &ReleaseInfo::default()), None);
    }

    #[test]
    fn firmware_is_compared_like_the_updater_does() {
        let release = ReleaseInfo::default();
        let old = |b: &str| matches!(check_firmware(Some(b), &release), Firmware::TooOld { .. });
        let ok = |b: &str| matches!(check_firmware(Some(b), &release), Firmware::Ok { .. });
        // 4G (SM-G780G)
        assert!(ok("G780GXXU3DVK5"));
        assert!(ok("G780GXXSHEYJ1"));
        assert!(old("G780GXXU3DVK4"));
        assert!(old("G780GXXU3CVC3"));
        assert!(old("G780GXXS2BUL1"));
        // 5G (SM-G781B)
        assert!(ok("G781BXXU4GVK6"));
        assert!(ok("g781bxxu9hxa1\n"));
        assert!(old("G781BXXU4GVK5"));
        assert!(old("G781BXXU4FVC2"));
        assert!(old("G781BXXU1ATJ5"));
        // Geri alma sayısı daha büyükse updater da eski saymaz.
        assert!(ok("G780GXXU4CVK5"));
    }

    #[test]
    fn firmware_without_a_limit_is_not_guessed() {
        let release = ReleaseInfo::default();
        for b in [Some("G780GUBU3AVA1"), Some("G780G"), Some(""), None] {
            assert!(
                matches!(check_firmware(b, &release), Firmware::NotChecked { .. }),
                "{b:?}"
            );
        }
    }

    fn rom(lines: &[&str]) -> InstalledRom {
        parse_android_probe(&s(lines)).rom
    }

    #[test]
    fn every_raito_release_is_recognised() {
        for version in [
            "3.2.1-2026.12.07",
            "3.2.1-2026.12.09-2",
            "3.2.1-2026.12.13",
            "3.2.1-2026.12.18",
        ] {
            let found = rom(&[
                &format!("ro.unica.version={version}"),
                "ro.unica.device=r8q",
                "ro.raito.thermal_profiles=",
                "ro.build.version.release=17",
            ]);
            assert!(matches!(found, InstalledRom::Raito { .. }), "{version}");
        }
        // Kendi test derlemelerimizde tarih yok, Raito'ya özgü prop var.
        let test_build = rom(&[
            "ro.unica.version=3.2.1+-d5adba36-dirty",
            "ro.unica.device=r8q",
            "ro.raito.thermal_profiles=1",
            "ro.build.version.release=17",
        ]);
        assert!(matches!(test_build, InstalledRom::Raito { .. }));
    }

    #[test]
    fn a_numbered_raito_release_is_told_by_its_property_or_file() {
        for mark in ["ro.raito.thermal_profiles=1", "raito_file=yes"] {
            for version in ["1.0.0", "1.12.3", "1.0.1-3e5a7cd6"] {
                let found = rom(&[
                    &format!("ro.unica.version={version}"),
                    "ro.unica.device=r8q",
                    mark,
                    "ro.build.version.release=17",
                ]);
                match found {
                    InstalledRom::Raito { version: named, .. } => assert_eq!(named, version),
                    other => panic!("{version} ({mark}): {other:?}"),
                }
            }
        }
    }

    #[test]
    fn other_roms_are_never_raito() {
        for version in [
            "3.2.1-9f8add9e",
            "4.1.0-1a2b3c4d",
            "4.1.0",
            "4.1.0-2026.1.2",
        ] {
            let found = rom(&[
                &format!("ro.unica.version={version}"),
                "ro.unica.device=r8q",
                "ro.build.version.release=17",
            ]);
            assert!(matches!(found, InstalledRom::Un1ca { .. }), "{version}");
        }
        // Tarihli ad tek başına yetmez: eski Android ya da başka cihaz.
        let older = rom(&[
            "ro.unica.version=4.1.0-2026.11.02",
            "ro.unica.device=r8q",
            "ro.build.version.release=16",
        ]);
        assert!(matches!(older, InstalledRom::Un1ca { .. }));
        let other_device = rom(&[
            "ro.unica.version=3.2.1-2026.12.18",
            "ro.unica.device=r9q",
            "ro.build.version.release=17",
        ]);
        assert!(matches!(other_device, InstalledRom::Un1ca { .. }));
        let stock = rom(&[
            "ro.unica.version=",
            "ro.build.version.release=13",
            "ro.build.version.oneui=50101",
            "ro.build.display.id=TP1A.220624.014.G780GXXSFEYC1",
        ]);
        assert!(matches!(stock, InstalledRom::OneUi { .. }));
        let lineage = rom(&[
            "ro.build.version.release=15",
            "ro.build.display.id=lineage_r8q-userdebug",
        ]);
        assert!(matches!(lineage, InstalledRom::Other { .. }));
        assert_eq!(rom(&[]), InstalledRom::Unknown);
    }

    #[test]
    fn recovery_probe_never_names_the_rom() {
        let v = encode_os_version((16, 0, 0), (2026, 9));
        let hex: String = header(2, v).iter().map(|b| format!("{b:02x}")).collect();
        let mut facts = PhoneFacts::default();
        // Eski bir Raito kurulumundan /cache'te kalan rapor kurulu ROM'u göstermez.
        apply_recovery_probe(
            &s(&[&format!("boot={hex}"), "data=used", "raito=yes"]),
            &mut facts,
        );
        assert_eq!(facts.boot, Some(bv((16, 0, 0), (2026, 9))));
        assert_eq!(facts.data, DataState::Used);
        assert_eq!(facts.rom, InstalledRom::Unknown);
    }

    fn release() -> ReleaseInfo {
        ReleaseInfo {
            boot: Some(bv((16, 0, 0), (2026, 9))),
            android: Some(17),
            device: Some("r8q".into()),
            ..ReleaseInfo::default()
        }
    }

    fn raito() -> InstalledRom {
        InstalledRom::Raito {
            version: "3.2.1-2026.12.15".into(),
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

    fn plan(phone: &PhoneFacts, answer: Option<Answer>) -> Plan {
        let firmware = Firmware::Ok {
            current: "G780GXXSHEYJ1".into(),
        };
        decide(phone, &release(), firmware, answer)
    }

    #[test]
    fn only_raito_keeps_the_data() {
        let p = plan(&phone(raito(), 17, (2026, 9)), None);
        assert_eq!(p.format, FormatData::NotNeeded);
        assert!(!p.blocked() && p.notes.is_empty());
        for rom in [
            InstalledRom::Un1ca {
                version: "4.1.0".into(),
            },
            InstalledRom::OneUi {
                version: String::new(),
            },
            InstalledRom::Other {
                name: "lineage".into(),
            },
        ] {
            // Aynı Android ve kernel seviyesi bile yetmez; cevap da okunan ROM'u değiştirmez.
            let p = plan(&phone(rom, 17, (2026, 9)), Some(Answer::Raito));
            assert_eq!(p.format, FormatData::Required);
            assert!(p.blocked());
        }
    }

    #[test]
    fn going_back_to_an_older_raito_needs_format() {
        let newer_kernel = plan(&phone(raito(), 17, (2026, 10)), None);
        assert_eq!(newer_kernel.format, FormatData::Required);
        assert!(newer_kernel.reasons[0].contains("2026-10"));
        let newer_android = plan(&phone(raito(), 18, (2026, 9)), None);
        assert_eq!(newer_android.format, FormatData::Required);
        let answered = plan(
            &phone(InstalledRom::Unknown, 17, (2026, 10)),
            Some(Answer::Raito),
        );
        assert_eq!(answered.format, FormatData::Required);
    }

    #[test]
    fn empty_data_is_a_clean_install_from_any_rom() {
        let mut p = phone(
            InstalledRom::Un1ca {
                version: "4.1.0".into(),
            },
            16,
            (2027, 1),
        );
        p.data = DataState::Empty;
        assert_eq!(plan(&p, None).format, FormatData::Done);
        p.rom = InstalledRom::Unknown;
        assert_eq!(plan(&p, None).format, FormatData::Done);
    }

    #[test]
    fn unknown_rom_is_asked_and_the_answer_is_checked() {
        let mut p = phone(InstalledRom::Unknown, 17, (2026, 9));
        assert_eq!(plan(&p, None).format, FormatData::Ask);
        assert_eq!(plan(&p, Some(Answer::Raito)).format, FormatData::NotNeeded);
        assert_eq!(
            plan(&p, Some(Answer::OtherRom)).format,
            FormatData::Required
        );
        // "Format Data yaptım" dendi ama /data dolu: cevap yanlış.
        assert_eq!(
            plan(&p, Some(Answer::Formatted)).format,
            FormatData::Required
        );
        p.data = DataState::Unknown;
        assert_eq!(plan(&p, Some(Answer::Formatted)).format, FormatData::Done);
    }

    #[test]
    fn old_firmware_blocks_even_a_clean_install() {
        let mut p = phone(InstalledRom::Unknown, 17, (2026, 9));
        p.data = DataState::Empty;
        let firmware = check_firmware(Some("G781BXXU1ATJ5"), &release());
        let plan = decide(&p, &release(), firmware, None);
        assert!(plan.blocked());
        assert!(plan.reasons[0].contains("G781BXXU4GVK6"), "{plan:?}");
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
        let module = |id: &str, zygisk, disabled| RootModule {
            id: id.into(),
            zygisk,
            disabled,
            ..Default::default()
        };
        let mut p = phone(raito(), 17, (2026, 9));
        p.root_modules = Some(3);
        p.root_tools = vec![RootTool::Magisk, RootTool::KernelSu];
        p.modules = vec![
            module("zygisksu", true, false),
            module("off", false, true),
            module("sound", false, false),
        ];
        let notes = plan(&p, None).notes.join("\n");
        assert!(notes.contains("Magisk was installed"), "{notes}");
        assert!(notes.contains("2 root module(s) are turned on: zygisksu, sound."));
        assert!(notes.contains("Zygisk Next on Raito: zygisksu."));
        assert!(!notes.contains("off") && !notes.contains("KernelSU"));

        p.modules.clear();
        assert!(
            plan(&p, None)
                .notes
                .iter()
                .any(|n| n.contains("3 root module"))
        );
        p.data = DataState::Empty;
        assert!(plan(&p, None).notes.is_empty());
    }

    #[test]
    fn long_module_list_is_cut() {
        let names: Vec<String> = (0..10).map(|i| format!("m{i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        assert!(name_list(&refs).ends_with("m7 and 2 more"));
    }
}
