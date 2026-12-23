//! Telefonun durumu: ne olduğu, üzerinde ne kurulu, sağlıklı görünüp görünmediği ve kurulumda yanlış bir adım
//! atılıp atılmadığı. Hepsi çalışan Android'den, tek bir `adb shell` çağrısıyla okunur; telefonda hiçbir şey
//! değişmez. `/proc/reset_*` gibi okununca kaydı tüketen dosyalara dokunulmaz.
//!
//! Yanlış kurulum adımının izleri (ROM'un kendi framework'ünden doğrulandı, services.jar 2026.12.18):
//! - PackageManagerService, sistem değişince açılışta `Upgrading from <eski> (<eski Build.FINGERPRINT>) to ...`
//!   yazar. Format Data'dan sonraki ilk açılışta eski değer `null`dır. Günlük yeniden başlatmada silinir.
//! - `dumpsys user` kullanıcının oluşturulma zamanını yazar (`Created: +2d3h ago`); bu zaman Format Data ile
//!   sıfırlanır. İlk Raito sürümünden (2026-12-07) eski veri, başka bir sistemde oluşturulmuştur.

use crate::requirements::{self, Firmware, InstalledRom, ReleaseInfo};
use crate::ui::{Ui, human_bytes};
use std::collections::HashMap;

/// Çalışan Android'de okunan her şey. Çift tırnak yok: Windows'ta argüman aktarımı sade kalsın.
pub const STATUS_PROBE: &str = "echo ==props; getprop; echo ==kernel; uname -r; echo ==uptime; cat /proc/uptime; echo ==setup; settings get secure user_setup_complete; echo ==df; df -k /data; echo ==battery; dumpsys battery; echo ==users; dumpsys user | grep -m2 -e UserInfo -e Created:; echo ==app; dumpsys package io.github.yatogamiraito.s20feupdates | grep -m1 versionName; echo ==upgrade; logcat -d -b system,main -s PackageManager | grep -m4 -e 'Upgrading from' -e 'fingerprint changed from'; echo ==crash; logcat -d -b crash | grep -e 'Process: ' -e '>>> '; echo ==now; date +%s; echo ==boot; date -d @$(( $(date +%s) - $(cut -d. -f1 /proc/uptime) )) '+%Y-%m-%d %H:%M:%S'; echo ==anr; logcat -d -b events | grep -e ' am_anr' -e ' watchdog:' | tail -n 40; echo ==dropbox; dumpsys dropbox | grep -E '^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9:]{8} '; echo ==mem; grep -e MemTotal -e MemAvailable /proc/meminfo; true";

/// İlk Raito ROM sürümünün yayın zamanı (v2026.12.07, 2026-12-07 20:33:36 UTC).
const FIRST_RAITO_RELEASE: i64 = 1_796_675_616;

/// Raito'nun kernel'leri 4.19.325 tabanlıdır; daha eskisi başka bir kernel demektir.
const RAITO_KERNEL_BASE: (u32, u32, u32) = (4, 19, 325);

/// Çökmesi kurulumu ya da telefon olarak kullanımı doğrudan bozan süreçler.
const CORE_PROCESSES: [&str; 8] = [
    "system_server",
    "com.android.phone",
    "com.android.systemui",
    "com.samsung.android.dialer",
    "com.samsung.android.incallui",
    "com.sec.android.app.SecSetupWizard",
    "com.google.android.setupwizard",
    "com.sec.android.app.launcher",
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Battery {
    pub level: Option<u8>,
    /// BatteryManager.BATTERY_HEALTH_*: 2 iyi, 3 aşırı ısınmış, 4 ölü, 5 aşırı gerilim, 6 bilinmeyen arıza, 7 soğuk.
    pub health: Option<u8>,
    pub temperature_c: Option<f32>,
}

/// `STATUS_PROBE` çıktısından okunanlar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub props: HashMap<String, String>,
    pub kernel: String,
    pub uptime_secs: Option<u64>,
    pub setup_complete: Option<bool>,
    /// /data: toplam ve boş (bayt).
    pub storage: Option<(u64, u64)>,
    pub battery: Battery,
    /// Kullanıcının (yani /data'nın) oluşturulma zamanı, Unix saniyesi.
    pub data_created: Option<i64>,
    pub app_version: Option<String>,
    /// Açılış günlüğündeki "Upgrading from" satırının eski sistemi; `Some("null")` temiz ilk açılış.
    pub previous_system: Option<String>,
    /// Bu açılıştan beri çöken süreçler ve kaç kez.
    pub crashes: Vec<(String, u32)>,
    /// Cevap vermeyen uygulamalar (events `am_anr`): paket ve neden.
    pub anrs: Vec<(String, String)>,
    /// Android'in watchdog'unun system_server'ı takılmış bulduğu satırlar (events `watchdog`).
    pub watchdog: Vec<String>,
    /// Bu açılıştan beri dropbox'a yazılan kayıtlar: etiket ve kaç kez.
    pub dropbox: Vec<(String, u32)>,
    /// /proc/meminfo: toplam ve kullanılabilir (kB).
    pub memory: Option<(u64, u64)>,
}

impl Snapshot {
    pub fn prop(&self, name: &str) -> &str {
        self.props.get(name).map_or("", |v| v.trim())
    }

