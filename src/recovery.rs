//! Recovery'deki telefonun durumu: recovery'nin kendisi sağlam mı (ROM kurabilir mi, veriyi açabilir mi), yarım
//! kalan bir kurulum ya da geri yükleme var mı, telefon bu yeniden başlatmadan önce çöktü ya da dondu mu.
//! Hepsi tek bir `adb shell` çağrısıyla okunur (recovery'de adb root'tur); telefonda hiçbir şey değişmez.
//!
//! Dayanaklar:
//! - Skyward, `/metadata` bağlı değilse güncellemenin durumunu okuyamaz ve super bölümüne yazmayı reddeder
//!   ("Couldn't read the update's status"); verinin şifre anahtarı da `/metadata/vold/metadata_encryption`'dadır.
//!   Recovery'nin bölüm tablosunda `/metadata` `first_stage_mount`'tur: init onu açılışta kendisi bağlar.
//! - Skyward yarım kalan işleri `/cache/recovery/skyward-unfinished` (kurulum) ve `skyward-restoring` (geri yükleme)
//!   işaretleriyle bilir; işin bittiğinde işaret silinir.
//! - S20 FE çekirdeğinde `CONFIG_SEC_LOG_LAST_KMSG=y`: `/proc/last_kmsg` önceki açılışın çekirdek günlüğüdür.
//!   Panik ve watchdog satırları çekirdek kaynağından: "Kernel panic - not syncing", "Watchdog bark!",
//!   "Causing a watchdog bite!" (drivers/soc/qcom/watchdog_v2.c).

use crate::device::{self, Finding, Level};
use crate::installer::{self, RecoveryKind};
use crate::ui::Ui;
use std::collections::HashMap;

/// Okunan her şey. `echo ==rprops` ile başlar (Android'in `echo ==props` denetiminden ayrılsın). Çift tırnak yok.
pub const RECOVERY_STATUS_PROBE: &str = "echo ==rprops; getprop; echo ==kernel; uname -r; echo ==mounts; cat /proc/mounts; echo ==byname; ls /dev/block/by-name 2>/dev/null | grep -x -e metadata -e userdata; echo ==metakey; ls /metadata/vold/metadata_encryption 2>&1; echo ==marks; for f in /cache/recovery/skyward-unfinished /cache/recovery/skyward-restoring; do [ -f $f ] && echo @$f && cat $f; done; echo ==lastinstall; cat /cache/recovery/last_install 2>/dev/null; echo ==battery; cat /sys/class/power_supply/battery/capacity 2>/dev/null; echo ==lastkmsg; grep -a -e 'Kernel panic - not syncing' -e 'Watchdog bark' -e 'Causing a watchdog bite' -e 'Internal error:' -e 'Unable to handle kernel' -e 'soft lockup' -e 'blocked for more than' -e 'detected stall' /proc/last_kmsg 2>/dev/null | tail -n 12; echo ==kind; if [ -x /system/bin/skyward ]; then echo skyward; elif command -v twrp >/dev/null; then echo orangefox; else echo unknown; fi; true";

/// Yarım kalmış bir iş.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unfinished {
    /// Kurulum (`what=` ne kurulduğunu söyler).
    Install(String),
    /// Geri yükleme; `past_system`: sistemden sonrasına geçmişti, sistemi yeniden kurmak onu düzeltmez.
    Restore { past_system: bool },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecoverySnapshot {
    pub props: HashMap<String, String>,
    pub kernel: String,
    pub kind: Option<RecoveryKind>,
    /// Telefonda metadata bölümü var mı (bilinmiyorsa var sayılır).
    pub has_metadata: bool,
    pub metadata_mounted: bool,
    pub data_mounted: bool,
    /// `/metadata` bağlıyken verinin şifre anahtarı klasörü var mı.
    pub data_key: Option<bool>,
    pub unfinished: Vec<Unfinished>,
    /// AOSP `last_install`: son kurulan paket başarısız olduysa adı.
    pub last_install_failed: Option<String>,
    pub battery: Option<u8>,
    /// `/proc/last_kmsg`'de çökme ya da donma satırları.
    pub crash_lines: Vec<String>,
}

