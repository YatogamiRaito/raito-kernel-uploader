//! Kurulum akışı: install.ps1'in satır satır Rust karşılığı + ek ön kontroller ve yönlendirmeler.
//!
//! Her blok, install.ps1'deki karşılığını yorumda belirtir. "Ek:" ile başlayan yorumlar betikte olmayan,
//! sonradan eklenen kontrolleri işaretler. Betikteki metinler (kullanıcıya gösterilen İngilizce cümleler)
//! değiştirilmeden taşındı; böylece README ve XDA'daki talimatlar geçerli kalır.

use crate::adb::Adb;
use crate::checksum;
use crate::dirty_flash::{self, Outcome, PhoneFacts, ReleaseInfo};
use crate::error::{AppError, Result, fail};
use crate::platform::Platform;
use crate::tools;
use crate::ui::{Fact, Throttle, Ui, human_bytes};
use crate::usb;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Adım başlıkları; pencere bunları baştan listeler.
pub const STEP_TITLES: [&str; 6] = [
    "Checking the files and this computer",
    "Android platform-tools (adb)",
    "Verifying the release zip",
    "Finding the phone",
    "Recovery and sideload mode",
    "Sending the release",
];
/// PowerShell'in 1GB sabiti (1024^3).
const GIB: u64 = 1024 * 1024 * 1024;
/// Ek: bu seviyenin altında pil uyarısı verilir.
const LOW_BATTERY_PERCENT: u8 = 30;

pub struct Options {
    pub zip: PathBuf,
    pub adb: Option<PathBuf>,
    /// Ek: dirty flash kontrolü "Format Data gerekli" derse durmak yerine yalnızca uyar.
    pub ignore_dirty_flash_check: bool,
}

pub struct Installer<'a> {
    ui: &'a Ui,
    platform: &'a dyn Platform,
    /// install.ps1'deki `$Here`: uygulamanın bulunduğu klasör.
    here: PathBuf,
    opts: Options,
}

/// Telefondaki recovery türü (install.ps1: `$recKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryKind {
    Skyward,
    OrangeFox,
    Unknown,
}