    pub fn model(&self) -> Option<&'static str> {
        crate::installer::model_from_bootloader(self.prop("ro.boot.bootloader"))
    }

    pub fn rom(&self) -> InstalledRom {
        self.android_facts().rom
    }

    pub fn android(&self) -> Option<u32> {
        self.android_facts().android
    }

    fn android_facts(&self) -> requirements::PhoneFacts {
        let mut lines: Vec<String> = [
            "ro.unica.version",
            "ro.unica.device",
            "ro.raito.thermal_profiles",
            "ro.build.version.release",
            "ro.build.version.oneui",
            "ro.build.display.id",
        ]
        .iter()
        .map(|p| format!("{p}={}", self.prop(p)))
        .collect();
        if self.props.contains_key("ro.raito.thermal_profiles") {
            lines.push("raito_file=yes".into());
        }
        requirements::parse_android_probe(&lines)
    }

    /// Modem yazılımı (çift SIM'de ilk değer).
    pub fn baseband(&self) -> &str {
        self.prop("gsm.version.baseband")
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
    }
}

/// `[ro.boot.bootloader]: [G780GXXSHEYJ1]`
pub fn parse_getprop(lines: &[&str]) -> HashMap<String, String> {
    lines
        .iter()
        .filter_map(|l| {
            let (k, v) = l.trim().split_once("]: [")?;
            Some((
                k.strip_prefix('[')?.to_string(),
                v.strip_suffix(']')?.to_string(),
            ))
        })
        .collect()
}

/// TimeUtils.formatDuration: `+2d3h4m5s6ms`. Milisaniye döner.
fn parse_duration(text: &str) -> Option<i64> {
    let s = text.trim();
    let (sign, s) = match s.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let mut total = 0i64;
    let mut number = String::new();
    let mut chars = s.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let n: i64 = number.parse().ok()?;
        number.clear();
        let unit = match c {
            'd' => 86_400_000,
            'h' => 3_600_000,
            's' => 1_000,
            'm' if chars.peek() == Some(&'s') => {
                chars.next();
                1
            }
            'm' => 60_000,
            _ => return None,
        };
        total += n * unit;
        any = true;
    }
    (any && number.is_empty()).then_some(sign * total)
}

/// `Upgrading from <eski> (<eski build>) to ...` ya da `fingerprint changed from <eski> to ...`
fn parse_upgrade(line: &str) -> Option<String> {
    if let Some(rest) = line.split("Upgrading from ").nth(1) {
        let before_to = rest.split(") to ").next().unwrap_or(rest);
        // Parantez içi Build.FINGERPRINT; yoksa partition parmak izi.
        let build = before_to
            .split_once(" (")
            .map(|(_, b)| b.trim_end_matches(')'));
        let part = before_to.split(" (").next().unwrap_or(before_to);
        let chosen = build
            .filter(|b| !b.is_empty() && *b != "null")
            .unwrap_or(part);
        return Some(chosen.trim().to_string());
    }
    let rest = line.split("fingerprint changed from ").nth(1)?;
    Some(rest.split(" to ").next()?.trim().to_string())
}

