//! "Save a log": telefondan sorunu anlamaya yetecek kayıtları okur, kişisel bilgileri siler ve tek bir zip'e
//! yazar. Kullanıcı o dosyayı geliştiriciye kendisi gönderir; uygulama hiçbir yere bir şey göndermez.
//! Telefonda hiçbir şey değişmez: yalnızca okuyan komutlar çalışır. Root yalnızca kullanıcı isterse kullanılır
//! (modül listesi ve kernel günlüğü).

use crate::adb::Adb;
use crate::device::{self, Snapshot};
use regex::{Captures, Match, Regex};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Android açıkken okunanlar. Çift tırnak yok (Windows'ta argüman aktarımı); hata mesajları dosyaya girer.
const ANDROID: &[(&str, &str)] = &[
    ("getprop.txt", "getprop"),
    ("logcat.txt", "logcat -d -v threadtime -b main,system,crash"),
    // am_anr, am_crash, am_low_memory, am_kill ve benzerleri.
    ("events.txt", "logcat -d -v threadtime -b events"),
    ("kernel.txt", "dmesg 2>&1; true"),
    (
        "memory.txt",
        "cat /proc/meminfo; for f in /proc/pressure/memory /proc/pressure/cpu /proc/pressure/io /sys/block/zram0/disksize /sys/block/zram0/mm_stat; do echo; echo == $f; cat $f 2>&1; done; echo; dumpsys meminfo",
    ),
    (
        "cpu.txt",
        "dumpsys cpuinfo; echo; top -b -n 1 -m 40; echo; for c in /sys/devices/system/cpu/cpu[0-9]*; do echo ${c##*/} cur=$(cat $c/cpufreq/scaling_cur_freq 2>/dev/null) max=$(cat $c/cpufreq/scaling_max_freq 2>/dev/null) governor=$(cat $c/cpufreq/scaling_governor 2>/dev/null); done",
    ),
    (
        "thermal.txt",
        "dumpsys thermalservice; echo; for z in /sys/class/thermal/thermal_zone*; do echo $(cat $z/type 2>/dev/null) $(cat $z/temp 2>/dev/null); done",
    ),
    ("graphics.txt", "dumpsys gfxinfo"),
    ("battery.txt", "dumpsys battery"),
    ("storage.txt", "df -h; echo; dumpsys diskstats"),
    ("apps.txt", "pm list packages -3"),
    // Bu ve önceki açılışların çökme, donma ve yeniden başlama kayıtlarının listesi.
    ("dropbox.txt", "dumpsys dropbox 2>&1; true"),
    (
        "boot-reason.txt",
        "getprop sys.boot.reason; getprop ro.boot.bootreason; getprop persist.sys.boot.reason.history; getprop sys.system_server.start_count; true",
    ),
];

/// Recovery'de (adb orada root'tur) okunanlar: AOSP'nin standart yolları ve genel komutlar.
const RECOVERY: &[(&str, &str)] = &[
    ("getprop.txt", "getprop"),
    ("recovery.txt", "cat /tmp/recovery.log 2>&1; true"),
    (
        "last-install.txt",
        "ls -l /cache/recovery 2>&1; echo; cat /cache/recovery/last_log 2>&1; true",
    ),
    ("kernel.txt", "dmesg 2>&1; true"),
    ("logcat.txt", "logcat -d -v threadtime 2>&1; true"),
    ("mounts.txt", "cat /proc/mounts; echo; df -h 2>&1; true"),
    // Önceki açılışın çekirdek günlüğü (CONFIG_SEC_LOG_LAST_KMSG): çökme ya da donma burada görünür.
    ("last-kmsg.txt", "cat /proc/last_kmsg 2>&1; true"),
    // Skyward'ın kendi raporu (kişisel bilgileri kendisi siler) ve son üç açılışının çekirdek günlüğü.
    (
        "skyward-report.txt",
        "if [ -x /system/bin/skyward ]; then skyward report 2>&1; else echo This recovery is not Skyward.; fi; true",
    ),
    (
        "recovery-starts.txt",
        "for f in /cache/recovery/last_start*; do [ -f $f ] || continue; echo == $f; zcat $f 2>/dev/null || gzip -dc $f 2>&1; done; ls -l /cache/recovery/skyward-* 2>/dev/null; true",
    ),
    // /data bağlı değilse boş kalır.
    ("modules.txt", MODULES),
];

/// Root modülleri. Yalnızca okur; tırnak yok, çünkü Android'de `su -c '...'` içinde çalışır.
const MODULES: &str = "id; echo; echo == /data/adb; ls /data/adb 2>&1; echo; echo == modules; for m in /data/adb/modules/*; do [ -d $m ] || continue; s=on; [ -e $m/disable ] && s=off; [ -e $m/remove ] && s=removed-at-next-start; echo; echo module ${m##*/}: $s; grep -e ^name= -e ^version= -e ^versionCode= -e ^author= $m/module.prop 2>&1; for f in update system vendor zygisk webroot system.prop sepolicy.rule service.sh post-fs-data.sh; do [ -e $m/$f ] && echo has $f; done; done; echo; echo == boot scripts; ls -l /data/adb/post-fs-data.d /data/adb/service.d 2>&1; true";

/// Root alınamadığında modules.txt'nin başına yazılır ve kullanıcıya gösterilir.
pub const ROOT_DENIED: &str = "The root modules were not read: root was not given. If the phone has root, open the root manager, allow root for Shell (com.android.shell) and save the log again.";

/// Önceki kurulumların günlüklerinden kaç tanesi eklenir (en yeniler).
const APP_LOGS: usize = 3;

#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub files: usize,
    /// Silinen kişisel bilgi türleri ve kaç kez.
    pub removed: BTreeMap<&'static str, usize>,
    /// Root istendiyse: alınabildi mi.
    pub root: Option<bool>,
}