impl RecoveryKind {
    /// install.ps1: `$recName = switch ($recKind) {...}`
    fn display_name(self) -> &'static str {
        match self {
            RecoveryKind::Skyward => "Skyward",
            RecoveryKind::OrangeFox => "OrangeFox/TWRP",
            RecoveryKind::Unknown => "the recovery",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Saf yardımcılar (birim testli)
// ---------------------------------------------------------------------------------------------

/// PowerShell `-eq` dizgi karşılaştırması büyük/küçük harf duyarsızdır.
fn is(state: &str, expected: &str) -> bool {
    state.eq_ignore_ascii_case(expected)
}

/// install.ps1: `if ($bootloader -like 'G780G*') ... elseif ($bootloader -like 'G781B*')`
pub fn model_from_bootloader(bootloader: &str) -> Option<&'static str> {
    let upper = bootloader.to_ascii_uppercase();
    if upper.starts_with("G780G") {
        Some("SM-G780G")
    } else if upper.starts_with("G781B") {
        Some("SM-G781B")
    } else {
        None
    }
}

/// install.ps1: `(Read-Host ...).Trim().ToUpper() -replace '^SM-', ''`
pub fn normalize_model_answer(answer: &str) -> String {
    let upper = answer.trim().to_uppercase();
    upper
        .strip_prefix("SM-")
        .map(str::to_string)
        .unwrap_or(upper)
}

/// install.ps1: `if ($twrpOut -match 'rc=(\d+)\s*$') { [int]$Matches[1] } else { -1 }`
pub fn parse_rc(output: &str) -> i32 {
    let trimmed = output.trim_end();
    let lower = trimmed.to_ascii_lowercase();
    let Some(pos) = lower.rfind("rc=") else {
        return -1;
    };
    let digits = &trimmed[pos + 3..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return -1;
    }
    digits.parse().unwrap_or(-1)
}

/// install.ps1: `$twrpOut -replace '\s*rc=\d+\s*$', ''`
pub fn strip_rc(output: &str) -> String {
    if parse_rc(output) < 0 {
        return output.to_string();
    }
    let trimmed = output.trim_end();
    let pos = trimmed
        .to_ascii_lowercase()
        .rfind("rc=")
        .unwrap_or(trimmed.len());
    trimmed[..pos].trim_end().to_string()
}

/// install.ps1: `if ($probe -eq 'skyward' -or $probe -eq 'orangefox') { $recKind = $probe }`
pub fn recovery_kind_from_probe(probe: &str) -> RecoveryKind {
    if is(probe, "skyward") {
        RecoveryKind::Skyward
    } else if is(probe, "orangefox") {
        RecoveryKind::OrangeFox
    } else {
        RecoveryKind::Unknown
    }
}

/// install.ps1: `if ($zipBytes -gt 1GB -and $sendSeconds -lt 30)`
pub fn transfer_too_fast(zip_bytes: u64, seconds: f64) -> bool {
    zip_bytes > GIB && seconds < 30.0
}

/// Ek: `adb sideload` ilerleme satırındaki yüzde: `serving: 'x.zip'  (~47%)`.
pub fn transfer_percent(text: &str) -> Option<u8> {
    let rest = &text[text.rfind("(~")? + 2..];
    let percent: u32 = rest[..rest.find("%)")?].trim().parse().ok()?;
    Some(percent.min(100) as u8)
}

/// Ek: `dumpsys battery` çıktısından "level: N".
pub fn parse_battery_level(lines: &[String]) -> Option<u8> {
    lines.iter().find_map(|l| {
        let l = l.trim();
        l.strip_prefix("level:")
            .and_then(|v| v.trim().parse::<u8>().ok())
    })
}

/// Bekleme süreleri. `RAITO_UPLOADER_TIME_SCALE` (ör. 0.01) yalnızca otomatik testler için süreleri kısaltır;
/// normal kullanımda ayarlanmaz ve süreler install.ps1'dekiyle aynıdır.
fn secs(n: u64) -> Duration {
    let scale = std::env::var("RAITO_UPLOADER_TIME_SCALE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| *v > 0.0 && *v <= 1.0)
        .unwrap_or(1.0);
    Duration::from_secs_f64(n as f64 * scale)
}

/// do { Start-Sleep N; $state = Get-State } until (koşul -or (Get-Date) -gt $deadline)
fn wait_for_state(
    adb: &Adb,
    every: Duration,
    within: Duration,
    mut done: impl FnMut(&str) -> bool,
    mut on_tick: impl FnMut(&str),
) -> String {
    let deadline = Instant::now() + within;
    loop {
        sleep(every);
        let state = adb.state();
        on_tick(&state);
        if done(&state) || Instant::now() > deadline {
            return state;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Akış
// ---------------------------------------------------------------------------------------------

impl<'a> Installer<'a> {
    pub fn new(ui: &'a Ui, platform: &'a dyn Platform, here: PathBuf, opts: Options) -> Self {
        Installer {
            ui,
            platform,
            here,
            opts,
        }
    }

    fn step(&self, number: u8) {
        let title = STEP_TITLES[usize::from(number) - 1];
        self.ui.step(number, STEP_TITLES.len() as u8, title);
    }

    pub fn run(&self) -> Result<()> {
        let ui = self.ui;

        // ---- [1/6] Ek: ön kontroller -------------------------------------------------------
        self.step(1);
        let (zip, sha_file, expected) = self.preflight()?;

        // ---- [2/6] install.ps1 "# 1. adb" ----------------------------------------------------
        self.step(2);
        let adb_path =
            tools::locate_or_install_adb(ui, self.platform, &self.here, self.opts.adb.as_deref())?;
        ui.say(&format!("Using adb: {}", adb_path.display()));
        let adb = Adb::new(adb_path).hide_windows(ui.captures_output());
        // Ek: adb gerçekten çalışıyor mu? (Bozuk indirme / antivirüs engeli burada yakalanır.)
        match adb.version() {
            Some(v) => ui.plain(&format!("    {v}")),
            None => {
                return fail(format!(
                    "adb at {} could not be started. Delete the platform-tools folder next to this app so it is \
                     downloaded again, or check whether an antivirus blocks it.",
                    adb.path().display()
                ));
            }
        }

        // install.ps1: güncelleme uyarısı (birebir metin)
        ui.blank();
        ui.green("Updating from an earlier release of this ROM: you need nothing else. No Odin, no stock firmware,");
        ui.green("no Format Data, no wipe. Your apps and files are kept. This script never formats or wipes anything.");
        ui.yellow("A factory reset / Format Data in the recovery (Skyward: Wipe > Factory reset) erases the whole phone; it is only");
        ui.yellow("for the first install from stock or another ROM. Do not use it to update.");
        ui.blank();

        // ---- [3/6] install.ps1 "# 2. zip + checksum" -----------------------------------------
        self.step(3);
        self.verify_checksum(&zip, &sha_file, &expected)?;
        // Ek: dirty flash kontrolü için zip'teki kernel seviyesi ve Android sürümü.
        let release = dirty_flash::read_release_info(&zip);
        self.show_release_info(&release);

        // ---- [4/6] install.ps1 "# 3. device" -------------------------------------------------
        self.step(4);
        let state = self.find_phone(&adb)?;
        ui.say(&format!("Phone state: {state}"));
        let model = self.check_model(&adb, &state)?;
        ui.fact(Fact::Phone, &model);
        self.check_battery(&adb, &state)?;
        // Ek: kurulu ROM'u Android'deyken oku. Stok ya da başka bir ROM ise telefon yeniden başlatılmadan durulur;
        // kernel seviyesi recovery'de okunur ve son karar sideload'dan hemen önce verilir.
        let mut facts = self.read_android_facts(&adb, &state);
        let early = dirty_flash::decide(&facts, &release);
        if early.outcome == Outcome::FormatRequired {
            self.dirty_flash_gate(&early)?;
        }

        // Ek: telefona dokunmadan önce özet ve tek onay noktası.
        let zip_bytes = fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
        ui.blank();
        ui.plain(&format!("    Phone:   {model} ({state})"));
        if facts.rom != dirty_flash::InstalledRom::Unknown {
            ui.plain(&format!("    Running: {}", facts.rom));
        }
        ui.plain(&format!(
            "    Release: {} ({}, checksum OK)",
            file_name(&zip),
            human_bytes(zip_bytes)
        ));
        let next = if is(&state, "recovery") || is(&state, "sideload") {
            "The zip will be sent to the recovery now."
        } else {
            "The phone will restart into the recovery now."
        };
        if !ui.confirm_enter(next) {
            return Err(AppError::Cancelled);
        }

        // ---- [5/6] install.ps1 "# 4. recovery + sideload" ------------------------------------
        self.step(5);
        let (state, rec_kind) = self.enter_sideload(&adb, state, &mut facts, &release)?;
        debug_assert!(is(&state, "sideload"));

        // ---- [6/6] Gönderim ------------------------------------------------------------------
        self.step(6);
        self.send(&adb, &zip, zip_bytes, rec_kind)?;
        Ok(())
    }

    /// Ek ön kontroller. Betikte zip yolu `Resolve-Path` ile çözülüyor ve yalnızca .sha256'nın varlığı
    /// kontrol ediliyordu; burada dosyanın gerçekten bir zip olduğu ve .sha256 biçimi de denetlenir.
    fn preflight(&self) -> Result<(PathBuf, PathBuf, String)> {
        let ui = self.ui;
        let platform = self.platform;

        ui.plain(&format!(
            "    {} {} on {}",
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION"),
            platform.name()
        ));
        match platform.is_elevated() {
            Some(true) => ui.plain("    Running with administrator rights (not needed for the install)."),
            Some(false) => ui.plain(
                "    Running without administrator rights (fine; only a USB driver update in Device Manager needs them).",
            ),
            None => {}
        }

        // install.ps1: $Zip = (Resolve-Path $Zip).Path
        let zip = match fs::canonicalize(&self.opts.zip) {
            Ok(p) => strip_verbatim(p),
            Err(_) => {
                return fail(format!(
                    "Zip file not found: {}. Check the path (drag the zip onto this window to paste it).",
                    self.opts.zip.display()
                ));
            }
        };
        let meta = fs::metadata(&zip)
            .map_err(|e| AppError::Fail(format!("Cannot read {}: {e}", zip.display())))?;
        if !meta.is_file() {
            return fail(format!(
                "{} is a folder, not the release zip.",
                zip.display()
            ));
        }
        if meta.len() == 0 {
            return fail(format!("{} is empty. Download it again.", zip.display()));
        }
        match checksum::looks_like_zip(&zip) {
            Ok(true) => {}
            Ok(false) => {
                return fail(format!(
                    "{} is not a zip file. Give the release zip (S20FE-OneUI9-<date>.zip), not the .sha256 or another file.",
                    zip.display()
                ));
            }
            Err(e) => return fail(format!("Cannot read {}: {e}", zip.display())),
        }

        // install.ps1: $shaFile = "$Zip.sha256" ve yoksa Fail (birebir metin)
        let sha_file = checksum::sha_file_for(&zip);
        if !sha_file.is_file() {
            return fail(format!(
                "Checksum file not found: {} (download it from the same release)",
                sha_file.display()
            ));
        }
        let content = fs::read_to_string(&sha_file)
            .map_err(|e| AppError::Fail(format!("Cannot read {}: {e}", sha_file.display())))?;
        let expected = checksum::expected_hash(&content);
        // Ek: biçim kontrolü. Betik geçersiz bir değerde "Checksum mismatch" derdi; bu daha açıklayıcı.
        if !checksum::is_valid_sha256(&expected) {
            return fail(format!(
                "{} does not contain a SHA-256 value. Download it again from the same release.",
                sha_file.display()
            ));
        }
        // Ek: .sha256 başka bir dosyayı adlandırıyorsa uyar (yanlış sürümün .sha256'sı).
        if let Some(named) = checksum::named_file(&content) {
            let named = Path::new(&named)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(named);
            if !named.eq_ignore_ascii_case(&file_name(&zip)) {
                ui.yellow(&format!(
                    "    Note: {} names '{named}', not '{}'. If the check below fails, the two files are from different releases.",
                    file_name(&sha_file),
                    file_name(&zip)
                ));
            }
        }
        ui.plain(&format!(
            "    Zip:      {} ({})",
            zip.display(),
            human_bytes(meta.len())
        ));
        ui.plain(&format!("    Checksum: {}", sha_file.display()));
        Ok((zip, sha_file, expected))
    }

    /// install.ps1 adım 2: SHA-256 doğrulama (birebir metinler) + ilerleme göstergesi.
    fn verify_checksum(&self, zip: &Path, _sha_file: &Path, expected: &str) -> Result<()> {
        let ui = self.ui;
        ui.say("Verifying checksum (this takes a minute for the full ROM)");
        let started = Instant::now();
        let mut throttle = Throttle::new();
        let actual = checksum::sha256_file(zip, |done, total| {
            if throttle.ready() && total > 0 {
                let secs = started.elapsed().as_secs_f64().max(0.001);
                ui.progress_at(
                    &format!(
                        "{:>3}%  {} / {}  ({}/s)",
                        done * 100 / total,
                        human_bytes(done),
                        human_bytes(total),
                        human_bytes((done as f64 / secs) as u64)
                    ),
                    done,
                    total,
                );
            }
        })
        .map_err(|e| AppError::Fail(format!("Cannot read {}: {e}", zip.display())))?;
        if actual != expected {
            return fail("Checksum mismatch. The download is corrupt; download it again.");
        }
        ui.say("Checksum OK");
        Ok(())
    }

    /// install.ps1: `$state = Get-State; if (-not $state) { Fail ... }` + ek: adb devices ön incelemesi.
    fn find_phone(&self, adb: &Adb) -> Result<String> {
        let ui = self.ui;
        let no_phone = "No phone found. Enable USB debugging (Android) or boot into the recovery (Skyward or OrangeFox), connect the cable and try again.";
        let mut attempts = 0;
        loop {
            attempts += 1;
            self.check_device_list(adb)?;
            let state = adb.state();
            if !state.is_empty() {
                return Ok(state);
            }
            // Ek: başarısız olmadan önce USB'de ne görüldüğünü göster ve etkileşimliyse yeniden denet.
            usb::show_diagnosis(ui, self.platform, adb);
            if attempts >= 5 || !ui.interactive() {
                return fail(no_phone);
            }
            ui.yellow(&format!("    {no_phone}"));
            if !ui.retry("Connect the phone") {
                return fail(no_phone);
            }
        }
    }

    /// Ek: `adb devices` ile betiğin "No phone found" diye geçtiği durumları ayırt eder.
    fn check_device_list(&self, adb: &Adb) -> Result<()> {
        let ui = self.ui;
        let mut devices = adb.devices();
        if devices.len() > 1 {
            let list = devices
                .iter()
                .map(|d| format!("{} ({})", d.serial, d.state))
                .collect::<Vec<_>>()
                .join(", ");
            return fail(format!(
                "More than one Android device is connected: {list}. Unplug the others (and close emulators) so only the S20 FE is connected."
            ));
        }
        let Some(dev) = devices.pop() else {
            return Ok(());
        };
        if dev.state.starts_with("no permissions") {
            let mut msg = String::from(
                "The phone is connected but this user may not open it (adb: no permissions).",
            );
            for line in self.platform.usb_driver_hint() {
                msg.push(' ');
                msg.push_str(line.trim());
            }
            return fail(msg);
        }
        if is(&dev.state, "unauthorized") {
            ui.yellow(
                "    The phone has not allowed this computer yet. Unlock it and tap 'Allow' on the",
            );
            ui.yellow("    'Allow USB debugging?' prompt (tick 'Always allow from this computer'). Waiting up to 60 seconds...");
            let deadline = Instant::now() + secs(60);
            loop {
                sleep(secs(2));
                let now = adb.devices();
                if !now.iter().any(|d| is(&d.state, "unauthorized")) {
                    return Ok(());
                }
                if Instant::now() > deadline {
                    return fail(
                        "USB debugging was not allowed on the phone. Unplug and replug the cable, accept the prompt and try again. \
                         If no prompt appears: Settings > Developer options > Revoke USB debugging authorizations.",
                    );
                }
            }
        }
        if is(&dev.state, "offline") {
            ui.yellow("    adb sees the phone as 'offline'; restarting the adb server.");
            adb.quiet(&["kill-server"]);
            adb.quiet(&["start-server"]);
            sleep(secs(2));
        }
        Ok(())
    }

    /// install.ps1: model kontrolü (bootloader sürümü ya da sideload'da kullanıcı onayı).
    /// Tüm S20 FE Snapdragon modelleri r8q diye geçer; gerçek modeli bootloader sürümü söyler.
    fn check_model(&self, adb: &Adb, state: &str) -> Result<String> {
        let ui = self.ui;
        if is(state, "sideload") {
            ui.yellow("The phone is already in sideload mode, so its model cannot be read.");
            // "yes" değil model adı sorulur: OrangeFox'un Format Data'sı da "yes" ister ve güncelleme asla formatlamamalı.
            let answer = ui
                .choose(
                    "the model from the phone's label or Settings > About phone",
                    &["G780G", "G781B"],
                )
                .unwrap_or_default();
            let answer = normalize_model_answer(&answer);
            if answer != "G780G" && answer != "G781B" {
                return fail(
                    "Not confirmed (only G780G and G781B are supported). Go back to the recovery's main screen and run this script again.",
                );
            }
            ui.say(&format!("Model confirmed by the user: SM-{answer}"));
            Ok(format!("SM-{answer}"))
        } else {
            let bootloader = adb.text(&["shell", "getprop ro.boot.bootloader"]);
            let Some(model) = model_from_bootloader(&bootloader) else {
                return fail(format!(
                    "This phone reports bootloader '{bootloader}'. Only SM-G780G and SM-G781B are supported. Do not flash other models."
                ));
            };
            ui.say(&format!("Model OK: {model} ({bootloader})"));
            Ok(model.to_string())
        }
    }

    /// Ek: pil seviyesi. Android'de dumpsys, recovery'de sysfs okunur; sideload'da okunamaz, atlanır.
    fn check_battery(&self, adb: &Adb, state: &str) -> Result<()> {
        let level = if is(state, "device") {
            parse_battery_level(&adb.lines(&["shell", "dumpsys battery"]))
        } else if is(state, "recovery") {
            adb.text(&["shell", "cat /sys/class/power_supply/battery/capacity"])
                .parse::<u8>()
                .ok()
        } else {
            None
        };
        if let Some(l) = level {
            self.ui.fact(Fact::Battery, &format!("{l}%"));
        }
        match level {
            Some(l) if l < LOW_BATTERY_PERCENT => {
                self.ui.yellow(&format!(
                    "    The battery is at {l}%. An install that stops halfway can leave the phone unable to start;"
                ));
                self.ui.yellow(&format!(
                    "    charge it to at least {LOW_BATTERY_PERCENT}% first, or keep it on the charger."
                ));
                if !self.ui.confirm_risky("Continue with a low battery?") {
                    return Err(AppError::Cancelled);
                }
            }
            Some(l) => self.ui.plain(&format!("    Battery: {l}%")),
            None => {}
        }
        Ok(())
    }

    /// install.ps1 "# 4. recovery + sideload": recovery'ye geçiş, recovery türünü bulma ve sideload'ı başlatma.
    fn enter_sideload(
        &self,
        adb: &Adb,
        mut state: String,
        facts: &mut PhoneFacts,
        release: &ReleaseInfo,
    ) -> Result<(String, RecoveryKind)> {
        let ui = self.ui;

        if !is(&state, "recovery") && !is(&state, "sideload") {
            ui.say("Rebooting to recovery");
            if ui.captures_output() {
                for line in adb.lines(&["reboot", "recovery"]) {
                    ui.plain(&format!("    {line}"));
                }
            } else {
                let _ = adb.run_inherit(&["reboot", "recovery"]);
            }
            state = wait_for_state(
                adb,
                secs(3),
                secs(180),
                |s| is(s, "recovery"),
                |_| ui.progress("Waiting for the recovery to start..."),
            );
            if !is(&state, "recovery") {
                return fail(
                    "Phone did not come up in recovery. Boot into the recovery (Skyward or OrangeFox) manually and run this script again.",
                );
            }
        }

        // Skyward'ın kendi komutu var (/system/bin/skyward); OrangeFox ve TWRP'de 'twrp' var, 'skyward' yok.
        // Yalnızca recovery modunda bilinebilir (sideload modunda adb shell kapalı).
        let mut rec_kind = RecoveryKind::Unknown;
        if is(&state, "recovery") {
            let probe = adb.text(&[
                "shell",
                "if [ -x /system/bin/skyward ]; then echo skyward; elif command -v twrp >/dev/null; then echo orangefox; else echo unknown; fi",
            ]);
            rec_kind = recovery_kind_from_probe(&probe);
            if rec_kind != RecoveryKind::Unknown {
                ui.fact(Fact::Recovery, rec_kind.display_name());
            }
            // Ek: boot bölümünün başlığı ve /data durumu yalnızca recovery'nin root kabuğunda okunur.
            dirty_flash::apply_recovery_probe(
                &adb.lines(&["shell", dirty_flash::RECOVERY_PROBE]),
                facts,
            );
        }

        // Ek: telefona bir şey gönderilmeden önceki son dirty flash kararı.
        self.dirty_flash_gate(&dirty_flash::decide(facts, release))?;

        if !is(&state, "sideload") {
            ui.say(&format!(
                "Starting ADB sideload mode in {}",
                rec_kind.display_name()
            ));
            // Aynı komut iki recovery'de de sideload'ı başlatır. Skyward çıkış koduyla cevap verir: 0 kabul,
            // 2 meşgul/ret (sebep yazılır), 3 cevap yok. 2026-12-12'den eski Skyward'da 'twrp' komutu yok.
            // Hangi kod olursa olsun karar veren, adb'nin telefonu sonra sideload modunda görmesidir.
            let twrp_out = adb.text(&["shell", "twrp sideload; echo rc=$?"]);
            let twrp_rc = parse_rc(&twrp_out);
            if twrp_rc == 2 {
                ui.yellow(&format!(
                    "    The recovery refused sideload: {}",
                    strip_rc(&twrp_out)
                ));
                ui.yellow("    Finish or leave what it is doing on the phone; this script waits for sideload mode.");
            } else if twrp_rc == 127 || twrp_out.to_ascii_lowercase().contains("not found") {
                ui.yellow("    This recovery has no 'twrp' command (an older Skyward). On the phone open Install > 'Run adb sideload on the computer';");
                ui.yellow("    this script waits for it.");
            } else if rec_kind == RecoveryKind::Skyward {
                ui.plain("    Skyward now shows its sideload page. It is waiting for the zip from this PC: do not cancel it.");
            } else if rec_kind == RecoveryKind::OrangeFox {
                ui.plain("    OrangeFox now shows 'Installing OTA...', 'Running OpenRecoveryScript' and 'Starting ADB sideload feature...'.");
                ui.plain("    That is normal: it is waiting for the zip from this PC. Do not cancel it and do not reboot the phone.");
            } else {
                ui.plain(
                    "    The phone should now wait for the zip from this PC. Do not cancel it.",
                );
            }

            state = wait_for_state(adb, secs(2), secs(60), |s| is(s, "sideload"), |_| {});

            if !is(&state, "sideload") {
                // Telefon sideload moduna geçerken USB bağlantısı sık sık kopar.
                ui.blank();
                ui.yellow(&format!(
                    "{} does not see the phone in sideload mode (adb state: '{state}').",
                    self.platform.name()
                ));
                ui.yellow("Leave the phone on the sideload screen. Unplug the USB cable and plug it in again; if that does not help,");
                ui.yellow("turn the USB-C plug around or use another USB port. Waiting up to 3 minutes...");
                usb::show_diagnosis(ui, self.platform, adb);
                let mut next = Instant::now() + secs(30);
                state = wait_for_state(
                    adb,
                    secs(2),
                    secs(180),
                    |s| is(s, "sideload"),
                    |s| {
                        if !is(s, "sideload") && Instant::now() > next {
                            usb::show_diagnosis(ui, self.platform, adb);
                            next = Instant::now() + secs(30);
                        }
                    },
                );
            }
            if !is(&state, "sideload") {
                usb::show_diagnosis(ui, self.platform, adb);
                return fail(
                    "Could not reach sideload mode. Leave the recovery on its sideload screen (Skyward: Install > 'Run adb sideload on the computer'; \
                     OrangeFox: 'Starting ADB sideload feature...') and run this script again once 'adb devices' lists the phone \
                     as 'sideload'. If it never does, please copy everything this script printed (including the 'USB:' lines) into a GitHub issue.",
                );
            }
        }
        Ok((state, rec_kind))
    }

    /// Ek: zip'ten okunan kernel seviyesi ve Android sürümü.
    fn show_release_info(&self, release: &ReleaseInfo) {
        let ui = self.ui;
        match release.boot {
            Some(b) => ui.plain(&format!("    Release kernel: {b}")),
            None => {
                ui.plain("    Release kernel: could not be read from the zip (no boot.img header)")
            }
        }
        if let Some(a) = release.android {
            let device = release.device.as_deref().unwrap_or("?");
            ui.plain(&format!("    Release system: Android {a} for {device}"));
        }
    }

    /// Ek: Android'deyken kurulu ROM'u okur. Recovery ve sideload modunda burada bir şey okunamaz.
    fn read_android_facts(&self, adb: &Adb, state: &str) -> PhoneFacts {
        if !is(state, "device") {
            return PhoneFacts::default();
        }
        let facts =
            dirty_flash::parse_android_probe(&adb.lines(&["shell", dirty_flash::ANDROID_PROBE]));
        match facts.android {
            Some(a) => {
                self.ui
                    .say(&format!("Installed ROM: {} (Android {a})", facts.rom));
                self.ui
                    .fact(Fact::InstalledRom, &format!("{} (Android {a})", facts.rom));
            }
            None => self
                .ui
                .yellow("    The installed ROM could not be read (getprop gave no answer)."),
        }
        facts
    }

    /// Ek: dirty flash kararını gösterir. "Format Data gerekli" ise durur (bayrakla yalnızca uyarır),
    /// "bilinmiyor" ise Format Data'yı önerir ve onay ister. Bu uygulama hiçbir şeyi formatlamaz.
    fn dirty_flash_gate(&self, verdict: &dirty_flash::Verdict) -> Result<()> {
        let ui = self.ui;
        ui.verdict(verdict);
        match verdict.outcome {
            Outcome::Supported => {
                ui.say("Dirty flash check: OK, your apps and data are kept");
                for r in &verdict.reasons {
                    ui.plain(&format!("    {r}"));
                }
            }
            Outcome::FormatRequired | Outcome::Unknown => {
                let title = if verdict.outcome == Outcome::FormatRequired {
                    "Dirty flash check: NOT POSSIBLE. Installing over this system would leave your data locked."
                } else {
                    "Dirty flash check: NOT CONFIRMED. Format Data is recommended before this install."
                };
                ui.blank();
                ui.yellow(title);
                for r in &verdict.reasons {
                    ui.yellow(&format!("    {r}"));
                }
            }
        }
        for n in &verdict.notes {
            ui.plain(&format!("    Note: {n}"));
        }
        let how = "Back up what you need, then in the recovery use Wipe > Factory reset (Skyward) or Format Data \
                   (OrangeFox/TWRP), and run this app again. This app never formats or wipes anything.";
        match verdict.outcome {
            Outcome::Supported => Ok(()),
            Outcome::FormatRequired if !self.opts.ignore_dirty_flash_check => fail(format!(
                "Dirty flash is not possible on this phone. Nothing was sent to the phone. {how} \
                 (If you are sure the check is wrong, --ignore-dirty-flash-check continues anyway.)"
            )),
            _ => {
                ui.yellow(&format!("    {how}"));
                if self
                    .ui
                    .confirm_risky("Continue without Format Data? Your data may be lost.")
                {
                    Ok(())
                } else {
                    Err(AppError::Cancelled)
                }
            }
        }
    }

    /// install.ps1: gönderim, sonuç kontrolleri ve OrangeFox'ta sideload ekranından çıkış.
    fn send(&self, adb: &Adb, zip: &Path, zip_bytes: u64, rec_kind: RecoveryKind) -> Result<()> {
        let ui = self.ui;
        ui.say(&format!("Sending {}", file_name(zip)));
        ui.plain("    Progress may stop around 47% with 'Total xfer: 1.00x'. That is normal: the phone keeps installing.");
        // Ek: gönderim sırasında yapılmaması gerekenler.
        ui.yellow("    Do not unplug the cable, close this window or touch the phone until this finishes.");

        let send_start = Instant::now();
        let sent = if ui.captures_output() {
            adb.sideload_captured(zip, |text| match transfer_percent(text) {
                Some(p) => ui.progress_at(
                    &format!("{p}% of the zip read by the phone"),
                    u64::from(p),
                    100,
                ),
                None => ui.plain(&format!("    {text}")),
            })
        } else {
            adb.sideload(zip)
        };
        let rc = sent.map_err(|e| AppError::Fail(format!("Could not start adb sideload: {e}")))?;
        let send_seconds = send_start.elapsed().as_secs_f64();
        ui.plain(&format!(
            "    adb finished with exit code {rc} after {} seconds.",
            send_seconds as u64
        ));

        // Başarısız bir aktarım asla "Done" ile bitmemeli: telefon yarım yazılmış bir sistemle açılabilir.
        if rc != 0 {
            return fail(format!(
                "The transfer did not finish (adb exit code {rc}). Do not restart into the system. Stay in the recovery, \
                 check its screen for an error, put it back on its sideload screen and run this script again."
            ));
        }
        // adb neredeyse hiçbir şey göndermeden de 0 ile bitebilir (ör. recovery sideload modundan çıktıysa).
        if transfer_too_fast(zip_bytes, send_seconds) {
            return fail(format!(
                "The transfer ended after {} seconds, too quickly for a {:.1} GB zip; \
                 it most likely did not go through. Do not restart into the system. Put the recovery back on its sideload \
                 screen and run this script again.",
                send_seconds as u64,
                zip_bytes as f64 / GIB as f64
            ));
        }

        // Aktarımdan sonra OrangeFox kurulum bitse de sideload ekranında kalabilir. Yalnızca OrangeFox/TWRP
        // tanındığında yapılır; Skyward ve bilinmeyen recovery'ye dokunulmaz, sonuç telefonda okunur.
        if rec_kind == RecoveryKind::OrangeFox {
            let state = wait_for_state(adb, secs(3), secs(30), |s| !is(s, "sideload"), |_| {});
            if is(&state, "sideload") {
                ui.say("Install finished; leaving the sideload screen");
                let _ = adb.text(&["reboot", "recovery"]);
            }
        }

        ui.say("Done. Check on the phone that the install ended without errors (Skyward: the result page; OrangeFox: the end of");
        ui.plain("    the install log), then restart into the system (Skyward: Reboot > System; OrangeFox: Reboot > System).");
        ui.plain("    The first start after an update can take a few minutes.");
        Ok(())
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Windows'ta canonicalize `\\?\C:\...` döndürür; kullanıcıya ve adb'ye düz yol verilir (Resolve-Path gibi).
pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootloader_to_model() {
        assert_eq!(model_from_bootloader("G780GXXSFEYC1"), Some("SM-G780G"));
        assert_eq!(model_from_bootloader("g781bxxu9fxa1"), Some("SM-G781B"));
        assert_eq!(model_from_bootloader("G781UXXU1"), None);
        assert_eq!(model_from_bootloader(""), None);
    }

    #[test]
    fn model_answer_normalized() {
        assert_eq!(normalize_model_answer("  sm-g780g "), "G780G");
        assert_eq!(normalize_model_answer("G781B"), "G781B");
        assert_eq!(normalize_model_answer("yes"), "YES");
    }

    #[test]
    fn rc_parsing_matches_regex() {
        assert_eq!(parse_rc("rc=0"), 0);
        assert_eq!(parse_rc("busy: formatting rc=2  "), 2);
        assert_eq!(
            parse_rc("/system/bin/sh: twrp: inaccessible or not found rc=127"),
            127
        );
        assert_eq!(parse_rc("no code here"), -1);
        assert_eq!(parse_rc("rc=x"), -1);
        assert_eq!(parse_rc(""), -1);
    }

    #[test]
    fn rc_is_stripped() {
        assert_eq!(strip_rc("busy: formatting rc=2"), "busy: formatting");
        assert_eq!(strip_rc("no code"), "no code");
    }

    #[test]
    fn probe_kinds() {
        assert_eq!(recovery_kind_from_probe("skyward"), RecoveryKind::Skyward);
        assert_eq!(
            recovery_kind_from_probe("orangefox"),
            RecoveryKind::OrangeFox
        );
        assert_eq!(recovery_kind_from_probe("unknown"), RecoveryKind::Unknown);
        assert_eq!(recovery_kind_from_probe(""), RecoveryKind::Unknown);
    }

    #[test]
    fn fast_transfer_threshold() {
        assert!(transfer_too_fast(3 * GIB, 5.0));
        assert!(!transfer_too_fast(3 * GIB, 30.0));
        assert!(!transfer_too_fast(GIB, 1.0)); // tam 1GB: "-gt 1GB" değil
    }

    #[test]
    fn transfer_percent_parsed() {
        assert_eq!(
            transfer_percent("serving: 'a (1).zip'  (~47%)    "),
            Some(47)
        );
        assert_eq!(transfer_percent("serving: 'a.zip'  (~130%)"), Some(100));
        assert_eq!(transfer_percent("Total xfer: 1.00x"), None);
        assert_eq!(transfer_percent("adb: failed to read command"), None);
    }

    #[test]
    fn battery_level_parsed() {
        let lines: Vec<String> = [
            "Current Battery Service state:",
            "  AC powered: false",
            "  level: 23",
            "  scale: 100",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(parse_battery_level(&lines), Some(23));
        assert_eq!(parse_battery_level(&[]), None);
    }

    #[test]
    fn verbatim_prefix_removed() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\a\b.zip")),
            PathBuf::from(r"C:\a\b.zip")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from("/tmp/a.zip")),
            PathBuf::from("/tmp/a.zip")
        );
    }
}
