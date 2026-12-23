//! Testler ve pencereyi telefonsuz denemek için sahte adb. Gerçek adb'yi hiç çağırmaz.
//!
//! Durumunu `FAKE_ADB_DIR` klasöründeki dosyalardan okur ve her çağrıyı oradaki `log` dosyasına yazar:
//! `state`, `devices`, `bootloader`, `recovery_kind`, `android_probe`, `recovery_probe`, `battery`,
//! `outcome_before` ve `outcome` (gönderimden önce ve sonra okunan kurulum kaydı), `booted_probe` (yeniden başladıktan
//! sonraki `android_probe`), `su`, `status_probe`, `recovery_status`, `getprop`, `date`, `logcat`, `sideload_rc` ve `sideload_ms` (gönderimin süresi; verilirse gerçek adb gibi yüzde yazılır).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let Some(dir) = std::env::var_os("FAKE_ADB_DIR").map(PathBuf::from) else {
        eprintln!("FAKE_ADB_DIR is not set");
        return ExitCode::from(2);
    };
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log"))
        .unwrap();
    writeln!(log, "{}", args.join(" ")).unwrap();

    let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_default();
    let show = |name: &str| print!("{}", read(name));
    let set_state = |state: &str| fs::write(dir.join("state"), state).unwrap();
    let state = read("state").trim().to_string();
    let arg = |i: usize| args.get(i).map_or("", String::as_str);

    match arg(0) {
        "version" => println!("Android Debug Bridge version 1.0.41 (fake)"),
        "devices" => {
            println!("List of devices attached");
            if dir.join("devices").is_file() {
                show("devices");
            } else if !state.is_empty() {
                println!("R58N1\t{state}");
            }
        }
        "get-state" => {
            if state.is_empty() {
                eprintln!("error: no devices/emulators found");
                return ExitCode::from(1);
            }
            println!("{state}");
        }
        "shell" => match arg(1) {
            "getprop ro.boot.bootloader" => show("bootloader"),
            "dumpsys battery" => println!("  level: {}", battery(&read("battery"))),
            "twrp sideload; echo rc=$?" => {
                set_state("sideload");
                println!("rc=0");
            }
            c if c.starts_with("cat") && c.ends_with("capacity") => {
                println!("{}", battery(&read("battery")));
            }
            c if c.starts_with("if") => show("recovery_kind"),
            c if c.starts_with("for p in ") => show("android_probe"),
            c if c.starts_with("b=/dev/block/") => show("recovery_probe"),
            c if c.starts_with("echo ==props") => show("status_probe"),
            c if c.starts_with("echo ==rprops") => show("recovery_status"),
            c if c.starts_with("echo ==timeline") => show(if dir.join("sent").is_file() {
                "outcome"
            } else {
                "outcome_before"
            }),
            "getprop sys.boot_completed" => println!("1"),
            "getprop" => show("getprop"),
            // `su` dosyası yoksa root verilmemiş telefon gibi davranır.
            c if c.starts_with("su -c") && !dir.join("su").is_file() => {
                println!("/system/bin/sh: su: inaccessible or not found");
            }
            "su -c 'dmesg'" => println!("[    0.000000] Linux version 4.19.325-fake"),
            c if c.starts_with("su -c") => show("su"),
            "date +%Y%m%d-%H%M%S" => show("date"),
            c if c.starts_with("logcat -d -v threadtime") => show("logcat"),
            _ => {}
        },
        // Hedefsiz `reboot` Android'e döner.
        "reboot" if arg(1).is_empty() => {
            set_state("device");
            if dir.join("booted_probe").is_file() {
                fs::copy(dir.join("booted_probe"), dir.join("android_probe")).unwrap();
            }
        }
        "reboot" => set_state(arg(1)),
        "bugreport" => {
            // Samsung telefonlar raporu dumpstate-<tarih>.zip adıyla verir; AOSP adı bugreport_name ile seçilir.
            let name = match read("bugreport_name").trim() {
                "" => "dumpstate-2026-12-20-01-34-19.zip".to_string(),
                name => name.to_string(),
            };
            println!("[ 50%] generating {name}");
            fs::write(PathBuf::from(arg(1)).join(&name), "PK").unwrap();
            println!("[100%] generating {name}");
        }
        "sideload" => {
            if !PathBuf::from(std::env::args_os().nth(2).unwrap_or_default()).is_file() {
                return ExitCode::from(9);
            }
            if let Ok(ms) = read("sideload_ms").trim().parse::<u64>() {
                for percent in 0..=47 {
                    print!("\rserving: '{}'  (~{percent}%)    ", arg(1));
                    std::io::stdout().flush().unwrap();
                    std::thread::sleep(Duration::from_millis(ms / 48));
                }
                println!("\rTotal xfer: 1.00x");
            }
            fs::write(dir.join("sent"), "").unwrap();
            // Skyward kurulumdan sonra recovery'ye kendisi döner; OrangeFox sideload ekranında kalabilir.
            if read("recovery_kind").trim() == "skyward" {
                set_state("recovery");
            }
            return ExitCode::from(read("sideload_rc").trim().parse::<u8>().unwrap_or(0));
        }
        _ => {}
    }
    ExitCode::SUCCESS
}

fn battery(file: &str) -> &str {
    match file.trim() {
        "" => "80",
        level => level,
    }
}
