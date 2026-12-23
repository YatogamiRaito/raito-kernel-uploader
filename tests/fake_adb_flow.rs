//! Sahte bir adb ile uçtan uca akış testleri (examples/fake_adb.rs; cargo test onu da derler).
//!
//! Sahte adb, durumunu bir klasördeki dosyalardan okur ve her çağrıyı `log` dosyasına yazar. Böylece
//! install.ps1 ile aynı adb komutlarının aynı sırayla çağrıldığı doğrulanır.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// target/<profil>/examples/fake_adb. Yol uygulamanın exe'sinden bulunur: testin kendi exe'si Cargo sürümüne göre
/// target/<profil>/deps ya da target/<profil>/build/<paket>/<kimlik>/deps altında olabilir.
fn fake_adb() -> PathBuf {
    let adb = Path::new(env!("CARGO_BIN_EXE_raito-kernel-uploader"))
        .parent()
        .unwrap()
        .join("examples")
        .join(format!("fake_adb{}", std::env::consts::EXE_SUFFIX));
    assert!(adb.is_file(), "{} is missing", adb.display());
    adb
}

/// Yayındaki zip'in firmware satırları (2026.12.18).
const UPDATER_SCRIPT: &str = r#"is_substring("G780GXX", getprop("ro.boot.bootloader")) && verify_no_downgrade(getprop("ro.boot.bootloader"), "G780GXXU3DVK5") && abort("E3003: This package requires Android 13 firmware.");
is_substring("G781BXX", getprop("ro.boot.bootloader")) && verify_no_downgrade(getprop("ro.boot.bootloader"), "G781BXXU4GVK6") && abort("E3003: This package requires Android 13 firmware.");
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
        let adb = fake_adb();
        fs::write(dir.join("state"), state).unwrap();
        fs::write(dir.join("bootloader"), bootloader).unwrap();
        fs::write(dir.join("recovery_kind"), recovery_kind).unwrap();

        // Varsayılan telefon: Raito ROM, kernel seviyesi sürümünkiyle aynı (2026-09), /data dolu.
        fs::write(
            dir.join("android_probe"),
            "ro.unica.version=3.2.1-2026.12.15\nro.unica.device=r8q\nro.raito.thermal_profiles=1\nro.build.version.release=17\n",
        )
        .unwrap();

        // Gerçek bir zip: kökünde boot.img (başlık v2, Android 16.0.0, 2026-09) ve OTA metadata'sı.
        let zip = dir.join("S20FE-OneUI9-test.zip");
        let f = Fixture { dir, zip, adb };
        f.set_recovery(2026, 9, "used");
        f.write_zip(Some((2026, 9)));
        f.set_outcome("script ended with 0", "script succeeded: result was [ ]");
        fs::write(
            f.dir.join("booted_probe"),
            "ro.unica.version=3.2.1-2026.12.24\nro.unica.device=r8q\nro.raito.thermal_profiles=1\nro.build.version.release=17\n",
        )
        .unwrap();
        f
    }

    /// Kurulumdan sonra recovery'de okunan kayıt: Skyward'ın zaman çizelgesi ya da OrangeFox'un günlüğü.
    fn set_outcome(&self, outcome: &str, script: &str) {
        let kind = fs::read_to_string(self.dir.join("recovery_kind")).unwrap();
        let size = fs::metadata(&self.zip).unwrap().len();
        let text = if kind == "skyward" {
            let mark = if outcome.ends_with(" 0") {
                ""
            } else {
                "unfinished"
            };
            format!(
                "==timeline\n{{\n  \"started_unix_ms\": 1766500000000,\n  \"package_bytes\": {size},\n  \"outcome\": \"{outcome}\",\n\n==mark\n{mark}\n==script\n{script}\n==log\n"
            )
        } else {
            format!("==timeline\n\n==mark\n==script\n==log\n{script}\n")
        };
        fs::write(self.dir.join("outcome"), text).unwrap();
        fs::write(
            self.dir.join("outcome_before"),
            "==timeline\n\n==mark\n==script\n==log\n",
        )
        .unwrap();
    }

    /// Zip'i yeniden yazar ve .sha256'sını günceller. `None`: boot.img'siz zip.
    fn write_zip(&self, boot_patch: Option<(u32, u32)>) {
        self.write_zip_with_script(boot_patch, UPDATER_SCRIPT);
    }

    fn write_zip_with_script(&self, boot_patch: Option<(u32, u32)>, script: &str) {
        let mut w = zip::ZipWriter::new(fs::File::create(&self.zip).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        if let Some((y, m)) = boot_patch {
            w.start_file("boot.img", opts).unwrap();
            w.write_all(&boot_header(y, m)).unwrap();
            w.write_all(&[0u8; 4096]).unwrap();
        }
        w.start_file("META-INF/com/google/android/updater-script", opts)
            .unwrap();
        w.write_all(script.as_bytes()).unwrap();
        w.start_file("META-INF/com/android/metadata", opts).unwrap();
        w.write_all(b"ota-type=BLOCK\npost-sdk-level=17\npre-device=r8q\n")
            .unwrap();
        w.finish().unwrap();
        let hash = sha256_hex(&self.zip);
        fs::write(
            self.dir.join("S20FE-OneUI9-test.zip.sha256"),
            format!("{hash}  S20FE-OneUI9-test.zip\n"),
        )
        .unwrap();
    }

    /// Recovery'de okunan boot bölümü başlığı ve /data durumu.
    fn set_recovery(&self, year: u32, month: u32, data: &str) {
        let hex: String = boot_header(year, month)
            .iter()
            .map(|b| format!("{b:02x} "))
            .collect();
        fs::write(
            self.dir.join("recovery_probe"),
            format!("boot={hex}\ndata={data}\n"),
        )
        .unwrap();
    }

    fn set_android(&self, probe: &str) {
        fs::write(self.dir.join("android_probe"), probe).unwrap();
    }

    fn run(&self, extra: &[&str]) -> Output {
        self.run_with_answers(extra, "")
    }

    /// `answers`: sorulara sırayla yazılacak satırlar. Boşsa stdin hemen biter (cevap yok).
    fn run_with_answers(&self, extra: &[&str], answers: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_raito-kernel-uploader"))
            .args(["--lang", "en"])
            .arg("--adb")
            .arg(&self.adb)
            .arg("--no-color")
            .arg("--no-update-check")
            .arg("--zip")
            .arg(&self.zip)
            .args(extra)
            .env("FAKE_ADB_DIR", &self.dir)
            .env("RAITO_UPLOADER_TIME_SCALE", "0.01")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Uygulama soru sormadan durduysa boru kapalı olabilir; önemli değil.
        let _ = child.stdin.take().unwrap().write_all(answers.as_bytes());
        child.wait_with_output().unwrap()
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

/// boot.img başlığı v2: Android 16.0.0 ve verilen güvenlik yaması seviyesi.
fn boot_header(year: u32, month: u32) -> Vec<u8> {
    let os = (16u32 << 14) << 11;
    let v = os | ((year - 2000) << 4) | month;
    let mut h = vec![0u8; 64];
    h[..8].copy_from_slice(b"ANDROID!");
    h[40..44].copy_from_slice(&2u32.to_le_bytes());
    h[44..48].copy_from_slice(&v.to_le_bytes());
    h
}

fn sha256_hex(path: &Path) -> String {
    Sha256::digest(fs::read(path).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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
    assert!(text.contains("==> Done. The recovery installed"), "{text}");

    // install.ps1 ile aynı komut sırası (adb devices / version / dumpsys ekler hariç).
    let log: Vec<String> = f
        .log()
        .into_iter()
        .filter(|l| l != "devices" && l != "version" && !l.contains("dumpsys"))
        .collect();
    // Uygulama yolu canonicalize eder (macOS: /var -> /private/var), beklenen yol da öyle olmalı.
    // Windows'ta canonicalize'ın eklediği `\\?\` öneki adb'ye verilmez.
    let zip = std::fs::canonicalize(&f.zip).unwrap().display().to_string();
    let zip = zip.trim_start_matches(r"\\?\");
    assert_eq!(log[0], "get-state", "{log:?}");
    assert_eq!(log[1], "shell getprop ro.boot.bootloader", "{log:?}");
    assert!(log[2].starts_with("shell for p in "), "{log:?}");
    assert_eq!(log[3], "reboot recovery", "{log:?}");
    assert_eq!(log[4], "get-state", "{log:?}");
    assert!(text.contains("Firmware OK: G780GXXSFEYC1"), "{text}");
    assert!(
        text.contains("Format Data: not needed, your apps and data are kept"),
        "{text}"
    );
    // Kernel seviyesi, sideload başlamadan önce okunur.
    let probe = log
        .iter()
        .position(|l| l.starts_with("shell b=/dev/block/"))
        .expect("recovery probe");
    let sideload = log
        .iter()
        .position(|l| l == "shell twrp sideload; echo rc=$?")
        .unwrap();
    assert!(probe < sideload, "{log:?}");
    assert!(
        log.iter()
            .any(|l| l.starts_with("shell if [ -x /system/bin/skyward ]"))
    );
    assert!(log.contains(&"shell twrp sideload; echo rc=$?".to_string()));
    // Sonuç gönderimden önce de okunur, sonra telefon Android'e başlatılır ve açılan ROM yazılır.
    let sent = log
        .iter()
        .position(|l| *l == format!("sideload {zip}"))
        .unwrap();
    let reads: Vec<usize> = (0..log.len())
        .filter(|i| log[*i].starts_with("shell echo ==timeline"))
        .collect();
    assert!(reads.iter().any(|i| *i < sideload), "{log:?}");
    assert!(reads.iter().any(|i| *i > sent), "{log:?}");
    assert!(log[sent..].contains(&"reboot".to_string()), "{log:?}");
    assert!(
        text.contains("Android has started: Raito ROM 3.2.1-2026.12.24 is running (before: Raito ROM 3.2.1-2026.12.15)."),
        "{text}"
    );
}

/// Kayıt başarısız diyorsa uygulama da öyle der ve telefonu başlatmaz.
#[test]
fn a_failed_install_is_never_called_done() {
    for (name, code, expected) in [
        (
            "e1001",
            "E1001: Failed to update system image.",
            "Do not restart into the system",
        ),
        (
            "e3004",
            "E3004: This package is for \"r8q\" devices.",
            "the system on the phone is unchanged",
        ),
    ] {
        let f = Fixture::new(name, "device", "G780GXXSFEYC1", "skyward");
        f.set_outcome("script ended with 7", &format!("script aborted: {code}"));
        let out = f.run(&[]);
        let text = stdout(&out);
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(text.contains(code) && text.contains(expected), "{text}");
        assert!(!text.contains("==> Done."), "{text}");
        assert!(!f.log().contains(&"reboot".to_string()), "{:?}", f.log());
    }
}

/// Recovery'nin kaydı yoksa ya da eskiyse sonuç uydurulmaz ve telefon başlatılmaz.
#[test]
fn an_unreadable_result_is_not_a_success() {
    for (name, stale) in [("nolog", false), ("stale", true)] {
        let f = Fixture::new(name, "device", "G780GXXSFEYC1", "skyward");
        if stale {
            fs::copy(f.dir.join("outcome"), f.dir.join("outcome_before")).unwrap();
        } else {
            fs::write(
                f.dir.join("outcome"),
                "==timeline\n\n==mark\n==script\n==log\n",
            )
            .unwrap();
        }
        let out = f.run(&[]);
        let text = stdout(&out);
        assert!(out.status.success(), "{text}");
        assert!(
            text.contains("the recovery's result could not be read here"),
            "{text}"
        );
        assert!(!text.contains("==> Done."), "{text}");
        assert!(!f.log().contains(&"reboot".to_string()), "{:?}", f.log());
    }
}

#[test]
fn a_zip_that_refuses_the_model_stops_before_the_reboot() {
    let f = Fixture::new("zipmodel", "device", "G781NKSU5HXA1", "skyward");
    let script = r#"getprop("ro.boot.em.model") == "SM-G780G" || getprop("ro.boot.em.model") == "SM-G781B" || abort("E3004: ...");"#;
    f.write_zip_with_script(Some((2026, 9)), script);
    let out = f.run(&[]);
    assert_stopped(
        &f,
        &out,
        "This release is not for the SM-G781N: the zip accepts only SM-G780G, SM-G781B",
    );
    assert!(!rebooted(&f));
}

/// Temiz kurulumda USB hata ayıklama kapalıdır: telefon başlatılır ama açılışı beklenmez.
#[test]
fn a_clean_install_is_not_followed_into_android() {
    let f = Fixture::new("cleanend", "recovery", "G780GXXSFEYC1", "skyward");
    f.set_recovery(2026, 9, "empty");
    let out = f.run(&[]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("the start cannot be followed from here"),
        "{text}"
    );
    assert_eq!(f.log().last().unwrap(), "reboot");
}

#[test]
fn orangefox_leaves_sideload_screen_after_install() {
    let f = Fixture::new("fox", "recovery", "G781BXXU9HXA1", "orangefox");
    let out = f.run_with_answers(&[], "raito\n");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("Starting ADB sideload mode in OrangeFox/TWRP"),
        "{text}"
    );
    assert!(
        text.contains("==> The transfer is over; leaving the sideload screen"),
        "{text}"
    );
    assert!(f.log().contains(&"reboot recovery".to_string()));
    assert!(text.contains("==> Done. The recovery installed"), "{text}");
}

#[test]
fn unsupported_model_is_refused() {
    let f = Fixture::new("model", "device", "G781UXXU5", "skyward");
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text.contains("ERROR: This phone reports bootloader 'G781UXXU5'. Only SM-G780G, SM-G781B, SM-G7810 and SM-G781N are supported."),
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
    let out = f.run_with_answers(&[], "RAITO\n");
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
    let hash = sha256_hex(&f.zip);
    fs::write(
        f.dir.join("S20FE-OneUI9-test.zip.sha256"),
        format!("{hash}  S20FE-OneUI9-test.zip\n"),
    )
    .unwrap();
    let out = f.run(&[]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(text.contains("is not a zip file"), "{text}");
}

// ---------------------------------------------------------------------------------------------
// Stok firmware ve Format Data gerekli mi?
// ---------------------------------------------------------------------------------------------

const UN1CA: &str = "ro.unica.version=4.1.0-1a2b3c4d\nro.unica.device=r8q\nro.build.version.release=16\nro.build.version.oneui=80500\n";
const STOCK: &str = "ro.unica.version=\nro.build.version.release=13\nro.build.version.oneui=50101\nro.build.display.id=TP1A.G780GXXSFEYC1\n";

/// Durdu, gerekçesi yazıldı ve telefona hiçbir şey gönderilmedi.
fn assert_stopped(f: &Fixture, out: &Output, expected: &str) {
    let text = stdout(out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains(expected), "{expected}\n{text}");
    assert!(text.contains("othing was sent to"), "{text}");
    assert!(!text.contains("==> Done."), "{text}");
    let sent = |l: &String| l.starts_with("sideload") || l.starts_with("shell twrp sideload");
    assert!(!f.log().iter().any(sent), "{:?}", f.log());
}

fn rebooted(f: &Fixture) -> bool {
    f.log().iter().any(|l| l.starts_with("reboot"))
}

#[test]
fn every_other_rom_stops_before_the_reboot() {
    for (name, bootloader, probe) in [
        ("un1ca-4g", "G780GXXSHEYJ1", UN1CA),
        ("un1ca-5g", "G781BXXU9HXA1", UN1CA),
        ("stock", "G780GXXSFEYC1", STOCK),
    ] {
        let f = Fixture::new(name, "device", bootloader, "skyward");
        f.set_android(probe);
        let out = f.run(&["--yes"]);
        assert_stopped(&f, &out, "Format Data: NEEDED FIRST");
        assert!(!rebooted(&f), "{name}");
        // UN1CA'dan gelene "Format Data gerekmez" metni gösterilmez, stok da istenmez.
        let text = stdout(&out);
        assert!(!text.contains("not needed, your apps"), "{text}");
        assert!(
            text.contains("Stock firmware is not needed")
                || text.contains("You do not have to reinstall stock"),
            "{text}"
        );
    }
}

#[test]
fn old_firmware_stops_on_both_models() {
    for (name, state, bootloader, min) in [
        ("fw-4g", "device", "G780GXXU3CVC3", "G780GXXU3DVK5"),
        ("fw-5g", "device", "G781BXXU4FVC2", "G781BXXU4GVK6"),
        ("fw-4g-rec", "recovery", "G780GXXS2BUL1", "G780GXXU3DVK5"),
        ("fw-5g-rec", "recovery", "G781BXXU1ATJ5", "G781BXXU4GVK6"),
    ] {
        // Raito kurulu olsa da, /data boş olsa da firmware şartı geçerli.
        let f = Fixture::new(name, state, bootloader, "skyward");
        f.set_recovery(2026, 9, "empty");
        let out = f.run(&["--yes"]);
        assert_stopped(&f, &out, "Stock firmware: NEEDED FIRST");
        assert!(stdout(&out).contains(&format!(
            "({bootloader}) is older than this release needs ({min})"
        )));
        assert!(!rebooted(&f), "{name}");
    }
}

#[test]
fn firmware_limit_comes_from_the_zip() {
    // Koddaki yedek sınırdan (G780GXXU3DVK5) yeni bir şart: yalnızca zip okunuyorsa durulur.
    let f = Fixture::new("fw-zip", "device", "G780GXXSFEYC1", "skyward");
    f.write_zip_with_script(
        Some((2026, 9)),
        &UPDATER_SCRIPT.replace("G780GXXU3DVK5", "G780GXXUHEYJ1"),
    );
    let out = f.run(&[]);
    assert_stopped(&f, &out, "older than this release needs (G780GXXUHEYJ1)");
    assert!(!rebooted(&f));
}

#[test]
fn first_raito_releases_are_updated_without_format() {
    let f = Fixture::new("raito-1207", "device", "G780GXXSFEYC1", "orangefox");
    f.set_android(
        "ro.unica.version=3.2.1-2026.12.07\nro.unica.device=r8q\nro.raito.thermal_profiles=\nro.build.version.release=17\n",
    );
    let out = f.run(&[]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("Format Data: not needed"), "{text}");
}

#[test]
fn raito_with_a_newer_kernel_stops_in_recovery() {
    let f = Fixture::new("kernel", "device", "G780GXXSFEYC1", "skyward");
    f.set_recovery(2026, 10, "used");
    let out = f.run(&[]);
    assert_stopped(&f, &out, "patch level 2026-10");
}

#[test]
fn unreadable_rom_needs_an_answer() {
    let f = Fixture::new("ask", "recovery", "G781BXXU9HXA1", "skyward");
    // Cevap yok, anlamsız cevap ve `--yes`: hiçbiri onay sayılmaz.
    assert_stopped(&f, &f.run(&["--yes"]), "Not confirmed what is on the phone");
    assert_stopped(
        &f,
        &f.run_with_answers(&[], "yes\n"),
        "Not confirmed what is on the phone",
    );
    assert_stopped(
        &f,
        &f.run_with_answers(&[], "OTHER\n"),
        "Format Data: NEEDED FIRST",
    );
    // /data dolu: "Format Data yaptım" cevabı doğru olamaz.
    assert_stopped(
        &f,
        &f.run_with_answers(&[], "FORMATTED\n"),
        "The data partition is not empty",
    );
    let out = f.run_with_answers(&[], "RAITO\n");
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn formatted_data_is_a_clean_install() {
    let f = Fixture::new("clean", "recovery", "G780GXXSFEYC1", "orangefox");
    f.set_recovery(2027, 1, "empty");
    let out = f.run(&[]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("Format Data: done, this is a clean install"),
        "{text}"
    );
    assert!(!text.contains("your apps and data are kept"), "{text}");
}

#[test]
fn sideload_mode_asks_for_model_and_rom() {
    let f = Fixture::new("side", "sideload", "", "");
    let out = f.run_with_answers(&[], "SM-G781B\nFORMATTED\n");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("cannot be read in sideload mode"), "{text}");

    let f = Fixture::new("side-no", "sideload", "", "");
    let out = f.run_with_answers(&[], "G780G\n");
    assert_stopped(&f, &out, "Not confirmed what is on the phone");
}

#[test]
fn zip_without_boot_image_is_not_compared() {
    let f = Fixture::new("noboot", "device", "G780GXXSFEYC1", "skyward");
    f.write_zip(None);
    let out = f.run(&[]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("Release kernel: could not be read"), "{text}");
    assert!(
        text.contains("could not be read, so it was not compared"),
        "{text}"
    );
}

// ---------------------------------------------------------------------------------------------
// status: telefonu okuma ve sağlık kontrolü
// ---------------------------------------------------------------------------------------------

fn status(f: &Fixture) -> Output {
    status_in(f, "en")
}

fn status_in(f: &Fixture, lang: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_raito-kernel-uploader"))
        .args(["status", "--lang", lang, "--no-color", "--adb"])
        .arg(&f.adb)
        .env("FAKE_ADB_DIR", &f.dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn status_finds_a_dirty_install_and_changes_nothing() {
    let f = Fixture::new("status", "device", "G781BXXU9HXA1", "skyward");
    fs::write(
        f.dir.join("status_probe"),
        "==props\n[ro.boot.bootloader]: [G781BXXU9HXA1]\n[gsm.version.baseband]: [G781BXXU9HXA1]\n\
         [ro.unica.version]: [3.2.1-2026.12.18]\n[ro.unica.device]: [r8q]\n[ro.raito.thermal_profiles]: [1]\n\
         [ro.build.version.release]: [17]\n[sys.boot_completed]: [1]\n==kernel\n4.19.325-g9ec7ac88ce7a\n==setup\n0\n\
         ==users\n    Created: +10m ago\n==upgrade\nI PackageManager: Upgrading from a (samsung/r8qxx/r8q:16/x:user/release-keys) to b (c)\n\
         ==crash\nE AndroidRuntime: Process: com.samsung.android.dialer, PID: 1\n==now\n1797700000\n",
    )
    .unwrap();
    let out = status(&f);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("SM-G781B (5G)"), "{text}");
    assert!(text.contains("Health check: 2 problem(s) found"), "{text}");
    assert!(
        text.contains("[PROBLEM] Installed over another system without Format Data"),
        "{text}"
    );
    let log = f.log();
    assert!(
        log.iter()
            .all(|l| ["devices", "version"].contains(&l.as_str())
                || l.starts_with("shell echo ==props")),
        "{log:?}"
    );
}

#[test]
fn status_reads_the_recovery_too() {
    // Skyward bekliyor, /metadata bağlı değil (normal), önceki açılışta telefon donmuş.
    let f = Fixture::new("status-rec", "recovery", "G780GXXSHEYJ1", "skyward");
    fs::write(
        f.dir.join("recovery_status"),
        "==rprops\n[ro.boot.bootloader]: [G780GXXSHEYJ1]\n==kernel\n4.19.325-g83f57f4d1a94\n==mounts\n\
         rootfs / rootfs ro 0 0\n==byname\nmetadata\nuserdata\n==metakey\n==marks\n==lastinstall\n==battery\n64\n\
         ==lastkmsg\n[  512.000001] Watchdog bark! Now = 512.000001\n==kind\nskyward\n",
    )
    .unwrap();
    let out = status(&f);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("The phone is in Skyward"), "{text}");
    assert!(text.contains("Health check: 1 problem(s) found"), "{text}");
    assert!(!text.contains("The recovery has not mounted"), "{text}");
    assert!(
        text.contains("not mounted (Skyward mounts it when needed)"),
        "{text}"
    );
    assert!(
        text.contains("[PROBLEM] The phone froze before this restart"),
        "{text}"
    );
    let log = f.log();
    assert!(
        log.iter()
            .all(|l| ["devices", "version"].contains(&l.as_str())
                || l.starts_with("shell echo ==rprops")),
        "{log:?}"
    );

    // Aynı sonuç başka dilde: değerler alt alta, bulgular çevrilmiş, İngilizce kalan yok.
    let turkish = stdout(&status_in(&f, "tr"));
    for want in [
        "    Telefon           SM-G780G",
        "    /metadata         bağlı değil (Skyward gerektiğinde bağlar)",
        "    Veriler           kilitli (şifreli)",
        "[PROBLEM] Bu yeniden başlatmadan önce telefon dondu",
    ] {
        assert!(turkish.contains(want), "{want}\n{turkish}");
    }
}

#[test]
fn status_cannot_read_the_sideload_screen() {
    let f = Fixture::new("status-side", "sideload", "G780GXXSHEYJ1", "skyward");
    let out = status(&f);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).contains("or in its recovery menu"));
}

// ---------------------------------------------------------------------------------------------
// log: günlüğü kişisel bilgiler silinmiş bir zip'e kaydetme
// ---------------------------------------------------------------------------------------------

fn save_log(f: &Fixture, extra: &[&str]) -> (Output, Option<PathBuf>) {
    let out = Command::new(env!("CARGO_BIN_EXE_raito-kernel-uploader"))
        .args(["log", "--lang", "en", "--no-color", "--adb"])
        .arg(&f.adb)
        .args(extra)
        .env("FAKE_ADB_DIR", &f.dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let path = stdout(&out).lines().find_map(|l| {
        l.split_once("): ")
            .filter(|_| l.contains("Log saved"))
            .map(|(_, p)| PathBuf::from(p.trim()))
    });
    (out, path)
}

fn zip_entries(path: &Path) -> Vec<(String, String)> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut e = archive.by_index(i).unwrap();
            let mut text = String::new();
            std::io::Read::read_to_string(&mut e, &mut text).unwrap();
            (e.name().unwrap().to_string(), text)
        })
        .collect()
}