impl RecoverySnapshot {
    pub fn prop(&self, name: &str) -> &str {
        self.props.get(name).map_or("", |v| v.trim())
    }

    pub fn answered(&self) -> bool {
        !self.props.is_empty()
    }
}

pub fn parse(lines: &[String]) -> RecoverySnapshot {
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
    let filled = |name: &str| -> Vec<&str> {
        section(name)
            .into_iter()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect()
    };

    let mounted = |point: &str| {
        section("mounts")
            .iter()
            .any(|l| l.split_whitespace().nth(1) == Some(point))
    };
    let byname = filled("byname");
    let metakey = filled("metakey");
    let metadata_mounted = mounted("/metadata");

    let mut unfinished = Vec::new();
    let mut mark: Option<(String, Vec<String>)> = None;
    let close = |mark: Option<(String, Vec<String>)>, out: &mut Vec<Unfinished>| {
        let Some((path, body)) = mark else { return };
        if path.ends_with("skyward-restoring") {
            out.push(Unfinished::Restore {
                past_system: body.iter().any(|l| l == "past=system"),
            });
        } else {
            let what = body
                .iter()
                .find_map(|l| l.strip_prefix("what="))
                .unwrap_or("")
                .to_string();
            out.push(Unfinished::Install(what));
        }
    };
    for line in filled("marks") {
        if let Some(path) = line.strip_prefix('@') {
            close(mark.take(), &mut unfinished);
            mark = Some((path.to_string(), Vec::new()));
        } else if let Some((_, body)) = mark.as_mut() {
            body.push(line.to_string());
        }
    }
    close(mark, &mut unfinished);

    let last = filled("lastinstall");
    let last_install_failed = match (last.first(), last.get(1)) {
        (Some(package), Some(&"0")) => Some(package.to_string()),
        _ => None,
    };

    RecoverySnapshot {
        props: device::parse_getprop(&section("rprops")),
        kernel: filled("kernel")
            .first()
            .map_or(String::new(), |k| k.to_string()),
        kind: filled("kind")
            .first()
            .map(|k| installer::recovery_kind_from_probe(k)),
        has_metadata: byname.is_empty() || byname.contains(&"metadata"),
        metadata_mounted,
        data_mounted: mounted("/data"),
        data_key: metadata_mounted.then(|| metakey.contains(&"key")),
        unfinished,
        last_install_failed,
        battery: filled("battery").first().and_then(|b| b.parse().ok()),
        crash_lines: filled("lastkmsg")
            .into_iter()
            .map(|l| {
                // Baştaki zaman damgası ([  123.456789]) ve çekirdeğin satır öneki gereksiz.
                let l = l.split_once("] ").map_or(l, |(_, rest)| rest);
                l.chars().take(160).collect()
            })
            .collect(),
    }
}

/// Recovery'nin adı, kullanıcıya.
pub fn kind_name(s: &RecoverySnapshot) -> &'static str {
    s.kind.unwrap_or(RecoveryKind::Unknown).display_name()
}

