//! Sahte bir adb ile uçtan uca akış testleri (yalnızca Unix; sahte adb bir bash betiği).
//!
//! Sahte adb, durumunu bir klasördeki dosyalardan okur ve her çağrıyı `log` dosyasına yazar. Böylece
//! install.ps1 ile aynı adb komutlarının aynı sırayla çağrıldığı doğrulanır.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const FAKE_ADB: &str = r#"#!/bin/bash
D="$FAKE_ADB_DIR"
echo "$*" >> "$D/log"
state=$(cat "$D/state" 2>/dev/null)
case "$1" in
  version) echo "Android Debug Bridge version 1.0.41 (fake)";;
  devices)
    echo "List of devices attached"
    if [ -f "$D/devices" ]; then cat "$D/devices"; elif [ -n "$state" ]; then printf 'R58N1\t%s\n' "$state"; fi;;
  get-state)
    if [ -n "$state" ]; then echo "$state"; else echo "error: no devices/emulators found" >&2; exit 1; fi;;
  shell)
    case "$2" in
      "getprop ro.boot.bootloader") cat "$D/bootloader";;
      "dumpsys battery") echo "  level: 80";;
      cat*capacity) echo 80;;
      if*) cat "$D/recovery_kind";;
      "twrp sideload; echo rc=\$?") echo sideload > "$D/state"; echo "rc=0";;
    esac;;
  reboot) echo "$2" > "$D/state";;
  sideload)
    [ -f "$2" ] || exit 9
    exit "$(cat "$D/sideload_rc" 2>/dev/null || echo 0)";;
  kill-server|start-server) ;;
esac
"#;

struct Fixture {
    dir: PathBuf,
    zip: PathBuf,
    adb: PathBuf,
}

impl Fixture {
    fn new(name: &str, state: &str, bootloader: &str, recovery_kind: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rku-it-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let adb = dir.join("adb");
        fs::write(&adb, FAKE_ADB).unwrap();
        fs::set_permissions(&adb, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("state"), state).unwrap();
        fs::write(dir.join("bootloader"), bootloader).unwrap();
        fs::write(dir.join("recovery_kind"), recovery_kind).unwrap();

        // Küçük ama gerçek bir zip başlığı taşıyan dosya ve doğru .sha256'sı.
        let zip = dir.join("S20FE-OneUI9-test.zip");
        fs::write(&zip, b"PK\x03\x04 test payload").unwrap();
        let hash = sha256_hex(&zip);
        fs::write(
            dir.join("S20FE-OneUI9-test.zip.sha256"),
            format!("{hash}  S20FE-OneUI9-test.zip\n"),
        )
        .unwrap();
        Fixture { dir, zip, adb }
    }

