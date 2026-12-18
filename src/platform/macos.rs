//! macOS uygulaması. Akış çalışır; USB tanılaması henüz yok (yol haritasında: IOKit).

use super::{Platform, UsbDevice, unix_common};
use std::path::{Path, PathBuf};

pub struct MacPlatform;

impl Platform for MacPlatform {
    fn name(&self) -> &'static str {
        "macOS"
    }

    fn platform_tools_url(&self) -> &'static str {
        "https://dl.google.com/android/repository/platform-tools-latest-darwin.zip"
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

    fn usb_devices(&self) -> Option<Vec<UsbDevice>> {
        None
    }

    fn usb_driver_hint(&self) -> &'static [&'static str] {
        &["    macOS needs no driver for adb; replug the cable or try another port or adapter."]
    }

    fn make_executable(&self, path: &Path) -> std::io::Result<()> {
        unix_common::make_executable(path)
    }

    fn user_data_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/RaitoKernelUploader"))
    }
}
