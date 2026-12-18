//! Linux uygulaması. USB tanılaması /sys/bus/usb/devices üzerinden yapılır.

use super::{Platform, UsbDevice, unix_common};
use std::fs;
use std::path::{Path, PathBuf};

pub struct LinuxPlatform;

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

impl Platform for LinuxPlatform {
    fn name(&self) -> &'static str {
        "Linux"
    }

    fn platform_tools_url(&self) -> &'static str {
        "https://dl.google.com/android/repository/platform-tools-latest-linux.zip"
    }

    fn adb_file_name(&self) -> &'static str {
        "adb"
    }

    fn enable_ansi(&self) -> bool {
        true
    }

    fn is_elevated(&self) -> Option<bool> {
        Some(unix_common::is_root())
    }

    fn free_space(&self, path: &Path) -> Option<u64> {
        unix_common::free_space(path)
    }

    /// Her USB aygıtı için Windows biçiminde bir kimlik üretilir; böylece tanılama mantığı ortak kalır.
    /// Linux'ta adb için çekirdek sürücüsü gerekmez; asıl sorun /dev/bus/usb düğümüne yazma izni olur.
    /// Bu yüzden durum: düğüm okunup yazılabiliyorsa "OK", değilse "Error".
    fn usb_devices(&self) -> Option<Vec<UsbDevice>> {
        let entries = fs::read_dir("/sys/bus/usb/devices").ok()?;
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let dir = entry.path();
            let (Some(vid), Some(pid)) = (
                read_trim(&dir.join("idVendor")),
                read_trim(&dir.join("idProduct")),
            ) else {
                continue; // arayüz düğümleri (1-1:1.0) atlanır
            };
            let serial = read_trim(&dir.join("serial")).unwrap_or_default();
            let product = read_trim(&dir.join("product")).unwrap_or_else(|| "USB device".into());
            let status = match (
                read_trim(&dir.join("busnum")).and_then(|b| b.parse::<u32>().ok()),
                read_trim(&dir.join("devnum")).and_then(|d| d.parse::<u32>().ok()),
            ) {
                (Some(bus), Some(dev)) => {
                    let node = format!("/dev/bus/usb/{bus:03}/{dev:03}");
                    if fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&node)
                        .is_ok()
                    {
                        "OK"
                    } else {
                        "Error"
                    }
                }
                _ => "Unknown",
            };
            out.push(UsbDevice {
                status: status.to_string(),
                friendly_name: product,
                instance_id: format!(
                    "USB\\VID_{}&PID_{}\\{}",
                    vid.to_uppercase(),
                    pid.to_uppercase(),
                    serial
                ),
            });
        }
        Some(out)
    }

    fn usb_driver_hint(&self) -> &'static [&'static str] {
        &[
            "    Linux sees the sideload device but this user cannot open it. Add a udev rule, for example",
            "    /etc/udev/rules.d/51-android.rules with: SUBSYSTEM==\"usb\", ATTR{idVendor}==\"18d1\", MODE=\"0666\"",
            "    (and the same line for 04e8), then run 'sudo udevadm control --reload-rules' and replug the cable.",
        ]
    }

    fn make_executable(&self, path: &Path) -> std::io::Result<()> {
        unix_common::make_executable(path)
    }

    fn user_data_dir(&self) -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .map(|p| p.join("raito-kernel-uploader"))
    }
}