pub fn diagnose(s: &RecoverySnapshot) -> Vec<Finding> {
    let mut out = device::phone_findings(&s.props);
    let skyward = s.kind == Some(RecoveryKind::Skyward);
    let name = kind_name(s);

    if s.has_metadata && !s.metadata_mounted {
        out.push(Finding::new(
            Level::Error,
            "The recovery has not mounted /metadata",
            format!(
                "The recovery mounts /metadata by itself as it starts; here it did not. {} Restart into the recovery \
                 once (Reboot > Recovery). If it stays like this, save a log here and send it to the developer before formatting or \
                 wiping anything: the log shows why it did not mount.",
                if skyward {
                    "Skyward then cannot read the update's status, so it refuses to write the system partitions (a ROM \
                     install stops), and it cannot open the data: the data's key is on /metadata."
                } else {
                    "The data's key is on /metadata, so the data cannot be opened."
                },
            ),
        ));
    } else if s.data_key == Some(false) {
        out.push(Finding::new(
            Level::Warning,
            "The data has no encryption key on /metadata",
            "After Format Data or a factory reset this is normal until Android has started once: it makes the key then. \
             If Android had been used since, the key is missing and the data cannot be opened.",
        ));
    } else if s.metadata_mounted && !s.data_mounted {
        out.push(Finding::new(
            Level::Info,
            "The data is locked",
            if skyward {
                "This is normal: the data is always encrypted. Skyward opens it once the screen lock is entered (Decrypt)."
            } else {
                "This is normal: the data is always encrypted and opens with the screen lock."
            },
        ));
    }

    for u in &s.unfinished {
        match u {
            Unfinished::Install(what) => out.push(Finding::new(
                Level::Error,
                "An install was cut off",
                format!(
                    "{name} began to install{} and did not finish: the system may be half written. Install the same \
                     release again before starting Android.",
                    if what.is_empty() { String::new() } else { format!(" ({what})") }
                ),
            )),
            Unfinished::Restore { past_system } => out.push(Finding::new(
                Level::Error,
                "A restore was cut off",
                if *past_system {
                    "A backup was being restored and it stopped after the system partitions: run the same restore again \
                     to its end. Installing the ROM does not repair it."
                } else {
                    "A backup was being restored and it stopped: run the same restore again to its end."
                },
            )),
        }
    }

    if let Some(package) = &s.last_install_failed {
        out.push(Finding::new(
            Level::Warning,
            "The last install in the recovery failed",
            format!(
                "{package}. Install the release again and read the result on the phone's screen."
            ),
        ));
    }

    if !s.crash_lines.is_empty() {
        let has = |words: &[&str]| {
            s.crash_lines
                .iter()
                .find(|l| words.iter().any(|w| l.contains(w)))
        };
        // Telefonu yeniden başlatanlar: panik ve donanım watchdog'u. Ötekiler (soft lockup, hung task, RCU stall)
        // tek başına yeniden başlatmaz; yalnız takılmanın izidir.
        let panic = has(&["Kernel panic", "Internal error", "Unable to handle"]);
        let bite = has(&["Watchdog bark", "watchdog bite"]);
        let stall = has(&["lockup", "stall", "blocked for"]);
        let (level, title, why, line) = match (panic, bite, stall) {
            (Some(line), ..) => (
                Level::Error,
                "The phone crashed before this restart",
                "The kernel stopped the phone.",
                s.crash_lines
                    .iter()
                    .find(|l| l.contains("Kernel panic"))
                    .unwrap_or(line),
            ),
            (None, Some(line), _) => (
                Level::Error,
                "The phone froze before this restart",
                "The system stopped responding and the watchdog restarted the phone.",
                line,
            ),
            (None, None, Some(line)) => (
                Level::Warning,
                "The kernel reported a stall before this restart",
                "Part of the system was stuck for a while; it does not by itself restart the phone.",
                line,
            ),
            (None, None, None) => unreachable!("every probed line matches one of the words"),
        };
        out.push(Finding::new(
            level,
            title,
            format!(
                "The kernel's log of the start before this one says: \"{line}\". {why} Save a log here: it holds \
                 that log for the developer."
            ),
        ));
    }

    if let Some(level) = s.battery
        && level < 20
    {
        out.push(Finding::new(
            Level::Warning,
            format!("Battery is low ({level}%)"),
            "Charge the phone before installing or restoring anything.",
        ));
    }

    out.sort_by_key(|f| f.level);
    out
}

