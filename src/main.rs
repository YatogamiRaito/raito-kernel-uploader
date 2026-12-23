//! Raito Kernel Uploader: Raito ROM (One UI 9, Galaxy S20 FE) sürüm zip'ini adb sideload ile kurar.
//! install.ps1'in Rust'a taşınmış hali. Akış: installer.rs, işletim sistemine özgü kod: platform/.

mod adb;
mod checksum;
mod copy;
mod device;
mod error;
mod github;
mod gui;
mod guide;
mod installer;
mod lang;
mod outcome;
mod platform;
mod recovery;
mod report;
mod requirements;
mod rom;
mod tools;
mod ui;
mod usb;
mod watch;

use clap::{Args, Parser, Subcommand};
use error::AppError;
use platform::Platform;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use ui::{Console, Ui};

#[derive(Parser)]
#[command(
    name = "raito-kernel-uploader",
    version,
    about = "Installs a Raito ROM (One UI 9 for Galaxy S20 FE, SM-G780G / G781B / G7810 / G781N) release zip over adb sideload.",
    long_about = "Installs a Raito ROM release zip over adb sideload. Downloads Google's platform-tools if adb is \
                  missing, checks the phone model, verifies the zip against its .sha256 and sideloads it through \
                  Skyward, OrangeFox or TWRP. It never formats, wipes or erases anything.\n\n\
                  Example: raito-kernel-uploader S20FE-OneUI9-2026.12.18.zip",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    install: InstallArgs,
    /// Language of the app, e.g. en, tr, de (default: the system's; the log file is always in English)
    #[arg(long, global = true, value_name = "LANG")]
    lang: Option<lang::Lang>,
}

#[derive(Subcommand)]
enum Command {
    /// Install a release zip (the default when a zip is given directly)
    Install(InstallArgs),
    /// Open the window (the default when the app is double-clicked on Windows)
    Gui(InstallArgs),
    /// Show what is on the connected phone and check its health (reads only)
    Status(InstallArgs),
    /// Save a log of the connected phone for the developer, with personal data removed (reads only)
    Log(LogArgs),
    /// First install from stock or another ROM: show the steps for a model and download its checked files
    Guide(GuideArgs),
    /// Download the latest ROM release (not available yet; see the roadmap)
    DownloadRom,
}

#[derive(Args, Clone, Default)]
struct InstallArgs {
    /// The release zip. Its .sha256 must be next to it. Asked for when left out.
    #[arg(value_name = "ZIP")]
    zip_positional: Option<PathBuf>,
    /// Same as ZIP (install.ps1's -Zip also works)
    #[arg(
        short = 'z',
        long = "zip",
        value_name = "ZIP",
        conflicts_with = "zip_positional"
    )]
    zip: Option<PathBuf>,
    /// Do not ask for confirmations (the model and the installed ROM are still asked when they cannot be read)
    #[arg(short = 'y', long)]
    yes: bool,
    /// Use this adb instead of searching PATH or downloading platform-tools
    #[arg(long, value_name = "PATH")]
    adb: Option<PathBuf>,
    /// Do not wait for Enter before closing (Windows, when started by double-click)
    #[arg(long)]
    no_pause: bool,
    /// Plain output without colors
    #[arg(long)]
    no_color: bool,
    /// Do not ask GitHub whether a newer version of this app exists
    #[arg(long)]
    no_update_check: bool,
}

#[derive(Args, Clone, Default)]
struct LogArgs {
    #[command(flatten)]
    common: InstallArgs,
    /// Also save Android's full bug report (2-3 minutes; personal data is NOT removed from it)
    #[arg(long)]
    full: bool,
    /// Also read the list of root modules and the kernel log (asks the phone for root)
    #[arg(long)]
    root: bool,
}