#[test]
fn log_is_saved_without_personal_data() {
    let f = Fixture::new("log", "device", "G780GXXSHEYJ1", "skyward");
    fs::write(f.dir.join("date"), "20261219-170001").unwrap();
    fs::write(
        f.dir.join("getprop"),
        "[ro.boot.bootloader]: [G780GXXSHEYJ1]\n[ro.serialno]: [RF8R00TEST1]\n[ro.unica.version]: [3.2.1-2026.12.18]\n",
    )
    .unwrap();
    fs::write(
        f.dir.join("logcat"),
        "12-19 17:00:00.000  1402  1402 I Accounts: added someone@example.com imei 490154203237518 on RF8R00TEST1\n",
    )
    .unwrap();
    fs::write(
        f.dir.join("status_probe"),
        "==props\n[ro.boot.bootloader]: [G780GXXSHEYJ1]\n[gsm.version.baseband]: [G780GXXSHEYJ1]\n[ro.unica.version]: [3.2.1-2026.12.18]\n[ro.unica.device]: [r8q]\n[ro.raito.thermal_profiles]: [1]\n[ro.build.version.release]: [17]\n[sys.boot_completed]: [1]\n==setup\n1\n",
    )
    .unwrap();
    let (out, path) = save_log(&f, &[]);
    assert!(out.status.success(), "{}", stdout(&out));
    let path = path.expect("no path printed");
    assert!(path.ends_with("raito-log-20261219-170001.zip"), "{path:?}");
    let entries = zip_entries(&path);
    let _ = fs::remove_file(&path);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    for expected in [
        "README.txt",
        "phone.txt",
        "getprop.txt",
        "logcat.txt",
        "events.txt",
        "memory.txt",
        "thermal.txt",
    ] {
        assert!(names.contains(&expected), "{names:?}");
    }
    let all: String = entries.iter().map(|(_, t)| t.as_str()).collect();
    for gone in ["RF8R00TEST1", "someone@example.com", "490154203237518"] {
        assert!(!all.contains(gone), "{gone} is in the zip");
    }
    let file = |n: &str| {
        entries
            .iter()
            .find(|(name, _)| name == n)
            .unwrap()
            .1
            .clone()
    };
    assert!(file("logcat.txt").contains("added <email> imei <imei> on <serial>"));
    assert!(
        file("phone.txt").contains("Health check: looks healthy"),
        "{}",
        file("phone.txt")
    );
    assert!(
        file("README.txt").contains("e-mail addresses: 2"),
        "{}",
        file("README.txt")
    );
    // Yalnızca okuyan komutlar: reboot, sideload, push, rm yok.
    let log = f.log();
    assert!(
        log.iter()
            .all(|l| l == "version" || l == "devices" || l.starts_with("shell ")),
        "{log:?}"
    );
    assert!(
        !log.iter()
            .any(|l| l.contains(" rm ") || l.contains("reboot") || l.contains("settings put"))
    );
}