/// Java çökmeleri `Process: com.x, PID: 1`, native çökmeler `>>> com.x <<<` satırıyla gelir.
fn parse_crashes(lines: &[&str]) -> Vec<(String, u32)> {
    let mut counts: Vec<(String, u32)> = Vec::new();
    for line in lines {
        let name = if let Some(rest) = line.split("Process: ").nth(1) {
            rest.split(',').next()
        } else if let Some(rest) = line.split(">>> ").nth(1) {
            rest.split(" <<<").next()
        } else {
            None
        };
        let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
            continue;
        };
        match counts.iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 += 1,
            None => counts.push((name.to_string(), 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    counts
}

pub fn parse_snapshot(lines: &[String]) -> Snapshot {
    let mut sections: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut current = "";
    for line in lines {
        let line = line.trim_end_matches('\r');
        if let Some(name) = line.strip_prefix("==") {
            current = name.trim();
            sections.entry(current).or_default();
        } else {
            sections.entry(current).or_default().push(line);
        }
    }
    let section = |name: &str| sections.get(name).cloned().unwrap_or_default();
    let first = |name: &str| {
        section(name)
            .into_iter()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string()
    };

    let mut s = Snapshot {
        props: parse_getprop(&section("props")),
        kernel: first("kernel"),
        ..Snapshot::default()
    };
    s.uptime_secs = first("uptime")
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .map(|v| v as u64);
    s.setup_complete = match first("setup").as_str() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    };
    // df -k: "Filesystem 1K-blocks Used Available Use% Mounted on" ve bir satır.
    s.storage = section("df").iter().skip(1).find_map(|l| {
        let cols: Vec<&str> = l.split_whitespace().collect();
        let total: u64 = cols.get(1)?.parse().ok()?;
        let free: u64 = cols.get(3)?.parse().ok()?;
        Some((total * 1024, free * 1024))
    });
    for line in section("battery") {
        let Some((k, v)) = line.trim().split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "level" => s.battery.level = v.parse().ok(),
            "health" => s.battery.health = v.parse().ok(),
            "temperature" => s.battery.temperature_c = v.parse::<f32>().ok().map(|t| t / 10.0),
            _ => {}
        }
    }
    let now: Option<i64> = first("now").parse().ok();
    s.data_created = section("users")
        .iter()
        .find_map(|l| l.trim().strip_prefix("Created:"))
        .and_then(|v| parse_duration(v.trim().trim_end_matches("ago")))
        .zip(now)
        .map(|(ago_ms, now)| now - ago_ms / 1000);
    s.app_version = section("app")
        .iter()
        .find_map(|l| l.trim().strip_prefix("versionName="))
        .map(|v| v.trim().to_string());
    s.previous_system = section("upgrade").iter().find_map(|l| parse_upgrade(l));
    s.crashes = parse_crashes(&section("crash"));
    s.anrs = section("anr").iter().filter_map(|l| parse_anr(l)).collect();
    s.watchdog = section("anr")
        .iter()
        .filter_map(|l| l.split(" watchdog: ").nth(1))
        .map(|l| l.trim().chars().take(160).collect())
        .collect();
    s.dropbox = parse_dropbox(&section("dropbox"), &first("boot"));
    let kb = |name: &str| {
        section("mem").iter().find_map(|l| {
            l.trim()
                .strip_prefix(name)?
                .trim_start_matches(':')
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
    };
    s.memory = kb("MemTotal").zip(kb("MemAvailable"));
    s
}

/// `12-19 17:01:02.000  1402  1420 I am_anr  : [0,4021,com.x,952745541,Input dispatching timed out (...)]`
fn parse_anr(line: &str) -> Option<(String, String)> {
    let rest = line.split(" am_anr").nth(1)?;
    let body = rest.split_once('[')?.1.trim_end().trim_end_matches(']');
    let mut fields = body.splitn(5, ',');
    let (_user, _pid, package) = (fields.next()?, fields.next()?, fields.next()?);
    let reason = fields.nth(1).unwrap_or("").trim().to_string();
    Some((package.trim().to_string(), reason))
}

/// `dumpsys dropbox` başlıkları: `2026-12-19 17:01:02 SYSTEM_TOMBSTONE (compressed text, 1234 bytes)`.
/// Yalnız `boot`tan (telefonun yerel saatiyle açılış zamanı) sonrakiler sayılır.
fn parse_dropbox(lines: &[&str], boot: &str) -> Vec<(String, u32)> {
    let mut counts: Vec<(String, u32)> = Vec::new();
    for line in lines {
        let line = line.trim();
        let (Some(when), Some(tag)) = (
            line.get(..19),
            line.get(20..).and_then(|r| r.split_whitespace().next()),
        ) else {
            continue;
        };
        if boot.len() == 19 && when < boot {
            continue;
        }
        match counts.iter_mut().find(|(t, _)| t == tag) {
            Some(entry) => entry.1 += 1,
            None => counts.push((tag.to_string(), 1)),
        }
    }
    counts
}

// ---------------------------------------------------------------------------------------------
// Değerlendirme
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Büyük olasılıkla yanlış bir kurulum adımı ya da telefonu bozan bir sorun.
    Error,
    Warning,
    /// Bilgi; sorun sayılmaz.
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub title: String,
    /// Ne görüldü ve ne yapılmalı.
    pub detail: String,
}

impl Finding {
    pub(crate) fn new(level: Level, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Finding {
            level,
            title: title.into(),
            detail: detail.into(),
        }
    }
}

/// Önceki sistemin Android sürümü, parmak izindeki `:<sürüm>/` alanından (`samsung/x/y:16/...`).
fn fingerprint_android(fp: &str) -> Option<u32> {
    let after = fp.split(':').nth(1)?;
    after.split(['/', '.']).next()?.parse().ok()
}

/// `unica/r8q:3.2.1/2026.12.15/...`: etiket tarihse Raito, değilse UN1CA.
fn unica_build(fp: &str) -> Option<(bool, String)> {
    let start = fp.find("unica/")?;
    let parts: Vec<&str> = fp[start..].split('/').collect();
    let version = parts.get(1)?.split(':').nth(1)?.to_string();
    let tag = parts.get(2).copied().unwrap_or("");
    let date: Vec<&str> = tag.split('.').collect();
    let dated = date.len() >= 3
        && date[0].len() == 4
        && date
            .iter()
            .take(3)
            .all(|p| p.chars().all(|c| c.is_ascii_digit()));
    Some((dated, if dated { tag.to_string() } else { version }))
}

fn kernel_version(release: &str) -> Option<(u32, u32, u32)> {
    let mut nums = release
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u32>().ok());
    Some((nums.next()??, nums.next()??, nums.next()??))
}

const FORMAT_FIX: &str = "Back up what you need to the PC, then in the recovery use Wipe > Factory reset > Keep nothing \
                          (Skyward) or Format Data (OrangeFox) and start the system again. The ROM does not have to be \
                          installed again: the reset erases only the data.";

/// Model ve firmware: Android'de de recovery'de de `ro.boot.bootloader`'dan.
pub fn phone_findings(props: &HashMap<String, String>) -> Vec<Finding> {
    let mut out = Vec::new();
    let prop = |name: &str| props.get(name).map_or("", |v| v.trim());
    let bootloader = prop("ro.boot.bootloader");
    match crate::installer::model_from_bootloader(bootloader) {
        None => out.push(Finding::new(
            Level::Error,
            "This phone is not supported",
            format!("It reports bootloader '{bootloader}'. Raito ROM is only for the SM-G780G, SM-G781B, SM-G7810 and SM-G781N."),
        )),
        Some(model) => {
            let em = prop("ro.boot.em.model");
            if !em.is_empty() && !em.eq_ignore_ascii_case(model) {
                out.push(Finding::new(
                    Level::Error,
                    "The model and the bootloader do not match",
                    format!("The phone says {em}, its bootloader says {model} ({bootloader})."),
                ));
            }
        }
    }
    if let Firmware::TooOld { current, min } =
        requirements::check_firmware(Some(bootloader), &ReleaseInfo::default())
    {
        out.push(Finding::new(
            Level::Error,
            "The firmware is too old for Raito ROM",
            format!(
                "Bootloader {current} is older than {min}. The ROM keeps the phone's own modem and firmware, so they \
                 must be from Android 13: install the latest official Samsung firmware, then Raito ROM again."
            ),
        ));
    }
    out
}