#[derive(Args, Clone, Default)]
struct GuideArgs {
    /// The phone's model: SM-G780G, SM-G781B, SM-G7810 or SM-G781N
    #[arg(long)]
    model: String,
    /// Also download the model's recovery and vbmeta files here and check them
    #[arg(long, value_name = "FOLDER")]
    download: Option<PathBuf>,
}

/// Konsolda ne yapılacak.
#[derive(Clone, PartialEq)]
enum Mode {
    Guide {
        model: String,
        download: Option<PathBuf>,
    },
    Install,
    Status,
    Log {
        full: bool,
        root: bool,
    },
}

/// install.ps1 kullanıcılarının alışkanlığı: `-Zip x.zip` / `-zip x.zip` -> `--zip x.zip`.
fn powershell_compatible_args() -> Vec<OsString> {
    std::env::args_os()
        .map(|a| match a.to_str() {
            Some(s) if s.eq_ignore_ascii_case("-zip") => OsString::from("--zip"),
            _ => a,
        })
        .collect()
}

/// install.ps1'deki `$Here`: uygulamanın bulunduğu klasör.
fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Ek: zip verilmediyse yanında .sha256 olan zip'leri arar (çift tıkla açılış için).
fn find_release_zips(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_zip = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            if is_zip && path.is_file() && checksum::sha_file_for(&path).is_file() {
                let canon = std::fs::canonicalize(&path).unwrap_or(path);
                if !found.contains(&canon) {
                    found.push(canon);
                }
            }
        }
    }
    found.sort();
    found
}

/// Sürükle-bırak ile yapıştırılan yolun tırnaklarını ve boşluklarını temizler.
fn clean_dropped_path(input: &str) -> PathBuf {
    let s = input.trim();
    let s = s
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(s);
    PathBuf::from(s)
}

fn resolve_zip(ui: &Ui, args: &InstallArgs, here: &Path) -> Result<PathBuf, AppError> {
    if let Some(z) = args.zip.clone().or_else(|| args.zip_positional.clone()) {
        return Ok(z);
    }
    let mut dirs = vec![here.to_path_buf()];
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd);
    }
    let candidates = find_release_zips(&dirs);
    let interactive = std::io::stdin().is_terminal();
    if candidates.len() == 1 {
        let zip = candidates[0].clone();
        ui.say(&format!("Found release zip: {}", zip.display()));
        if ui.confirm_enter("Install this zip?") {
            return Ok(zip);
        }
        return Err(AppError::Cancelled);
    }
    if !interactive {
        return Err(AppError::Fail(
            "No zip given. Run: raito-kernel-uploader <S20FE-OneUI9-date>.zip (its .sha256 must be next to it)".into(),
        ));
    }
    if candidates.len() > 1 {
        ui.plain("Several release zips were found:");
        for c in &candidates {
            ui.plain(&format!("    {}", c.display()));
        }
    }
    ui.plain("Drag the release zip onto this window (or type its path) and press Enter.");
    match ui.read_line("Release zip") {
        Some(s) if !s.trim().is_empty() => Ok(clean_dropped_path(&s)),
        _ => Err(AppError::Cancelled),
    }
}

fn run_install(ui: &Ui, args: &InstallArgs, here: PathBuf) -> Result<(), AppError> {
    let zip = resolve_zip(ui, args, &here)?;
    let opts = installer::Options {
        zip,
        adb: args.adb.clone(),
    };
    installer::Installer::new(ui, platform::current(), here, opts).run()
}