// ---------------------------------------------------------------------------------------------
// Kişisel bilgileri silme
// ---------------------------------------------------------------------------------------------

/// getprop'ta değeri kişisel olan özellikler.
fn is_private_prop(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "serial",
        "imei",
        "meid",
        "iccid",
        "imsi",
        "msisdn",
        "phone_number",
        "line1",
        "bt.addr",
        "macaddr",
        "mac_addr",
        "wifimac",
        "btmac",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// Sayaç, sürüm ve sıra numaralarını telefon numarasından ayırır: hane sayısı ve iki yanındaki karakterler.
fn is_phone(text: &str, m: &Match) -> bool {
    let number = m.as_str();
    let digits = number.chars().filter(char::is_ascii_digit).count();
    let gaps = number.contains([' ', '-']);
    if gaps && !(10..=14).contains(&digits) {
        return false;
    }
    if number.starts_with(['+', '%']) && !gaps {
        return true;
    }
    let mut before = text[..m.start()].chars().rev();
    let prev = before.next().unwrap_or(' ');
    // "OEM_HOOK_RAW[0512345678]" bir değerdir, "[05321234567]" bir liste.
    let indexed = prev == '['
        && before
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
    let next = text[m.end()..].chars().next().unwrap_or(' ');
    !(indexed
        || prev.is_alphanumeric()
        || "_+/.:#-".contains(prev)
        || next.is_alphanumeric()
        || "_.:/-".contains(next))
}

pub struct Redactor {
    /// Tam olarak bilinen gizli değerler (seri numarası vb.).
    secrets: Vec<String>,
    rules: Vec<(Regex, &'static str)>,
    pub removed: BTreeMap<&'static str, usize>,
}

impl Redactor {
    pub fn new(serial: &str, getprop: &str) -> Self {
        let lines: Vec<&str> = getprop.lines().collect();
        let mut secrets: Vec<String> = device::parse_getprop(&lines)
            .into_iter()
            .filter(|(k, v)| is_private_prop(k) && v.trim().len() >= 4)
            .map(|(_, v)| v.trim().to_string())
            .collect();
        if serial.len() >= 4 {
            secrets.push(serial.to_string());
        }
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        secrets.dedup();
        let rule = |re: &str, label| (Regex::new(re).expect("regex"), label);
        Redactor {
            secrets,
            rules: vec![
                rule(
                    r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}",
                    "e-mail addresses",
                ),
                // ICCID (SIM kart numarası) 89 ile başlar; 15 haneli IMEI/IMSI kuralından önce.
                rule(r"\b89\d{16,18}\b", "SIM card numbers"),
                rule(r"\b\d{15}\b", "IMEI / IMSI numbers"),
                rule(r"(?i)\b[0-9a-f]{2}(?::[0-9a-f]{2}){5}\b", "MAC addresses"),
                // Wi-Fi hizmeti ağı "<adres>:<ağ adı>" diye yazar; adres yukarıda <mac> oldu.
                rule(r"(<mac>:)()<.+>", "Wi-Fi names"),
                rule(
                    r"(?i)\b((?:tel|sms|smsto|mmsto):)(?:%2B|[+(])?\d[\d ()*-]{3,}[\d*]",
                    "phone numbers",
                ),
                rule(
                    r#"(?i)(\\?"(?:phone_?|mobile_?)?number\\?" ?: ?\\?")[+\d][\d ()-]{5,}"#,
                    "phone numbers",
                ),
                rule(r"(?:\+|%2B)\d{8,15}\b", "phone numbers"),
                // Boşluklu yazım: "+90 532 123 45 67", "0532 123 45 67", "(555) 123-4567".
                rule(
                    r"\+\d{1,3}(?:[ -]\(?\d{2,4}\)?){3,5}|\b0\d{3} \d{3} \d{2} ?\d{2}\b|\(\d{3}\) ?\d{3}-\d{4}\b",
                    "phone numbers",
                ),
                // Ülke kodu olmadan, baştaki 0 ile.
                rule(r"\b0[1-9]\d{8,9}\b", "phone numbers"),
                rule(
                    r#"(?i)\b(ssid|wifi ?name)(\s*[=:]\s*)("[^"]*"|[^\s,;}\]]+)"#,
                    "Wi-Fi names",
                ),
                rule(
                    r"\b(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?:25[0-5]|2[0-4]\d|1?\d?\d)){3}\b",
                    "IP addresses",
                ),
            ],
            removed: BTreeMap::new(),
        }
    }

    pub fn clean(&mut self, text: &str) -> String {
        let mut out = text.to_string();
        for secret in &self.secrets {
            let n = out.matches(secret.as_str()).count();
            if n > 0 {
                out = out.replace(secret.as_str(), "<serial>");
                *self
                    .removed
                    .entry("serial numbers and device ids")
                    .or_default() += n;
            }
        }
        for (re, label) in &self.rules {
            let mut n = 0;
            let replaced = re.replace_all(&out, |c: &Captures| {
                let whole = &c[0];
                match *label {
                    "IP addresses" if ["127.0.0.1", "0.0.0.0"].contains(&whole) => {
                        whole.to_string()
                    }
                    // Bilinen bir alanda (tel:, "number":) her numara silinir, yoksa yalnız numaraya benzeyen.
                    "phone numbers"
                        if c.get(1).is_none() && !is_phone(&out, &c.get(0).unwrap()) =>
                    {
                        whole.to_string()
                    }
                    "phone numbers" => {
                        n += 1;
                        format!("{}<phone>", c.get(1).map_or("", |m| m.as_str()))
                    }
                    "Wi-Fi names" => {
                        n += 1;
                        format!("{}{}<wifi>", &c[1], &c[2])
                    }
                    _ => {
                        n += 1;
                        let tag = match *label {
                            "e-mail addresses" => "<email>",
                            "SIM card numbers" => "<iccid>",
                            "IMEI / IMSI numbers" => "<imei>",
                            "MAC addresses" => "<mac>",
                            _ => "<ip>",
                        };
                        tag.to_string()
                    }
                }
            });
            if n > 0 {
                out = replaced.into_owned();
                *self.removed.entry(label).or_default() += n;
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Toplama
// ---------------------------------------------------------------------------------------------

fn shell(adb: &Adb, command: &str) -> String {
    match adb.output(&["shell", command]) {
        Ok((_, text)) => text,
        Err(e) => format!("adb could not be started: {e}\n"),
    }
}

/// Ekranda gösterilen telefon bilgisi ve sağlık kontrolü, düz metin.
pub fn status_text(s: &Snapshot) -> String {
    let mut out = String::new();
    for (k, v) in device::summary(s) {
        out.push_str(&format!("{k:<17} {v}\n"));
    }
    out.push_str(&device::findings_text(&device::diagnose(s)));
    out
}

/// En yeni önce, bu uygulamanın kurulum günlükleri.
fn app_logs(dir: &Path) -> Vec<PathBuf> {
    let mut logs: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.starts_with("raito-kernel-uploader-") && n.ends_with(".log"))
        })
        .collect();
    logs.sort();
    logs.reverse();
    logs.truncate(APP_LOGS);
    logs
}

fn readme(
    state: &str,
    files: &[String],
    removed: &BTreeMap<&'static str, usize>,
    root: Option<bool>,
) -> String {
    let mut out = format!(
        "Log saved by Raito Kernel Uploader {} with the phone in {}.\n\
         Only commands that read were run; nothing on the phone was changed.\n\n\
         Files:\n",
        env!("CARGO_PKG_VERSION"),
        if state == "recovery" {
            "its recovery"
        } else {
            "Android"
        }
    );
    for f in files {
        out.push_str(&format!("  {f}\n"));
    }
    match root {
        Some(true) => out.push_str("\nRoot was used to read modules.txt and kernel.txt.\n"),
        Some(false) => out.push_str(&format!("\n{ROOT_DENIED}\n")),
        None => {}
    }
    out.push_str("\nRemoved before saving (replaced with <serial>, <imei>, <email>, <phone>, <mac>, <wifi>, <ip>, <iccid>):\n");
    if removed.is_empty() {
        out.push_str("  nothing was found\n");
    }
    for (what, n) in removed {
        out.push_str(&format!("  {what}: {n}\n"));
    }
    out.push_str(
        "\napps.txt lists the installed apps and logcat.txt may still name apps you used. \
         Read the files before sending them if that matters to you.\n",
    );
    out
}

/// Telefonu okur ve `dir` içine `raito-log-<telefonun saati>.zip` yazar. `progress(metin, oran)`.
pub fn save(
    adb: &Adb,
    serial: &str,
    state: &str,
    dir: &Path,
    logs_dir: &Path,
    use_root: bool,
    mut progress: impl FnMut(&str, f32),
) -> Result<Saved, String> {
    let items = match state {
        "device" => ANDROID,
        "recovery" => RECOVERY,
        "sideload" => {
            return Err("In sideload mode the phone only accepts a zip; nothing can be read. Start Android or the recovery menu.".into());
        }
        other => {
            return Err(format!(
                "The phone is in '{other}' mode and cannot be read."
            ));
        }
    };
    let total = items.len() + 2;
    progress("Reading the phone", 0.0);
    let getprop = shell(adb, "getprop");
    if getprop.trim().is_empty() {
        return Err("The phone did not answer. Unlock it and try again.".into());
    }
    let mut redactor = Redactor::new(serial, &getprop);

    let mut entries: Vec<(String, String)> = Vec::new();
    let summary = if state == "device" {
        status_text(&device::parse_snapshot(
            &shell(adb, device::STATUS_PROBE)
                .lines()
                .map(String::from)
                .collect::<Vec<_>>(),
        ))
    } else {
        let mut snapshot = crate::recovery::parse(
            &shell(adb, crate::recovery::RECOVERY_STATUS_PROBE)
                .lines()
                .map(String::from)
                .collect::<Vec<_>>(),
        );
        // Okuma yarıda kaldıysa model ve firmware yine de görünsün.
        if !snapshot.answered() {
            snapshot.props = device::parse_getprop(&getprop.lines().collect::<Vec<_>>());
        }
        crate::recovery::text(&snapshot)
    };
    entries.push(("phone.txt".into(), redactor.clean(&summary)));
    // Recovery'de adb zaten root'tur; modüller oradaki listede.
    let mut root = None;
    if use_root && state == "device" {
        progress(
            "Reading the root modules (allow root on the phone if asked)",
            0.0,
        );
        let text = shell(adb, &format!("su -c '{MODULES}'"));
        let given = text.contains("uid=0");
        let text = if given {
            text
        } else {
            format!("{ROOT_DENIED}\n\n{text}")
        };
        entries.push(("modules.txt".into(), redactor.clean(&text)));
        root = Some(given);
    }
    for (i, (name, command)) in items.iter().enumerate() {
        progress(&format!("Reading {name}"), (i + 1) as f32 / total as f32);
        let text = if *name == "getprop.txt" {
            getprop.clone()
        } else if *name == "kernel.txt" && root == Some(true) {
            shell(adb, "su -c 'dmesg'")
        } else {
            shell(adb, command)
        };
        entries.push(((*name).to_string(), redactor.clean(&text)));
    }
    for log in app_logs(logs_dir) {
        if let (Some(name), Ok(text)) = (
            log.file_name().and_then(OsStr::to_str),
            fs::read_to_string(&log),
        ) {
            entries.push((format!("app-logs/{name}"), redactor.clean(&text)));
        }
    }

    progress("Writing the zip", (total - 1) as f32 / total as f32);
    let stamp = shell(adb, "date +%Y%m%d-%H%M%S");
    let stamp = stamp.trim();
    let stamp = if stamp.len() == 15 && stamp.chars().all(|c| c.is_ascii_digit() || c == '-') {
        stamp.to_string()
    } else {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .to_string()
    };
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("raito-log-{stamp}.zip"));
    let names: Vec<String> = entries.iter().map(|(n, _)| n.clone()).collect();
    let note = readme(state, &names, &redactor.removed, root);
    write_zip(
        &path,
        std::iter::once(("README.txt".to_string(), note)).chain(entries),
    )
    .map_err(|e| format!("{}: {e}", path.display()))?;
    progress("Saved", 1.0);
    Ok(Saved {
        path,
        files: names.len() + 1,
        removed: redactor.removed,
        root,
    })
}

fn write_zip(
    path: &Path,
    entries: impl IntoIterator<Item = (String, String)>,
) -> std::io::Result<()> {
    let mut w = zip::ZipWriter::new(File::create(path)?);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in entries {
        w.start_file(name, opts).map_err(std::io::Error::other)?;
        w.write_all(text.as_bytes())?;
    }
    w.finish().map_err(std::io::Error::other)?;
    Ok(())
}

/// Tam `adb bugreport`: Android'in kendi raporu, 2–3 dakika sürer. Kişisel bilgiler silinmez.
pub fn bugreport(adb: &Adb, dir: &Path, mut on_text: impl FnMut(&str)) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let before: Vec<PathBuf> = bugreports(dir);
    let rc = adb
        .captured(&[OsStr::new("bugreport"), dir.as_os_str()], |t| on_text(t))
        .map_err(|e| format!("adb could not be started: {e}"))?;
    let made = bugreports(dir).into_iter().find(|p| !before.contains(p));
    match (rc, made) {
        (_, Some(path)) => Ok(path),
        (0, None) => Err(format!(
            "adb bugreport finished, but no report file appeared in {}.",
            dir.display()
        )),
        (rc, None) => Err(format!(
            "adb bugreport failed (exit code {rc}). Unlock the phone and try again."
        )),
    }
}