/// Bu açılıştan önceki yeniden başlatmanın nedeni çökme ya da donma mıydı (Android'in bootstat'ı yazar).
fn crash_reboot_reason(s: &Snapshot) -> Option<String> {
    ["sys.boot.reason", "ro.boot.bootreason"]
        .iter()
        .map(|p| s.prop(p))
        .find_map(|r| {
            let l = r.to_ascii_lowercase();
            (l.contains("panic")
                || l.contains("watchdog")
                || l.contains("hw_reset")
                || l.contains("crash"))
            .then(|| r.to_string())
        })
}

pub fn diagnose(s: &Snapshot) -> Vec<Finding> {
    let mut out = Vec::new();
    let rom = s.rom();
    let is_raito = matches!(rom, InstalledRom::Raito { .. });
    let android = s.android();
    let core_crashes: Vec<&(String, u32)> = s
        .crashes
        .iter()
        .filter(|(n, _)| CORE_PROCESSES.contains(&n.as_str()))
        .collect();
    let unstable = !core_crashes.is_empty() || s.setup_complete == Some(false);

    out.extend(phone_findings(&s.props));
    let bootloader = s.prop("ro.boot.bootloader");

    // Modem.
    let baseband = s.baseband();
    if baseband.is_empty() || baseband.eq_ignore_ascii_case("unknown") {
        out.push(Finding::new(
            Level::Error,
            "The modem is not running",
            "Android reports no modem software, so there is no mobile network. This happens when the modem firmware \
             does not fit; install the latest official Samsung firmware with Odin.",
        ));
    } else if bootloader.len() >= 5
        && baseband.len() >= 5
        && !baseband[..5].eq_ignore_ascii_case(&bootloader[..5])
    {
        out.push(Finding::new(
            Level::Error,
            "The modem firmware is from another model",
            format!("Modem {baseband}, bootloader {bootloader}. Install the official firmware of this model with Odin."),
        ));
    }

    // Kurulumun izleri.
    let previous = s.previous_system.as_deref();
    let mut from_other = false;
    match previous {
        Some("null") | Some("") => out.push(Finding::new(
            Level::Info,
            "First start after a clean install",
            "Android started with empty data this time, as it should after Format Data.",
        )),
        Some(fp) => {
            let unica = unica_build(fp);
            // unica/ parmak izinde iki noktadan sonrası ROM sürümüdür (3.2.1), Android sürümü değil.
            let prev_android = if unica.is_some() {
                None
            } else {
                fingerprint_android(fp)
            };
            let name = match &unica {
                Some((true, tag)) => format!("Raito ROM {tag}"),
                Some((false, version)) => format!("UN1CA {version}"),
                None => match prev_android {
                    Some(a) => format!("an Android {a} system ({fp})"),
                    None => fp.to_string(),
                },
            };
            let older_android = matches!((prev_android, android), (Some(p), Some(a)) if p < a);
            if matches!(unica, Some((false, _)))
                || older_android
                || (is_raito && prev_android.is_some_and(|p| p < 17))
            {
                from_other = true;
                out.push(Finding::new(
                    if is_raito { Level::Error } else { Level::Warning },
                    "Installed over another system without Format Data",
                    format!(
                        "The data on this phone comes from {name}. Only Raito ROM updates keep the data; data of another \
                         ROM or Android version makes apps crash and setup fail. {FORMAT_FIX}"
                    ),
                ));
            } else {
                out.push(Finding::new(
                    Level::Info,
                    "Updated at this start",
                    format!(
                        "Android started for the first time on this system; before it was {name}."
                    ),
                ));
            }
        }
        None => {}
    }
    if !from_other
        && is_raito
        && let Some(created) = s.data_created
        && created < FIRST_RAITO_RELEASE
    {
        let level = if unstable {
            Level::Error
        } else {
            Level::Warning
        };
        out.push(Finding::new(
            level,
            "The data is older than Raito ROM",
            format!(
                "The data was created before the first Raito ROM release (2026-12-07), so under another system, and Raito \
                 ROM was installed over it without Format Data. {}",
                if unstable {
                    format!("This explains crashes and a failing setup. {FORMAT_FIX}")
                } else {
                    "If the phone works normally, nothing has to be done.".to_string()
                }
            ),
        ));
    }

    // Kernel.
    if is_raito
        && let Some(v) = kernel_version(&s.kernel)
        && v < RAITO_KERNEL_BASE
    {
        out.push(Finding::new(
            Level::Warning,
            "The kernel is not the one of Raito ROM",
            format!(
                "Kernel {} runs; Raito ROM's kernels are 4.19.325 or newer. The README asks not to replace it: install the \
                 Raito ROM release again to get its kernel back.",
                s.kernel
            ),
        ));
    }

    // Açılış ve kurulum sihirbazı.
    if s.prop("sys.boot_completed") != "1" {
        out.push(Finding::new(
            Level::Warning,
            "Android has not finished starting",
            "Check again in a minute.",
        ));
    } else if s.setup_complete == Some(false) {
        out.push(Finding::new(
            Level::Info,
            "Setup has not been finished",
            "The phone is still in the first setup.",
        ));
    }

    // Donma ve kendiliğinden yeniden başlama.
    if let Some(reason) = crash_reboot_reason(s) {
        out.push(Finding::new(
            Level::Error,
            "The phone restarted by itself before this start",
            format!(
                "Android records the reason as '{reason}': the kernel crashed or froze. Save a log and send it to the \
                 developer."
            ),
        ));
    }
    let restarts: u32 = s.prop("sys.system_server.start_count").parse().unwrap_or(0);
    let restarted_box = s
        .dropbox
        .iter()
        .find(|(t, _)| t == "SYSTEM_RESTART")
        .map_or(0, |(_, c)| *c);
    if restarts > 1 || restarted_box > 0 {
        let n = restarts.saturating_sub(1).max(restarted_box);
        out.push(Finding::new(
            Level::Error,
            format!("Android's core restarted {n} time(s) since the phone started"),
            "The screen freezes, then the boot animation comes back without the phone restarting: system_server, the \
             heart of Android, stopped. Save a log right after it happens.",
        ));
    }
    let watchdog_box = s.dropbox.iter().any(|(t, _)| t == "system_server_watchdog");
    if !s.watchdog.is_empty() || watchdog_box {
        out.push(Finding::new(
            Level::Error,
            "Android froze (its watchdog found the system stuck)",
            match s.watchdog.first() {
                Some(line) => format!(
                    "\"{line}\". The whole screen stops responding until Android restarts its core."
                ),
                None => {
                    "The whole screen stops responding until Android restarts its core.".to_string()
                }
            },
        ));
    }
    if !s.anrs.is_empty() {
        let mut names: Vec<(String, u32)> = Vec::new();
        for (p, _) in &s.anrs {
            match names.iter_mut().find(|(n, _)| n == p) {
                Some(e) => e.1 += 1,
                None => names.push((p.clone(), 1)),
            }
        }
        let core = s
            .anrs
            .iter()
            .any(|(p, _)| CORE_PROCESSES.contains(&p.as_str()) || p == "system");
        let input = s
            .anrs
            .iter()
            .any(|(_, r)| r.contains("Input dispatching timed out"));
        let list = names
            .iter()
            .take(6)
            .map(|(n, c)| {
                if *c > 1 {
                    format!("{n} ({c}x)")
                } else {
                    n.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        out.push(Finding::new(
            if core { Level::Error } else { Level::Warning },
            if core && input {
                "The screen stopped responding".to_string()
            } else {
                format!("{} app(s) stopped responding", names.len())
            },
            format!(
                "Not responding: {list}.{}",
                if input {
                    " Touches were not answered in time."
                } else {
                    ""
                }
            ),
        ));
    }
    let tombstones = s
        .dropbox
        .iter()
        .find(|(t, _)| t == "SYSTEM_TOMBSTONE")
        .map_or(0, |(_, c)| *c);
    if tombstones > 0 && s.crashes.is_empty() {
        out.push(Finding::new(
            Level::Warning,
            format!("{tombstones} native crash(es) since the phone started"),
            "Programs of the system crashed (tombstones). Save a log for the developer.",
        ));
    }
    if let Some((total, available)) = s.memory
        && total > 0
        && available * 20 < total
    {
        out.push(Finding::new(
            Level::Warning,
            "Memory is almost full",
            format!(
                "{} MB of {} MB free. The phone slows down and apps are closed.",
                available / 1024,
                total / 1024
            ),
        ));
    }
    if s.prop("sys.boot_completed") == "1"
        && let Some(up) = s.uptime_secs
        && up < 600
    {
        out.push(Finding::new(
            Level::Info,
            "Android started a few minutes ago",
            "In the first minutes, and longer after an install, apps are optimized in the background, so the phone \
             can be slow. A screen that stops responding is not explained by this.",
        ));
    }

    // Çökmeler.
    if !s.crashes.is_empty() {
        let list = s
            .crashes
            .iter()
            .take(6)
            .map(|(n, c)| {
                if *c > 1 {
                    format!("{n} ({c}x)")
                } else {
                    n.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let total: u32 = s.crashes.iter().map(|(_, c)| c).sum();
        out.push(Finding::new(
            if core_crashes.is_empty() { Level::Warning } else { Level::Error },
            format!("{total} crash(es) since the phone started"),
            if core_crashes.is_empty() {
                format!("Apps that crashed: {list}.")
            } else {
                format!("Crashed: {list}. Phone, setup or system parts crashing usually means data from another system or a wrong install step.")
            },
        ));
    }

    // Donanım ve depolama.
    if let Some((total, free)) = s.storage
        && total > 0
        && free * 20 < total
    {
        out.push(Finding::new(
            Level::Warning,
            "Storage is almost full",
            format!(
                "{} free of {}. Below 5% apps and updates start to fail.",
                human_bytes(free),
                human_bytes(total)
            ),
        ));
    }
    if let Some(h) = s.battery.health
        && h != 2
    {
        let what = match h {
            3 => "overheated",
            4 => "dead",
            5 => "over voltage",
            7 => "cold",
            _ => "failing",
        };
        out.push(Finding::new(
            Level::Warning,
            format!("Battery reports: {what}"),
            "Android reports a battery problem.",
        ));
    }
    if let Some(t) = s.battery.temperature_c
        && t >= 45.0
    {
        out.push(Finding::new(
            Level::Warning,
            format!("Battery is hot ({t:.0} °C)"),
            "Let the phone cool down before installing anything.",
        ));
    }

    out.sort_by_key(|f| f.level);
    out
}

/// Kullanıcıya gösterilecek satırlar: (başlık, değer).
pub fn summary(s: &Snapshot) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let bootloader = s.prop("ro.boot.bootloader");
    let model = match s.model() {
        Some("SM-G780G") => "SM-G780G (4G)".to_string(),
        Some("SM-G781B") => "SM-G781B (5G)".to_string(),
        Some("SM-G7810") => "SM-G7810 (5G)".to_string(),
        Some("SM-G781N") => "SM-G781N (5G)".to_string(),
        _ => s.prop("ro.product.vendor.model").to_string(),
    };
    rows.push(("Phone", model));
    rows.push(("Firmware", bootloader.to_string()));
    rows.push(("Modem", s.baseband().to_string()));
    let rom = s.rom();
    rows.push((
        "System",
        match s.android() {
            Some(a) => format!("{rom}, Android {a}"),
            None => rom.to_string(),
        },
    ));
    rows.push((
        "Security patch",
        s.prop("ro.build.version.security_patch").to_string(),
    ));
    rows.push(("Kernel", s.kernel.clone()));
    if let Some(v) = &s.app_version {
        rows.push(("Raito Kernel app", v.clone()));
    }
    if let Some(l) = s.battery.level {
        let temp = s
            .battery
            .temperature_c
            .map(|t| format!(", {t:.0} °C"))
            .unwrap_or_default();
        rows.push(("Battery", format!("{l}%{temp}")));
    }
    if let Some((total, free)) = s.storage {
        rows.push((
            "Storage",
            format!("{} free of {}", human_bytes(free), human_bytes(total)),
        ));
    }
    if s.prop("ro.crypto.state") == "encrypted" {
        rows.push(("Data", "encrypted, as it should be".to_string()));
    }
    if let Some(up) = s.uptime_secs {
        rows.push(("Running for", format!("{}h {}m", up / 3600, up / 60 % 60)));
    }
    rows.retain(|(_, v)| !v.is_empty());
    rows
}

/// Sağlık kontrolünün sonucu, düz metin.
pub fn findings_text(findings: &[Finding]) -> String {
    let mut out = match problems(findings) {
        0 => "\nHealth check: looks healthy\n".to_string(),
        n => format!("\nHealth check: {n} problem(s) found\n"),
    };
    for f in findings {
        let tag = match f.level {
            Level::Error => "PROBLEM",
            Level::Warning => "WARNING",
            Level::Info => "INFO",
        };
        out.push_str(&format!("\n[{tag}] {}\n    {}\n", f.title, f.detail));
    }
    out
}

/// Sorun sayısı (bilgi notları sayılmaz).
pub fn problems(findings: &[Finding]) -> usize {
    findings.iter().filter(|f| f.level != Level::Info).count()
}

/// Konsolda gösterir (`status` komutu).
pub fn print(ui: &Ui, s: &Snapshot, findings: &[Finding]) {
    for (k, v) in summary(s) {
        ui.plain(&format!("    {k:<17} {v}"));
    }
    ui.blank();
    print_findings(ui, findings);
}

/// Sağlık kontrolünün sonucu, konsolda.
pub fn print_findings(ui: &Ui, findings: &[Finding]) {
    match problems(findings) {
        0 => ui.say("Health check: looks healthy"),
        n => ui.yellow(&format!("Health check: {n} problem(s) found")),
    }
    for f in findings {
        let tag = match f.level {
            Level::Error => "PROBLEM",
            Level::Warning => "WARNING",
            Level::Info => "INFO",
        };
        ui.plain(&format!("    [{tag}] {}", f.title));
        ui.plain(&format!("        {}", f.detail));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T'nin bildirdiğine benzer bir telefon: UN1CA 4.1.0 (Android 16) üzerine formatsız Raito 12.18.
    fn probe(extra_props: &str, upgrade: &str, crash: &str, created: &str) -> Vec<String> {
        format!(
            "==props
[ro.boot.bootloader]: [G781BXXU9HXA1]
[ro.boot.em.model]: [SM-G781B]
[gsm.version.baseband]: [G781BXXU9HXA1,G781BXXU9HXA1]
[ro.unica.version]: [3.2.1-2026.12.18]
[ro.unica.device]: [r8q]
[ro.raito.thermal_profiles]: [1]
[ro.build.version.release]: [17]
[ro.build.version.security_patch]: [2026-10-05]
[sys.boot_completed]: [1]
{extra_props}
==kernel
4.19.325-raito-g9ec7ac88ce7a
==uptime
754.31 1000.2
==setup
0
==df
Filesystem       1K-blocks    Used Available Use% Mounted on
/dev/block/dm-8  110000000 9000000 101000000   9% /data
==battery
Current Battery Service state:
  level: 76
  health: 2
  temperature: 312
==users
  UserInfo{{0:Owner:c13}} running
    Created: {created} ago
==app
    versionName=2.1.9
==upgrade
{upgrade}
==crash
{crash}
==now
1797700000
==boot
2026-12-19 16:57:00
==anr
==dropbox
2026-12-18 09:00:00 SYSTEM_TOMBSTONE (compressed text, 900 bytes)
2026-12-19 16:57:40 SYSTEM_BOOT (text, 400 bytes)
==mem
MemTotal:        7421876 kB
MemAvailable:    3100000 kB
"
        )
        .lines()
        .map(String::from)
        .collect()
    }

    const T_UPGRADE: &str = "12-19 16:58:01.120  1402  1402 I PackageManager: Upgrading from 8a1f (samsung/r8qxx/r8q:16/BP2A.250605.031/G781BXXU9HXA1:user/release-keys) to 5c2e (samsung/r8qxx/r8q:17/CP2A.260605.016/G781BXXU9HXA1:user/release-keys)";
    const T_CRASH: &str =
        "12-19 17:01:02.000 E AndroidRuntime: Process: com.samsung.android.dialer, PID: 4021
12-19 17:01:09.000 E AndroidRuntime: Process: com.sec.android.app.SecSetupWizard, PID: 4100
12-19 17:01:30.000 E AndroidRuntime: Process: com.samsung.android.dialer, PID: 4222
12-19 17:02:00.000 F DEBUG   : pid: 2101, tid: 2101, name: rild  >>> /vendor/bin/hw/rild <<<";

    fn titles(f: &[Finding]) -> Vec<(Level, &str)> {
        f.iter().map(|f| (f.level, f.title.as_str())).collect()
    }

    /// Sağlam bir telefon, açılalı bir saat olmuş.
    fn healthy() -> Snapshot {
        let mut s = parse_snapshot(&probe("", "", "", "+3d"));
        s.setup_complete = Some(true);
        s.uptime_secs = Some(3600);
        s
    }

    #[test]
    fn freezes_and_restarts_are_found() {
        let mut lines = probe(
            "[sys.system_server.start_count]: [3]\n[sys.boot.reason]: [kernel_panic,sysrq]",
            "",
            "",
            "+3d",
        );
        let at = lines.iter().position(|l| l == "==anr").unwrap();
        for (k, l) in [
            "12-19 17:20:01.000  1402  1420 I am_anr  : [0,2210,com.android.systemui,952745541,Input dispatching timed out (Waiting to send non-key event)]",
            "12-19 17:21:01.000  1402  1420 I am_anr  : [0,4400,com.whatsapp,952745541,Broadcast of Intent { act=x }]",
            "12-19 17:22:01.000  1402  1430 I watchdog: Blocked in handler on main thread (main)",
        ]
        .iter()
        .enumerate()
        {
            lines.insert(at + 1 + k, (*l).to_string());
        }
        let at = lines.iter().position(|l| l == "==mem").unwrap();
        lines.insert(
            at,
            "2026-12-19 17:22:30 system_server_watchdog (text, 9000 bytes)".into(),
        );
        let s = parse_snapshot(&lines);
        assert_eq!(s.anrs.len(), 2);
        assert_eq!(
            s.anrs[0],
            (
                "com.android.systemui".into(),
                "Input dispatching timed out (Waiting to send non-key event)".into()
            )
        );
        assert_eq!(
            s.watchdog,
            vec!["Blocked in handler on main thread (main)".to_string()]
        );
        assert_eq!(
            s.dropbox,
            vec![
                ("SYSTEM_BOOT".to_string(), 1),
                ("system_server_watchdog".to_string(), 1)
            ],
            "the tombstone of the day before is not of this start"
        );
        let found = diagnose(&s);
        let t = titles(&found);
        for expected in [
            (
                Level::Error,
                "The phone restarted by itself before this start",
            ),
            (
                Level::Error,
                "Android's core restarted 2 time(s) since the phone started",
            ),
            (
                Level::Error,
                "Android froze (its watchdog found the system stuck)",
            ),
            (Level::Error, "The screen stopped responding"),
        ] {
            assert!(t.contains(&expected), "{expected:?} in {t:?}");
        }
    }

    #[test]
    fn low_memory_and_an_early_look_are_told() {
        let mut s = healthy();
        s.memory = Some((7_421_876, 200_000));
        s.uptime_secs = Some(120);
        let found = diagnose(&s);
        let t = titles(&found);
        assert_eq!(
            t,
            vec![
                (Level::Warning, "Memory is almost full"),
                (Level::Info, "Android started a few minutes ago")
            ]
        );
        s.props.insert("ro.crypto.state".into(), "encrypted".into());
        assert!(summary(&s).contains(&("Data", "encrypted, as it should be".to_string())));
    }

    #[test]
    fn snapshot_is_parsed() {
        let s = parse_snapshot(&probe("", T_UPGRADE, T_CRASH, "+12m30s5ms"));
        assert_eq!(s.model(), Some("SM-G781B"));
        assert_eq!(s.baseband(), "G781BXXU9HXA1");
        assert!(matches!(s.rom(), InstalledRom::Raito { .. }));
        assert_eq!(s.android(), Some(17));
        assert_eq!(s.uptime_secs, Some(754));
        assert_eq!(s.setup_complete, Some(false));
        assert_eq!(s.storage, Some((110_000_000 * 1024, 101_000_000 * 1024)));
        assert_eq!(s.battery.level, Some(76));
        assert_eq!(s.battery.temperature_c, Some(31.2));
        assert_eq!(s.data_created, Some(1_797_700_000 - 750));
        assert_eq!(s.app_version.as_deref(), Some("2.1.9"));
        assert_eq!(
            s.previous_system.as_deref(),
            Some("samsung/r8qxx/r8q:16/BP2A.250605.031/G781BXXU9HXA1:user/release-keys")
        );
        assert_eq!(
            s.crashes,
            vec![
                ("com.samsung.android.dialer".to_string(), 2),
                ("/vendor/bin/hw/rild".to_string(), 1),
                ("com.sec.android.app.SecSetupWizard".to_string(), 1),
            ]
        );
    }

    #[test]
    fn durations_like_time_utils() {
        assert_eq!(
            parse_duration("+2d3h4m5s6ms"),
            Some(((2 * 24 + 3) * 3600 + 4 * 60 + 5) * 1000 + 6)
        );
        assert_eq!(parse_duration("+45s"), Some(45_000));
        assert_eq!(parse_duration("+7ms"), Some(7));
        assert_eq!(parse_duration("-1m"), Some(-60_000));
        assert_eq!(parse_duration("<unknown>"), None);
        assert_eq!(parse_duration(""), None);
    }

    #[test]
    fn dirty_install_over_another_android_is_found() {
        let f = diagnose(&parse_snapshot(&probe("", T_UPGRADE, T_CRASH, "+12m")));
        let t = titles(&f);
        assert_eq!(
            t[0],
            (
                Level::Error,
                "Installed over another system without Format Data"
            ),
            "{t:?}"
        );
        assert!(
            f[0].detail.contains("an Android 16 system"),
            "{}",
            f[0].detail
        );
        assert!(f[0].detail.contains("Factory reset > Keep nothing"));
        assert!(
            t.contains(&(Level::Error, "4 crash(es) since the phone started")),
            "{t:?}"
        );
        assert_eq!(problems(&f), 2);
    }

    #[test]
    fn un1ca_fingerprint_is_named() {
        let line = "I PackageManager: Upgrading from x (unica/r8q:4.1.0/1a2b3c4d/1796000000:user/release-keys) to y (z)";
        let f = diagnose(&parse_snapshot(&probe("", line, "", "+5m")));
        assert!(f[0].detail.contains("UN1CA 4.1.0"), "{f:?}");
        assert_eq!(f[0].level, Level::Error);
    }

    #[test]
    fn raito_update_and_clean_start_are_fine() {
        let update = "I PackageManager: Upgrading from x (unica/r8q:3.2.1/2026.12.15/1797321232:user/test-keys) to y (z)";
        let f = diagnose(&parse_snapshot(&probe("", update, "", "+5d")));
        assert_eq!(problems(&f), 0, "{f:?}");
        assert!(f.iter().any(|f| f.detail.contains("Raito ROM 2026.12.15")));

        let clean = "I PackageManager: Upgrading from null (null) to 5c2e (samsung/r8qxx/r8q:17/x:user/release-keys)";
        let f = diagnose(&parse_snapshot(&probe("", clean, "", "+3m")));
        assert_eq!(problems(&f), 0, "{f:?}");
        assert!(titles(&f).contains(&(Level::Info, "First start after a clean install")));
    }

    #[test]
    fn old_data_is_found_after_a_reboot() {
        // Günlük silinmiş; veri 2026-11'de oluşturulmuş.
        let old = "+40d";
        let f = diagnose(&parse_snapshot(&probe("", "", T_CRASH, old)));
        assert_eq!(f[0].level, Level::Error, "{f:?}");
        assert_eq!(f[0].title, "The data is older than Raito ROM");
        // Telefon sorunsuzsa yalnızca uyarı.
        let mut s = parse_snapshot(&probe("", "", "", old));
        s.setup_complete = Some(true);
        let f = diagnose(&s);
        assert_eq!(
            titles(&f),
            vec![(Level::Warning, "The data is older than Raito ROM")]
        );
    }

    #[test]
    fn modem_and_firmware_problems() {
        let mut s = parse_snapshot(&probe("", "", "", "+1d"));
        s.setup_complete = Some(true);
        s.props.insert("gsm.version.baseband".into(), String::new());
        assert_eq!(
            titles(&diagnose(&s)),
            vec![(Level::Error, "The modem is not running")]
        );
        s.props
            .insert("gsm.version.baseband".into(), "G780GXXSHEYJ1".into());
        assert_eq!(
            titles(&diagnose(&s)),
            vec![(Level::Error, "The modem firmware is from another model")]
        );
        s.props
            .insert("ro.boot.bootloader".into(), "G781BXXU4FVC2".into());
        s.props
            .insert("gsm.version.baseband".into(), "G781BXXU4FVC2".into());
        assert_eq!(
            titles(&diagnose(&s)),
            vec![(Level::Error, "The firmware is too old for Raito ROM")]
        );
    }

    #[test]
    fn foreign_kernel_full_storage_and_hot_battery() {
        let mut s = parse_snapshot(&probe("", "", "", "+1d"));
        s.setup_complete = Some(true);
        s.kernel = "4.19.113-25773000".into();
        s.storage = Some((100, 3));
        s.battery.temperature_c = Some(47.0);
        let t: Vec<String> = diagnose(&s).into_iter().map(|f| f.title).collect();
        for expected in [
            "The kernel is not the one of Raito ROM",
            "Storage is almost full",
            "Battery is hot (47 °C)",
        ] {
            assert!(t.iter().any(|x| x == expected), "{t:?}");
        }
    }

    #[test]
    fn healthy_phone_has_no_problems() {
        let s = healthy();
        assert!(diagnose(&s).is_empty(), "{:?}", diagnose(&s));
        let rows = summary(&s);
        assert_eq!(rows[0], ("Phone", "SM-G781B (5G)".to_string()));
        assert!(rows.iter().any(
            |(k, v)| *k == "System" && v.starts_with("Raito ROM 3.2.1-2026.12.18, Android 17")
        ));
    }
}