pub fn summary(s: &RecoverySnapshot) -> Vec<(&'static str, String)> {
    let bootloader = s.prop("ro.boot.bootloader");
    let mut rows = vec![
        (
            "Phone",
            installer::model_from_bootloader(bootloader)
                .unwrap_or("not supported")
                .to_string(),
        ),
        ("Firmware", bootloader.to_string()),
        ("Recovery", kind_name(s).to_string()),
        ("Kernel", s.kernel.clone()),
        (
            "/metadata",
            if s.metadata_mounted {
                "mounted".into()
            } else if s.has_metadata {
                "NOT mounted".into()
            } else {
                "none".into()
            },
        ),
        (
            "Data",
            if s.data_mounted {
                "open".into()
            } else {
                "locked (encrypted)".to_string()
            },
        ),
    ];
    if let Some(b) = s.battery {
        rows.push(("Battery", format!("{b}%")));
    }
    rows.retain(|(_, v)| !v.is_empty());
    rows
}

/// Düz metin: günlükte ve "Kopyala"da.
pub fn text(s: &RecoverySnapshot) -> String {
    let mut out = String::from("The phone was in its recovery.\n");
    for (k, v) in summary(s) {
        out.push_str(&format!("{k:<17} {v}\n"));
    }
    let findings = diagnose(s);
    out.push_str(&device::findings_text(&findings));
    out
}