/// `guide`: ilk kurulumun adımları; istenirse dosyaları indirir ve doğrular. Telefona dokunmaz.
fn run_guide(ui: &Ui, model: &str, download: Option<&Path>) -> Result<(), AppError> {
    let model = format!("SM-{}", installer::normalize_model_answer(model));
    if !guide::MODELS.contains(&model.as_str()) {
        return Err(AppError::Fail(format!(
            "{model} is not supported. Raito ROM is only for the SM-G780G, SM-G781B, SM-G7810 and SM-G781N."
        )));
    }
    let mut files = None;
    if let Some(dir) = download {
        let release = github::latest(github::RECOVERY_REPO, std::time::Duration::from_secs(20))
            .map_err(|e| {
                AppError::Fail(format!(
                    "Could not ask GitHub for the recovery release: {e}"
                ))
            })?;
        let found = guide::files_for(&model, &release).map_err(AppError::Fail)?;
        for asset in [&found.recovery, &found.vbmeta] {
            let path = github::fetch(asset, dir, &mut |text, f| {
                ui.progress_at(text, (f * 100.0) as u64, 100)
            })
            .map_err(AppError::Fail)?;
            ui.progress("");
            ui.say(&format!("Downloaded and checked: {}", path.display()));
        }
        files = Some(found);
    }
    ui.say(&format!("First install on the {model}"));
    for (i, (title, text)) in guide::steps(&model, files.as_ref()).iter().enumerate() {
        ui.plain(&format!("{}. {title}", i + 1));
        ui.plain(&format!("    {text}"));
    }
    Ok(())
}

/// `status`: bağlı telefonu (Android ya da recovery) okur ve sağlık kontrolünü yazar. Telefonda hiçbir şeyi değiştirmez.
fn run_status(
    ui: &Ui,
    platform: &dyn Platform,
    args: &InstallArgs,
    here: &Path,
) -> Result<(), AppError> {
    let (adb, _, state) = one_phone(ui, platform, args, here)?;
    if state == "recovery" {
        let snapshot = recovery::parse(&adb.lines(&["shell", recovery::RECOVERY_STATUS_PROBE]));
        if !snapshot.answered() {
            return Err(AppError::Fail(
                "The recovery did not answer. Open its main menu and try again.".into(),
            ));
        }
        recovery::print(ui, &snapshot);
        return Ok(());
    }
    if state != "device" {
        return Err(AppError::Fail(format!(
            "The phone is in '{state}' mode. The health check needs the phone started in Android with USB debugging \
             on, or in its recovery menu."
        )));
    }
    let snapshot = device::parse_snapshot(&adb.lines(&["shell", device::STATUS_PROBE]));
    if snapshot.props.is_empty() {
        return Err(AppError::Fail(
            "The phone did not answer. Unlock it and try again.".into(),
        ));
    }
    device::print(ui, &snapshot, &device::diagnose(&snapshot));
    Ok(())
}

/// adb'yi bulur; tek bir telefon bağlı olmalı. (adb, seri, durum)
fn one_phone(
    ui: &Ui,
    platform: &dyn Platform,
    args: &InstallArgs,
    here: &Path,
) -> Result<(adb::Adb, String, String), AppError> {
    let adb = adb::Adb::new(tools::locate_or_install_adb(
        ui,
        platform,
        here,
        args.adb.as_deref(),
    )?);
    let devices = adb.devices();
    match devices.as_slice() {
        [] => Err(AppError::Fail(
            "No phone found. Turn on USB debugging and connect the cable.".into(),
        )),
        [one] => {
            let (serial, state) = (one.serial.clone(), one.state.clone());
            Ok((adb, serial, state))
        }
        _ => Err(AppError::Fail(
            "More than one Android device is connected. Unplug the others.".into(),
        )),
    }
}