    fn run(&self, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_raito-kernel-uploader"))
            .arg("--adb")
            .arg(&self.adb)
            .arg("--no-color")
            .arg("--zip")
            .arg(&self.zip)
            .args(extra)
            .env("FAKE_ADB_DIR", &self.dir)
            .env("RAITO_UPLOADER_TIME_SCALE", "0.01")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.dir.join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn sha256_hex(path: &Path) -> String {
    let out = Command::new("sha256sum").arg(path).output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn android_to_skyward_happy_path() {
    let f = Fixture::new("happy", "device", "G780GXXSFEYC1", "skyward");
    let out = f.run(&[]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("==> Checksum OK"), "{text}");
    assert!(
        text.contains("==> Model OK: SM-G780G (G780GXXSFEYC1)"),
        "{text}"
    );
    assert!(text.contains("==> Rebooting to recovery"), "{text}");
    assert!(
        text.contains("==> Starting ADB sideload mode in Skyward"),
        "{text}"
    );
    assert!(
        text.contains("Skyward now shows its sideload page"),
        "{text}"
    );
    assert!(text.contains("==> Done."), "{text}");

    // install.ps1 ile aynı komut sırası (adb devices / version / dumpsys ekler hariç).
    let log: Vec<String> = f
        .log()
        .into_iter()
        .filter(|l| l != "devices" && l != "version" && !l.contains("dumpsys"))
        .collect();
    // Uygulama yolu canonicalize eder (macOS: /var -> /private/var), beklenen yol da öyle olmalı.
    let zip = std::fs::canonicalize(&f.zip).unwrap().display().to_string();
    let expected_start = [
        "get-state",
        "shell getprop ro.boot.bootloader",
        "reboot recovery",
        "get-state",
    ];
    assert_eq!(&log[..4], &expected_start, "{log:?}");
    assert!(
        log.iter()
            .any(|l| l.starts_with("shell if [ -x /system/bin/skyward ]"))
    );
    assert!(log.contains(&"shell twrp sideload; echo rc=$?".to_string()));
    assert_eq!(log.last().unwrap(), &format!("sideload {zip}"));
}

#[test]
fn orangefox_leaves_sideload_screen_after_install() {
    let f = Fixture::new("fox", "recovery", "G781BXXU9FXA1", "orangefox");
    let out = f.run(&[]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("Starting ADB sideload mode in OrangeFox/TWRP"),
        "{text}"
    );
    assert!(
        text.contains("==> Install finished; leaving the sideload screen"),
        "{text}"
    );
    assert_eq!(f.log().last().unwrap(), "reboot recovery");
}

#[test]
fn unsupported_model_is_refused() {
    let f = Fixture::new("model", "device", "G781UXXU5", "skyward");
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text.contains("ERROR: This phone reports bootloader 'G781UXXU5'. Only SM-G780G and SM-G781B are supported."),
        "{text}"
    );
    assert!(!f.log().iter().any(|l| l.starts_with("reboot")));
}

#[test]
fn checksum_mismatch_stops_before_phone() {
    let f = Fixture::new("sha", "device", "G780GXXSFEYC1", "skyward");
    fs::write(
        f.dir.join("S20FE-OneUI9-test.zip.sha256"),
        format!("{}  S20FE-OneUI9-test.zip\n", "0".repeat(64)),
    )
    .unwrap();
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text.contains("ERROR: Checksum mismatch. The download is corrupt; download it again."),
        "{text}"
    );
    assert!(!f.log().iter().any(|l| l == "get-state"));
}

#[test]
fn missing_checksum_file_is_reported() {
    let f = Fixture::new("nosha", "device", "G780GXXSFEYC1", "skyward");
    fs::remove_file(f.dir.join("S20FE-OneUI9-test.zip.sha256")).unwrap();
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(text.contains("ERROR: Checksum file not found:"), "{text}");
    assert!(
        text.contains("(download it from the same release)"),
        "{text}"
    );
}

#[test]
fn failed_transfer_never_says_done() {
    let f = Fixture::new("rc", "recovery", "G780GXXSFEYC1", "skyward");
    fs::write(f.dir.join("sideload_rc"), "1").unwrap();
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text.contains(
            "The transfer did not finish (adb exit code 1). Do not restart into the system."
        ),
        "{text}"
    );
    assert!(!text.contains("==> Done."), "{text}");
}

#[test]
fn no_phone_found() {
    let f = Fixture::new("none", "", "G780GXXSFEYC1", "skyward");
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text.contains("ERROR: No phone found. Enable USB debugging"),
        "{text}"
    );
}

#[test]
fn more_than_one_device_is_refused() {
    let f = Fixture::new("multi", "device", "G780GXXSFEYC1", "skyward");
    fs::write(
        f.dir.join("devices"),
        "R58N1\tdevice\nemulator-5554\tdevice\n",
    )
    .unwrap();
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text.contains("More than one Android device is connected"),
        "{text}"
    );
}

#[test]
fn not_a_zip_is_refused() {
    let f = Fixture::new("notzip", "device", "G780GXXSFEYC1", "skyward");
    fs::write(&f.zip, b"this is not a zip").unwrap();
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(text.contains("is not a zip file"), "{text}");
}