/// adb'nin indirdiği rapor zip'leri. Adı telefona göre değişir: AOSP `bugreport-<cihaz>-<sürüm>-<tarih>.zip`,
/// Samsung `dumpstate-<tarih>.zip` yazar. Bu yüzden klasördeki her zip sayılır; kendi `raito-log-*.zip`
/// dosyalarımız hariç.
fn bugreports(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.ends_with(".zip") && !n.starts_with("raito-log"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GETPROP: &str = "[ro.serialno]: [RF8R00TEST1]\n[ro.boot.serialno]: [c0ffee12]\n[ril.serialnumber]: [R58N1TEST]\n[ro.boot.bootloader]: [G780GXXSHEYJ1]\n[persist.sys.timezone]: [Europe/Istanbul]\n";

    #[test]
    fn personal_data_is_removed() {
        let mut r = Redactor::new("RF8R00TEST1", GETPROP);
        let text = "serial RF8R00TEST1 boot c0ffee12 ril R58N1TEST\n\
                    Account {name=someone@example.com, type=com.google}\n\
                    imei=490154203237518 iccid 8990011234567890123\n\
                    wlan0 addr 3c:5a:b4:01:02:03 SSID: \"Home Wifi 5G\", BSSID: aa:bb:cc:dd:ee:ff\n\
                    ssid=Office call from +905551234567 dns 192.168.1.1 lo 127.0.0.1\n\
                    kernel 4.19.325 at 12-19 16:58:01.120 pid 1402 uptime +12m30s bl G780GXXSHEYJ1";
        let out = r.clean(text);
        for gone in [
            "RF8R00TEST1",
            "c0ffee12",
            "R58N1TEST",
            "someone@example.com",
            "490154203237518",
            "8990011234567890123",
            "3c:5a:b4:01:02:03",
            "Home Wifi",
            "Office",
            "+905551234567",
            "192.168.1.1",
        ] {
            assert!(!out.contains(gone), "{gone} left in:\n{out}");
        }
        for kept in [
            "127.0.0.1",
            "4.19.325",
            "12-19 16:58:01.120",
            "pid 1402",
            "+12m30s",
            "G780GXXSHEYJ1",
        ] {
            assert!(out.contains(kept), "{kept} lost in:\n{out}");
        }
        assert!(
            out.contains("SSID: <wifi>") && out.contains("ssid=<wifi>"),
            "{out}"
        );
        assert_eq!(r.removed["serial numbers and device ids"], 3);
        assert_eq!(r.removed["e-mail addresses"], 1);
        assert_eq!(r.removed["MAC addresses"], 2);
        assert_eq!(r.removed["Wi-Fi names"], 2);
        // Bootloader ve saat dilimi kişisel değildir.
        assert!(
            !r.secrets
                .iter()
                .any(|s| s.contains("G780G") || s.contains("Istanbul"))
        );
    }

    #[test]
    fn numbers_and_names_without_a_label_are_removed() {
        for (line, gone) in [
            ("no match for: aa:bb:cc:11:22:33:<Home Wifi 5G>", "Home"),
            (
                "EAPOL RX: SA:aa:bb:cc:11:22:33 DA:aa:bb:cc:44:55:66",
                "44:55",
            ),
            ("call from 05321234567, ended", "0532"),
            ("numbers [05321234567, 05339876543]", "053"),
            ("dial 0532 123 45 67 now", "0532"),
            ("dial +90 532 123 45 67 now", "532"),
            ("dial (555) 123-4567 now", "4567"),
            ("open tel:5321234567", "532"),
            ("open sms:%2B905321234567", "532"),
            (r#"{"number":"5321234567"}"#, "532"),
            (r#"{\"phone_number\":\"5321234567\"}"#, "532"),
        ] {
            let out = Redactor::new("RF8R00TEST1", "").clean(line);
            assert!(!out.contains(gone), "{gone} left in: {out}");
        }
        for line in [
            "RILJ: [0123]> OEM_HOOK_RAW[0512345678] [PHONE0]",
            "offset +12 200 30 40 end",
            "time 0512345678.123 delta",
            "id 0x0512345678 seq a-0512345678",
            r#"{"number":"12"}"#,
        ] {
            assert_eq!(Redactor::new("RF8R00TEST1", "").clean(line), line);
        }
    }

    #[test]
    fn readme_lists_what_was_removed() {
        let mut removed = BTreeMap::new();
        removed.insert("e-mail addresses", 2);
        let text = readme(
            "device",
            &["phone.txt".into(), "logcat.txt".into()],
            &removed,
            None,
        );
        assert!(text.contains("in Android"));
        assert!(!text.contains("oot"), "{text}");
        assert!(text.contains("  logcat.txt\n"));
        assert!(text.contains("e-mail addresses: 2"));
        assert!(readme("recovery", &[], &BTreeMap::new(), None).contains("nothing was found"));
        assert!(readme("device", &[], &removed, Some(true)).contains("Root was used"));
        assert!(readme("device", &[], &removed, Some(false)).contains("allow root for Shell"));
    }

    #[test]
    fn module_script_fits_in_su_quotes_and_only_reads() {
        assert!(!MODULES.contains('\'') && !MODULES.contains('"'));
        for word in [" rm ", " mv ", " cp ", "ksud", "touch", "setprop", "chmod"] {
            assert!(!MODULES.contains(word), "{word}");
        }
    }
}