#[test]
fn full_bug_report_is_saved_next_to_the_log() {
    let f = Fixture::new("log-full", "device", "G780GXXSHEYJ1", "skyward");
    fs::write(f.dir.join("date"), "20261219-170002").unwrap();
    fs::write(
        f.dir.join("getprop"),
        "[ro.boot.bootloader]: [G780GXXSHEYJ1]\n",
    )
    .unwrap();
    // Samsung adı (dumpstate-...) ve AOSP adı (bugreport-...): ikisi de bulunmalı.
    for (name, given) in [
        ("dumpstate-2026-12-20-01-34-19.zip", ""),
        (
            "bugreport-r8q-CP2A-2026-12-19-18-00-00.zip",
            "bugreport-r8q-CP2A-2026-12-19-18-00-00.zip",
        ),
    ] {
        fs::write(f.dir.join("bugreport_name"), given).unwrap();
        let (out, path) = save_log(&f, &["--full"]);
        let text = stdout(&out);
        assert!(out.status.success(), "{text}");
        let _ = fs::remove_file(path.unwrap());
        let report = text
            .lines()
            .find_map(|l| l.split("Bug report saved: ").nth(1))
            .map(|p| PathBuf::from(p.trim()))
            .expect("no bug report");
        assert!(report.is_file(), "{report:?}");
        assert_eq!(report.file_name().unwrap(), name, "{text}");
        let _ = fs::remove_file(&report);
        assert!(text.contains("still contains personal data"), "{text}");
    }
}