/// `log`: telefonun günlüğünü kişisel bilgiler silinmiş bir zip'e yazar.
fn run_log(
    ui: &Ui,
    platform: &dyn Platform,
    args: &InstallArgs,
    here: &Path,
    full: bool,
    root: bool,
) -> Result<(), AppError> {
    let (adb, serial, state) = one_phone(ui, platform, args, here)?;
    let dir = log_dir(platform, here);
    let saved = report::save(&adb, &serial, &state, &dir, &dir, root, |text, f| {
        ui.progress_at(text, (f * 100.0) as u64, 100)
    })
    .map_err(AppError::Fail)?;
    ui.progress("");
    ui.say(&format!(
        "Log saved ({} files): {}",
        saved.files,
        saved.path.display()
    ));
    let removed: Vec<String> = saved
        .removed
        .iter()
        .map(|(k, n)| format!("{k} ({n})"))
        .collect();
    if !removed.is_empty() {
        ui.plain(&format!("    Removed: {}", removed.join(", ")));
    }
    if saved.root == Some(false) {
        ui.yellow(&format!("    {}", report::ROOT_DENIED));
    }
    if full {
        if state != "device" {
            return Err(AppError::Fail(
                "The full bug report needs the phone started in Android.".into(),
            ));
        }
        ui.plain("    Making Android's full bug report, this takes 2-3 minutes...");
        let path =
            report::bugreport(&adb, &dir, |t| ui.progress(t.trim())).map_err(AppError::Fail)?;
        ui.progress("");
        ui.say(&format!("Bug report saved: {}", path.display()));
        ui.yellow("    The bug report still contains personal data (accounts, Wi-Fi names). Send it only privately.");
    }
    ui.plain("    Send the file to the developer in a private message, not in a public group.");
    Ok(())
}

fn log_file_name() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("raito-kernel-uploader-{secs}.log")
}

/// Log klasörü: uygulama klasörü yazılabiliyorsa orası, değilse kullanıcı veri klasörü, o da yoksa geçici klasör.
pub(crate) fn open_log(ui: &mut Ui, platform: &dyn Platform, here: &Path) {
    ui.open_log(&log_dir(platform, here), &log_file_name());
}

/// Günlüklerin klasörü (bkz. `open_log`).
pub(crate) fn log_dir(platform: &dyn Platform, here: &Path) -> PathBuf {
    [
        Some(here.join("logs")),
        platform.user_data_dir().map(|d| d.join("logs")),
    ]
    .into_iter()
    .flatten()
    .find(|d| tools::is_writable_dir(d))
    .unwrap_or_else(std::env::temp_dir)
}