/// Konsolda (`status`).
pub fn print(ui: &Ui, s: &RecoverySnapshot) {
    ui.plain(&format!("    The phone is in {}", kind_name(s)));
    for (k, v) in summary(s) {
        ui.plain(&format!("    {k:<17} {v}"));
    }
    ui.blank();
    device::print_findings(ui, &diagnose(s));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(mounts: &str, metakey: &str, marks: &str, lastkmsg: &str) -> Vec<String> {
        format!(
            "==rprops
[ro.boot.bootloader]: [G780GXXSHEYJ1]
[ro.boot.em.model]: [SM-G780G]
==kernel
4.19.325-cip137-st21-perf-g83f57f4d1a94
==mounts
rootfs / rootfs ro 0 0
{mounts}
==byname
metadata
userdata
==metakey
{metakey}
==marks
{marks}
==lastinstall
==battery
87
==lastkmsg
{lastkmsg}
==kind
skyward
"
        )
        .lines()
        .map(String::from)
        .collect()
    }

    const METADATA: &str = "/dev/block/sda29 /metadata ext4 rw,seclabel,relatime 0 0";
    const DATA: &str = "/dev/block/dm-5 /data f2fs rw,lazytime 0 0";

    fn titles(f: &[Finding]) -> Vec<(Level, &str)> {
        f.iter().map(|f| (f.level, f.title.as_str())).collect()
    }

    #[test]
    fn metadata_not_mounted_is_the_skyward_install_block() {
        // Telegram'daki ekran: Skyward 0.6.1, data kilitli, /metadata bağlı değil.
        let s = parse(&probe(
            "",
            "ls: /metadata/vold/metadata_encryption: No such file or directory",
            "",
            "",
        ));
        assert_eq!(s.kind, Some(RecoveryKind::Skyward));
        assert!(!s.metadata_mounted && !s.data_mounted && s.data_key.is_none());
        let f = diagnose(&s);
        assert_eq!(
            titles(&f),
            vec![(Level::Error, "The recovery has not mounted /metadata")]
        );
        assert!(
            f[0].detail
                .contains("refuses to write the system partitions"),
            "{}",
            f[0].detail
        );
        assert!(f[0].detail.contains("before formatting"));
        assert!(summary(&s).contains(&("/metadata", "NOT mounted".to_string())));
    }

    #[test]
    fn a_locked_data_partition_is_normal() {
        let s = parse(&probe(METADATA, "key", "", ""));
        assert_eq!(s.data_key, Some(true));
        let f = diagnose(&s);
        assert_eq!(titles(&f), vec![(Level::Info, "The data is locked")]);
        assert_eq!(device::problems(&f), 0);
        let open = parse(&probe(&format!("{METADATA}\n{DATA}"), "key", "", ""));
        assert!(diagnose(&open).is_empty());
    }

    #[test]
    fn a_missing_key_is_told() {
        let s = parse(&probe(
            METADATA,
            "ls: /metadata/vold/metadata_encryption: No such file or directory",
            "",
            "",
        ));
        assert_eq!(s.data_key, Some(false));
        assert_eq!(
            titles(&diagnose(&s)),
            vec![(
                Level::Warning,
                "The data has no encryption key on /metadata"
            )]
        );
    }

    #[test]
    fn work_cut_off_is_found() {
        let marks = "@/cache/recovery/skyward-unfinished\nwhat=sideload\nsize=5\nstarted=1\n@/cache/recovery/skyward-restoring\nwhat=restore\npast=system";
        let s = parse(&probe(&format!("{METADATA}\n{DATA}"), "key", marks, ""));
        assert_eq!(
            s.unfinished,
            vec![
                Unfinished::Install("sideload".into()),
                Unfinished::Restore { past_system: true }
            ]
        );
        let f = diagnose(&s);
        assert_eq!(
            titles(&f),
            vec![
                (Level::Error, "An install was cut off"),
                (Level::Error, "A restore was cut off")
            ]
        );
        assert!(f[1].detail.contains("does not repair it"));
    }

    #[test]
    fn a_crash_or_freeze_before_the_restart_is_found() {
        let panic = "[  812.512301] Kernel panic - not syncing: Fatal exception\n[  812.512400] Internal error: Oops: 96000005 [#1] PREEMPT SMP";
        let f = diagnose(&parse(&probe(
            &format!("{METADATA}\n{DATA}"),
            "key",
            "",
            panic,
        )));
        assert_eq!(
            titles(&f),
            vec![(Level::Error, "The phone crashed before this restart")]
        );
        assert!(
            f[0].detail
                .contains("\"Kernel panic - not syncing: Fatal exception\""),
            "{}",
            f[0].detail
        );

        let freeze = "[ 1023.000100] Watchdog bark! Now = 1023.000100\n[ 1023.010000] Causing a watchdog bite!";
        let f = diagnose(&parse(&probe(
            &format!("{METADATA}\n{DATA}"),
            "key",
            "",
            freeze,
        )));
        assert_eq!(
            titles(&f),
            vec![(Level::Error, "The phone froze before this restart")]
        );
        assert!(f[0].detail.contains("watchdog restarted the phone"));

        let hung = "[  300.000000] INFO: task kworker/u16:3:812 blocked for more than 120 seconds.";
        let f = diagnose(&parse(&probe(
            &format!("{METADATA}\n{DATA}"),
            "key",
            "",
            hung,
        )));
        assert_eq!(
            titles(&f),
            vec![(
                Level::Warning,
                "The kernel reported a stall before this restart"
            )]
        );
    }

    #[test]
    fn old_firmware_and_low_battery_in_the_recovery() {
        let mut s = parse(&probe(&format!("{METADATA}\n{DATA}"), "key", "", ""));
        s.props
            .insert("ro.boot.bootloader".into(), "G781BXXU4FVC2".into());
        s.props.insert("ro.boot.em.model".into(), "SM-G781B".into());
        s.battery = Some(9);
        let found = diagnose(&s);
        let t = titles(&found);
        assert!(
            t.contains(&(Level::Error, "The firmware is too old for Raito ROM")),
            "{t:?}"
        );
        assert!(
            t.contains(&(Level::Warning, "Battery is low (9%)")),
            "{t:?}"
        );
    }

    #[test]
    fn a_failed_last_install_is_read_as_aosp_writes_it() {
        let mut lines = probe(&format!("{METADATA}\n{DATA}"), "key", "", "");
        let at = lines.iter().position(|l| l == "==lastinstall").unwrap();
        lines.insert(at + 1, "/sideload/package.zip".into());
        lines.insert(at + 2, "0".into());
        let f = diagnose(&parse(&lines));
        assert_eq!(
            titles(&f),
            vec![(Level::Warning, "The last install in the recovery failed")]
        );
    }
}