#[test]
fn log_in_recovery_and_not_in_sideload() {
    let f = Fixture::new("log-rec", "recovery", "G781BXXU4FVC2", "skyward");
    fs::write(f.dir.join("date"), "20261219-170003").unwrap();
    fs::write(
        f.dir.join("getprop"),
        "[ro.boot.bootloader]: [G781BXXU4FVC2]\n",
    )
    .unwrap();
    let (out, path) = save_log(&f, &[]);
    assert!(out.status.success(), "{}", stdout(&out));
    let path = path.unwrap();
    let entries = zip_entries(&path);
    let _ = fs::remove_file(&path);
    let phone = &entries.iter().find(|(n, _)| n == "phone.txt").unwrap().1;
    assert!(phone.contains("is older than G781BXXU4GVK6"), "{phone}");
    for name in [
        "last-install.txt",
        "last-kmsg.txt",
        "skyward-report.txt",
        "recovery-starts.txt",
    ] {
        assert!(entries.iter().any(|(n, _)| n == name), "{name}");
    }

    fs::write(f.dir.join("state"), "sideload").unwrap();
    let (out, _) = save_log(&f, &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stdout(&out).contains("only accepts a zip"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn root_modules_are_read_only_when_asked() {
    let f = Fixture::new("log-root", "device", "G781BXXSIHYJ4", "skyward");
    fs::write(
        f.dir.join("getprop"),
        "[ro.boot.bootloader]: [G781BXXSIHYJ4]\n",
    )
    .unwrap();
    let take = |stamp: &str, extra: &[&str]| {
        fs::write(f.dir.join("date"), stamp).unwrap();
        let (out, path) = save_log(&f, extra);
        let text = stdout(&out);
        assert!(out.status.success(), "{text}");
        let path = path.unwrap();
        let entries = zip_entries(&path);
        let _ = fs::remove_file(&path);
        (text, entries)
    };
    let file = |entries: &[(String, String)], n: &str| {
        entries
            .iter()
            .find(|(name, _)| name == n)
            .map(|(_, t)| t.clone())
    };

    // İstenmediyse su hiç çağrılmaz.
    let (_, entries) = take("20261219-170004", &[]);
    assert!(file(&entries, "modules.txt").is_none());
    assert!(
        !f.log().iter().any(|l| l.contains("su -c")),
        "{:?}",
        f.log()
    );

    // İstendi ama izin yok: günlük yine kaydedilir ve ne yapılacağı söylenir.
    let (text, entries) = take("20261219-170005", &["--root"]);
    assert!(text.contains("allow root for Shell"), "{text}");
    assert!(
        file(&entries, "modules.txt")
            .unwrap()
            .contains("root was not given")
    );

    // İzin var: modüller ve kernel günlüğü gelir.
    fs::write(
        f.dir.join("su"),
        "uid=0(root) gid=0(root)\n\n== modules\n\nmodule some_module: on\nname=Some Module\nversion=v1.2\n",
    )
    .unwrap();
    let (text, entries) = take("20261219-170006", &["--root"]);
    assert!(!text.contains("root was not given"), "{text}");
    assert!(
        file(&entries, "modules.txt")
            .unwrap()
            .contains("module some_module: on")
    );
    assert!(
        file(&entries, "kernel.txt")
            .unwrap()
            .contains("Linux version")
    );
    assert!(
        file(&entries, "README.txt")
            .unwrap()
            .contains("Root was used")
    );
}
