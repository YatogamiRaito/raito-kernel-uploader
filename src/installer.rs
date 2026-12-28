//! Kurulum akışı: install.ps1'in satır satır Rust karşılığı + ek ön kontroller ve yönlendirmeler.
//!
//! Her blok, install.ps1'deki karşılığını yorumda belirtir. "Ek:" ile başlayan yorumlar betikte olmayan,
//! sonradan eklenen kontrolleri işaretler. Betikteki metinler (kullanıcıya gösterilen İngilizce cümleler)
//! değiştirilmeden taşındı; böylece README ve XDA'daki talimatlar geçerli kalır.

use crate::adb::Adb;
use crate::checksum;
use crate::error::{AppError, Result, fail};
use crate::outcome::{self, Outcome, Trace};
use crate::platform::Platform;
use crate::requirements::{
    self, Answer, Firmware, FormatData, InstalledRom, PhoneFacts, Plan, ReleaseInfo,
};
use crate::tools;
use crate::ui::{End, Fact, Throttle, Ui, human_bytes};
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
    pub fn display_name(self) -> &'static str {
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
    } else if upper.starts_with("G7810") {
        Some("SM-G7810")
    } else if upper.starts_with("G781N") {
        Some("SM-G781N")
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

        // ---- [3/6] install.ps1 "# 2. zip + checksum" -----------------------------------------
        self.step(3);
        self.verify_checksum(&zip, &sha_file, &expected)?;
        // Ek: zip'teki kernel seviyesi, Android sürümü ve istediği en düşük firmware.
        let release = requirements::read_release_info(&zip);
        self.show_release_info(&release);

        // ---- [4/6] install.ps1 "# 3. device" -------------------------------------------------
        self.step(4);
        let state = self.find_phone(&adb)?;
        ui.say(&format!("Phone state: {state}"));
        let (model, bootloader) = self.check_model(&adb, &state)?;
        ui.fact(Fact::Phone, &model);
        // Ek: zip bu modeli reddediyorsa (E3004) dakikalar süren aktarımdan sonra değil, burada dur.
        if let Some(models) = requirements::refused_model(&model, &release) {
            return fail(format!(
                "This release is not for the {model}: the zip accepts only {} and would stop with E3004 in the recovery. \
                 Nothing was sent to the phone. Download a release that supports the {model}.",
                models.join(", ")
            ));
        }
        // Ek: stok firmware gerekli mi ve kurulu ROM ne? İkisi de telefon yeniden başlatılmadan önce bilinir;
        // /data ve kernel seviyesi recovery'de okunur ve son karar sideload'dan hemen önce verilir.
        let firmware = requirements::check_firmware(bootloader.as_deref(), &release);
        if let Firmware::Ok { current } = &firmware {
            ui.say(&format!(
                "Firmware OK: {current}, stock firmware is not needed"
            ));
        }
        let mut facts = self.read_android_facts(&adb, &state);
        let early = requirements::decide(&facts, &release, firmware.clone(), None);
        if early.blocked() {
            return self.show_plan(&early, &facts, &model);
        }
        self.check_battery(&adb, &state)?;

        // Ek: telefona dokunmadan önce özet ve tek onay noktası.
        let zip_bytes = fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
        ui.blank();
        ui.plain(&format!("    Phone:   {model} ({state})"));
        if facts.rom != InstalledRom::Unknown {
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
        let (state, rec_kind) = self.enter_recovery(&adb, state, &mut facts)?;
        // Ek: telefona bir şey gönderilmeden önceki son karar.
        let plan = self.confirm_plan(&facts, &release, firmware, &model)?;
        // Ek: eski bir kurulumun izi bu kurulumun sonucu sanılmasın.
        let before = is(&state, "recovery").then(|| self.read_trace(&adb));
        let state = self.enter_sideload(&adb, state, rec_kind)?;
        debug_assert!(is(&state, "sideload"));

        // ---- [6/6] Gönderim ------------------------------------------------------------------
        self.step(6);
        self.send(&adb, &zip, zip_bytes, rec_kind)?;
        self.finish(&adb, zip_bytes, before.as_ref(), &plan, &facts)
    }

    fn read_trace(&self, adb: &Adb) -> Trace {
        outcome::parse(&adb.lines(&["shell", outcome::OUTCOME_PROBE]))
    }

    /// Ek: recovery'nin kaydından sonucu okur; kurulduysa ve kullanıcı isterse telefonu başlatıp açılışı izler.
    fn finish(
        &self,
        adb: &Adb,
        zip_bytes: u64,
        before: Option<&Trace>,
        plan: &Plan,
        facts: &PhoneFacts,
    ) -> Result<()> {
        let ui = self.ui;
        ui.say("Reading the result from the recovery");
        let deadline = Instant::now() + secs(90);
        let mut state;
        let result = loop {
            state = adb.state();
            let result = if is(&state, "recovery") {
                outcome::judge(before, &self.read_trace(adb), zip_bytes)
            } else {
                Outcome::Unknown
            };
            // Kaydı okunamayan bir recovery'de boşuna beklenmez; telefon geri gelmediyse süre dolana kadar beklenir.
            let waited = Instant::now() + secs(75) > deadline;
            if result != Outcome::Unknown
                || Instant::now() > deadline
                || (is(&state, "recovery") && waited)
            {
                break result;
            }
            ui.progress("Waiting for the recovery's result...");
            sleep(secs(3));
        };
        match result {
            Outcome::Failed(why) if why.starts_with("E3") => fail(format!(
                "The zip refused this phone: {why} It checks this before it writes anything, so the system on the phone is \
                 unchanged. Choose Reboot > System in the recovery to use the phone as before."
            )),
            Outcome::Failed(why) => fail(format!(
                "The release was sent, but the recovery did not install it: {why} Do not restart into the system: it may \
                 be half written. Stay in the recovery and run this app again. If it stops the same way, save a log \
                 here and open a GitHub issue."
            )),
            Outcome::Unknown => {
                ui.yellow(
                    "==> The release was sent, but the recovery's result could not be read here.",
                );
                ui.plain("    Check on the phone that the install ended without errors (Skyward: the result page; OrangeFox: the end of the install log), then restart into the system (Reboot > System).");
                self.first_start_notes();
                ui.end(&End::Sent);
                Ok(())
            }
            Outcome::Installed => {
                ui.say("Done. The recovery installed the release without errors.");
                if !ui.confirm_enter(
                    "The release is installed. The phone will restart into Android now.",
                ) {
                    ui.plain("    Restart it yourself when you are ready: Reboot > System in the recovery.");
                    self.first_start_notes();
                    ui.end(&End::Installed);
                    return Ok(());
                }
                self.start_android(adb, plan, facts)
            }
        }
    }

    fn first_start_notes(&self) {
        let ui = self.ui;
        ui.plain("    The first start can take several minutes. Do not turn the phone off while the Samsung logo is shown.");
        ui.plain("    If it does not finish, see 'If the first boot does not finish' in the README before doing anything else.");
    }

    /// Ek: telefonu Android'e başlatır. Güncellemede USB hata ayıklama açık kaldığı için açılış izlenebilir; temiz
    /// kurulumda ayar silinmiştir, izlenemez.
    fn start_android(&self, adb: &Adb, plan: &Plan, facts: &PhoneFacts) -> Result<()> {
        let ui = self.ui;
        ui.say("Restarting the phone into Android");
        let _ = adb.text(&["reboot"]);
        self.first_start_notes();
        if plan.format != FormatData::NotNeeded {
            ui.plain("    After Format Data USB debugging is off, so the start cannot be followed from here. Finish the setup on the phone.");
            ui.end(&End::Installed);
            return Ok(());
        }
        let started = Instant::now();
        let deadline = started + secs(15 * 60);
        while Instant::now() < deadline {
            sleep(secs(5));
            ui.progress(&format!(
                "Waiting for Android to start... {} min",
                started.elapsed().as_secs() / 60
            ));
            if !is(&adb.state(), "device")
                || adb.text(&["shell", "getprop sys.boot_completed"]) != "1"
            {
                continue;
            }
            let now = requirements::parse_android_probe(
                &adb.lines(&["shell", requirements::ANDROID_PROBE]),
            );
            if facts.rom == InstalledRom::Unknown {
                ui.say(&format!("Android has started: {} is running.", now.rom));
            } else {
                ui.say(&format!(
                    "Android has started: {} is running (before: {}).",
                    now.rom, facts.rom
                ));
            }
            ui.end(&End::Running(now.rom.to_string()));
            return Ok(());
        }
        ui.yellow("    Android did not report within 15 minutes that it has started.");
        ui.plain("    If the phone works, USB debugging is off or this computer is not allowed yet: nothing else is needed.");
        ui.plain("    If it is still on the Samsung logo, follow 'If the first boot does not finish' in the README.");
        ui.end(&End::NotSeen);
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
                    "{} is not a zip file. Give the release zip (S20FE-OneUI9-<version>.zip), not the .sha256 or another file.",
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
            ui.yellow("    The phone has not allowed this computer yet. Unlock it and tap 'Allow' on the 'Allow USB debugging?' prompt (tick 'Always allow from this computer'). Waiting up to 60 seconds...");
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
    /// Modeli ve okunabildiyse bootloader sürümünü döner.
    fn check_model(&self, adb: &Adb, state: &str) -> Result<(String, Option<String>)> {
        let ui = self.ui;
        if is(state, "sideload") {
            ui.yellow("The phone is already in sideload mode, so its model cannot be read.");
            // "yes" değil model adı sorulur: OrangeFox'un Format Data'sı da "yes" ister ve güncelleme asla formatlamamalı.
            let answer = ui
                .choose(
                    "the model from the phone's label or Settings > About phone",
                    &[
                        ("G780G", "SM-G780G (4G)"),
                        ("G781B", "SM-G781B (5G)"),
                        ("G7810", "SM-G7810 (5G, China/Hong Kong)"),
                        ("G781N", "SM-G781N (5G, Korea)"),
                    ],
                )
                .unwrap_or_default();
            let answer = normalize_model_answer(&answer);
            if !["G780G", "G781B", "G7810", "G781N"].contains(&answer.as_str()) {
                return fail(
                    "Not confirmed (only G780G, G781B, G7810 and G781N are supported). Go back to the recovery's main screen and run this app again.",
                );
            }
            ui.say(&format!("Model confirmed by the user: SM-{answer}"));
            Ok((format!("SM-{answer}"), None))
        } else {
            let bootloader = adb.text(&["shell", "getprop ro.boot.bootloader"]);
            let Some(model) = model_from_bootloader(&bootloader) else {
                return fail(format!(
                    "This phone reports bootloader '{bootloader}'. Only SM-G780G, SM-G781B, SM-G7810 and SM-G781N are supported. Do not flash other models."
                ));
            };
            ui.say(&format!("Model OK: {model} ({bootloader})"));
            Ok((model.to_string(), Some(bootloader)))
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
                    "    The battery is at {l}%. An install that stops halfway can leave the phone unable to start; charge it to at least {LOW_BATTERY_PERCENT}% first, or keep it on the charger."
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

    /// install.ps1 "# 4. recovery + sideload", ilk yarı: recovery'ye geçiş ve recovery türünü bulma.
    fn enter_recovery(
        &self,
        adb: &Adb,
        mut state: String,
        facts: &mut PhoneFacts,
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
                    "Phone did not come up in recovery. Boot into the recovery (Skyward or OrangeFox) manually and run this app again.",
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
            requirements::apply_recovery_probe(
                &adb.lines(&["shell", requirements::RECOVERY_PROBE]),
                facts,
            );
        }
        Ok((state, rec_kind))
    }

    /// İkinci yarı: sideload modunu başlatma ve bekleme.
    fn enter_sideload(
        &self,
        adb: &Adb,
        mut state: String,
        rec_kind: RecoveryKind,
    ) -> Result<String> {
        let ui = self.ui;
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
                ui.yellow("    Finish or leave what it is doing on the phone; this app waits for sideload mode.");
            } else if twrp_rc == 127 || twrp_out.to_ascii_lowercase().contains("not found") {
                ui.yellow("    This recovery has no 'twrp' command (an older Skyward). On the phone open Install > 'Run adb sideload on the computer'; this app waits for it.");
            } else if rec_kind == RecoveryKind::Skyward {
                ui.plain("    Skyward now shows its sideload page. It is waiting for the zip from this PC: do not cancel it.");
            } else if rec_kind == RecoveryKind::OrangeFox {
                ui.plain("    OrangeFox now shows 'Installing OTA...', 'Running OpenRecoveryScript' and 'Starting ADB sideload feature...'. That is normal: it is waiting for the zip from this PC. Do not cancel it and do not reboot the phone.");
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
                ui.yellow("Leave the phone on the sideload screen. Unplug the USB cable and plug it in again; if that does not help, turn the USB-C plug around or use another USB port. Waiting up to 3 minutes...");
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
                     OrangeFox: 'Starting ADB sideload feature...') and run this app again once 'adb devices' lists the phone \
                     as 'sideload'. If it never does, please copy this app's whole log (including the 'USB:' lines) into a GitHub issue.",
                );
            }
        }
        Ok(state)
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
            requirements::parse_android_probe(&adb.lines(&["shell", requirements::ANDROID_PROBE]));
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

    /// Ek: recovery'de okunanlarla son karar. Kurulu ROM okunamadıysa kullanıcıya sorulur; cevap alınamazsa durulur.
    fn confirm_plan(
        &self,
        facts: &PhoneFacts,
        release: &ReleaseInfo,
        firmware: Firmware,
        model: &str,
    ) -> Result<Plan> {
        let ui = self.ui;
        let mut plan = requirements::decide(facts, release, firmware.clone(), None);
        if plan.format == FormatData::Ask {
            ui.blank();
            ui.yellow("The installed ROM cannot be read in this mode. Your data is kept only when the phone already runs Raito ROM.");
            ui.plain("    RAITO:     Raito ROM is installed and you are updating it.");
            ui.plain(
                "    FORMATTED: you already did Format Data / Factory reset for this install.",
            );
            ui.plain("    OTHER:     another ROM is installed (stock One UI, UN1CA or any other).");
            // "yes" sorulmaz (OrangeFox'un Format Data'sı da "yes" ister) ve `--yes` bu soruyu geçmez.
            let typed = ui
                .choose(
                    "what is on the phone now",
                    &[
                        ("RAITO", "Raito ROM"),
                        ("FORMATTED", "Nothing, I did Format Data"),
                        ("OTHER", "Another ROM"),
                    ],
                )
                .unwrap_or_default();
            let answer = match typed.trim().to_ascii_uppercase().as_str() {
                "RAITO" => Answer::Raito,
                "FORMATTED" => Answer::Formatted,
                "OTHER" => Answer::OtherRom,
                _ => {
                    return fail(
                        "Not confirmed what is on the phone, so nothing was sent to it. Start the phone in Android with USB \
                         debugging on and run this app again, so it can read the installed ROM itself.",
                    );
                }
            };
            plan = requirements::decide(facts, release, firmware, Some(answer));
        }
        self.show_plan(&plan, facts, model)?;
        Ok(plan)
    }

    /// Ek: ne gerektiğini gösterir; kullanıcının önce yapması gereken bir şey varsa adımlarıyla durur.
    /// Bu uygulama hiçbir şeyi formatlamaz ve firmware kurmaz.
    fn show_plan(&self, plan: &Plan, facts: &PhoneFacts, model: &str) -> Result<()> {
        let ui = self.ui;
        ui.plan(plan);
        ui.blank();
        let too_old = matches!(plan.firmware, Firmware::TooOld { .. });
        let (title, ok) = match plan.format {
            _ if too_old => ("Stock firmware: NEEDED FIRST", false),
            FormatData::NotNeeded => ("Format Data: not needed, your apps and data are kept", true),
            FormatData::Done => ("Format Data: done, this is a clean install", true),
            FormatData::Required | FormatData::Ask => ("Format Data: NEEDED FIRST", false),
        };
        if ok {
            ui.say(title);
        } else {
            ui.yellow(title);
        }
        for r in &plan.reasons {
            ui.plain(&format!("    {r}"));
        }
        for n in &plan.notes {
            ui.plain(&format!("    Note: {n}"));
        }
        if ok {
            if plan.format == FormatData::NotNeeded {
                // install.ps1'deki uyarı. Başka bir ROM'dan gelene gösterilmez: onlara Format Data gerekir.
                ui.yellow("    Do not use Factory reset / Format Data to update: it erases the whole phone.");
            }
            return Ok(());
        }
        let readme = "https://github.com/YatogamiRaito/s20fe-oneui9#installation";
        if too_old {
            return fail(format!(
                "Nothing was sent to the phone. Back up everything, install the latest official Samsung firmware for {model} \
                 (with Odin, or with Software update when the phone still runs stock One UI), then follow \
                 'First-time install': {readme}"
            ));
        }
        let format = "Back up everything to the PC (Format Data erases the internal storage too). In the recovery use Wipe > \
                      Factory reset > Keep nothing (Skyward) or Wipe > Format Data (OrangeFox/TWRP), stay in the recovery and \
                      run this app again.";
        if matches!(facts.rom, InstalledRom::OneUi { .. }) {
            return fail(format!(
                "Nothing was sent to the phone. You do not have to reinstall stock, but the phone needs the recovery and \
                 vbmeta first if it does not have them yet: {readme} . Then: {format}"
            ));
        }
        fail(format!(
            "Nothing was sent to the phone. Stock firmware is not needed. {format}"
        ))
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
                 check its screen for an error, put it back on its sideload screen and run this app again."
            ));
        }
        // adb neredeyse hiçbir şey göndermeden de 0 ile bitebilir (ör. recovery sideload modundan çıktıysa).
        if transfer_too_fast(zip_bytes, send_seconds) {
            return fail(format!(
                "The transfer ended after {} seconds, too quickly for a {:.1} GB zip; \
                 it most likely did not go through. Do not restart into the system. Put the recovery back on its sideload \
                 screen and run this app again.",
                send_seconds as u64,
                zip_bytes as f64 / GIB as f64
            ));
        }

        // Aktarımdan sonra OrangeFox kurulum bitse de sideload ekranında kalabilir. Yalnızca OrangeFox/TWRP
        // tanındığında yapılır; Skyward ve bilinmeyen recovery'ye dokunulmaz, sonuç telefonda okunur.
        if rec_kind == RecoveryKind::OrangeFox {
            let state = wait_for_state(adb, secs(3), secs(30), |s| !is(s, "sideload"), |_| {});
            if is(&state, "sideload") {
                ui.say("The transfer is over; leaving the sideload screen");
                let _ = adb.text(&["reboot", "recovery"]);
            }
        }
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