/// Pencereyi açar. Açılamazsa (ör. OpenGL sürücüsü yok) None döner ve kurulum konsolda sürer.
fn run_gui(platform: &'static dyn Platform, args: &InstallArgs, here: &Path) -> Option<ExitCode> {
    let zip = args.zip.clone().or_else(|| args.zip_positional.clone());
    let mut found = find_release_zips(&[here.to_path_buf()]);
    let opts = gui::Options {
        // Yanında tek bir sürüm zip'i varsa seçili gelir; kurulum yine düğmeyle başlar.
        zip: zip.or_else(|| (found.len() == 1).then(|| installer::strip_verbatim(found.remove(0)))),
        adb: args.adb.clone(),
        here: here.to_path_buf(),
        update_check: !args.no_update_check,
    };
    match gui::run(platform, opts) {
        Ok(()) => Some(ExitCode::SUCCESS),
        Err(e) if e.opened => {
            platform.ensure_console();
            eprintln!("The window closed because of an error: {}", e.message);
            Some(ExitCode::from(1))
        }
        Err(e) => {
            platform.ensure_console();
            println!(
                "The window could not be opened ({}). Continuing here instead.",
                e.message
            );
            None
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse_from(powershell_compatible_args());
    let platform = platform::current();
    let here = app_dir();
    let mut mode = Mode::Install;
    let (args, download_rom, window) = match cli.command {
        Some(Command::Install(a)) => (a, false, false),
        Some(Command::Gui(a)) => (a, false, true),
        Some(Command::Status(a)) => {
            mode = Mode::Status;
            (a, false, false)
        }
        Some(Command::Log(a)) => {
            mode = Mode::Log {
                full: a.full,
                root: a.root,
            };
            (a.common, false, false)
        }
        Some(Command::Guide(a)) => {
            mode = Mode::Guide {
                model: a.model,
                download: a.download,
            };
            (InstallArgs::default(), false, false)
        }
        Some(Command::DownloadRom) => (InstallArgs::default(), true, false),
        None => {
            let a = cli.install;
            // Konsola özgü bir seçenek verildiyse çift tık benzeri açılışta da konsolda kalınır.
            let window = platform.opened_from_desktop() && !a.yes && !a.no_pause && !a.no_color;
            (a, false, window)
        }
    };
    lang::set(cli.lang.unwrap_or_else(|| {
        let lang = lang::preferred(platform);
        if window {
            lang
        } else {
            lang::for_console(lang)
        }
    }));
    if window {
        if let Some(code) = run_gui(platform, &args, &here) {
            return code;
        }
    } else if platform.opened_from_desktop() {
        platform.ensure_console();
    }

    let color = !args.no_color
        && std::env::var_os("NO_COLOR").is_none()
        && std::io::stdout().is_terminal()
        && platform.enable_ansi();
    let mut ui = Ui::new(Box::new(Console::new(color, args.yes)));
    open_log(&mut ui, platform, &here);

    // Kurulumu bekletmesin: ayrı iş parçacığında sorulur, cevap geldiyse sonda yazılır.
    let newer = (mode == Mode::Install && !download_rom && !args.no_update_check)
        .then(|| std::thread::spawn(github::newer_self));

    let result = if download_rom {
        use rom::RomSource;
        let source = rom::GithubReleases::default();
        match source.latest() {
            Ok(r) => {
                ui.say(&format!("Latest release: {}", r.tag));
                Ok(())
            }
            Err(e) => Err(AppError::Fail(format!(
                "{e}. Download the zip and its .sha256 from {} and run: raito-kernel-uploader <zip>",
                source.releases_page()
            ))),
        }
    } else if let Mode::Guide { model, download } = &mode {
        run_guide(&ui, model, download.as_deref())
    } else if mode == Mode::Status {
        run_status(&ui, platform, &args, &here)
    } else if let Mode::Log { full, root } = mode {
        run_log(&ui, platform, &args, &here, full, root)
    } else {
        run_install(&ui, &args, here)
    };

    let code = match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            ui.error(&e.to_string());
            if let Some(p) = ui.log_path() {
                ui.plain(&format!("    A log of this run is in {}", p.display()));
            }
            ExitCode::from(1)
        }
    };

    if let Some(newer) = newer.filter(|t| t.is_finished())
        && let Ok(Some(release)) = newer.join()
    {
        ui.yellow(&format!(
            "A newer version of this app is available: {} ({})",
            release.tag, release.page
        ));
    }

    // Ek: Windows'ta çift tıkla açıldıysa pencere hemen kapanıp mesaj kaybolmasın.
    if !args.no_pause && platform.launched_in_own_console() && std::io::stdin().is_terminal() {
        let _ = ui.read_line("Press Enter to close this window");
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_paths_are_cleaned() {
        assert_eq!(
            clean_dropped_path("\"C:\\a b\\x.zip\" "),
            PathBuf::from("C:\\a b\\x.zip")
        );
        assert_eq!(
            clean_dropped_path("'/tmp/x.zip'"),
            PathBuf::from("/tmp/x.zip")
        );
        assert_eq!(
            clean_dropped_path("/tmp/x.zip"),
            PathBuf::from("/tmp/x.zip")
        );
    }

    #[test]
    fn cli_parses_positional_and_flag() {
        let c = Cli::try_parse_from(["rku", "a.zip", "-y"]).unwrap();
        assert_eq!(c.install.zip_positional, Some(PathBuf::from("a.zip")));
        assert!(c.install.yes);
        let c = Cli::try_parse_from(["rku", "--zip", "b.zip"]).unwrap();
        assert_eq!(c.install.zip, Some(PathBuf::from("b.zip")));
        assert!(
            Cli::try_parse_from(["rku", "download-rom"])
                .unwrap()
                .command
                .is_some()
        );
    }
}
