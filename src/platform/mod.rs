//! İşletim sistemine özgü her şey bu trait'in arkasında.
//!
//! Kurulum akışı (installer.rs) yalnızca `Platform` üzerinden konuşur; yeni bir işletim sistemi eklemek için
//! bu trait'i uygulayan bir modül yazıp `current()` içine bağlamak yeterli.

use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix_common;
#[cfg(windows)]
mod windows;

/// İşletim sisteminin gördüğü bir USB aygıtı (Get-PnpDevice satırının karşılığı).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDevice {
    /// "OK", "Error" veya "Unknown" (Get-PnpDevice'taki Status gibi).
    pub status: String,
    pub friendly_name: String,
    /// Windows biçiminde aygıt kimliği, ör. `USB\VID_18D1&PID_D001\R58N123`. Linux'ta aynı biçimde üretilir.
    pub instance_id: String,
}

pub trait Platform: Sync {
    /// Kullanıcıya gösterilen ad ("Windows", "Linux", "macOS").
    fn name(&self) -> &'static str;

    /// Google'ın resmi platform-tools arşivi.
    fn platform_tools_url(&self) -> &'static str;

    /// adb çalıştırılabilirinin dosya adı.
    fn adb_file_name(&self) -> &'static str;

    /// PATH aramasında denenecek uzantılar (Windows: PATHEXT).
    fn executable_names(&self, stem: &str) -> Vec<String> {
        vec![stem.to_string()]
    }

    /// Konsolda ANSI renklerini açar; açılamazsa false.
    fn enable_ansi(&self) -> bool;

    /// Yönetici / root yetkisiyle mi çalışıyoruz? Bilinmiyorsa None.
    fn is_elevated(&self) -> Option<bool>;

    /// Verilen yolun bulunduğu diskte kullanılabilir alan (bayt). Bilinmiyorsa None.
    fn free_space(&self, path: &Path) -> Option<u64>;

    /// Şu an takılı USB aygıtları. Bu platformda desteklenmiyorsa None.
    fn usb_devices(&self) -> Option<Vec<UsbDevice>>;

    /// Sideload aygıtı görülüyor ama sürücüsü çalışmıyorsa gösterilecek satırlar.
    fn usb_driver_hint(&self) -> &'static [&'static str];

    /// Uygulama kendi konsoluyla mı açıldı (Windows'ta çift tık)? Öyleyse çıkışta pencere kapanmadan beklenir.
    fn launched_in_own_console(&self) -> bool {
        false
    }

    /// Uygulama masaüstünden mi açıldı (çift tık, exe'nin üzerine zip bırakma)? Öyleyse pencere açılır.
    fn opened_from_desktop(&self) -> bool {
        false
    }

    /// Yalnızca bu sürece ait konsol penceresini bırakır (pencere açılınca arkada boş konsol kalmasın).
    fn detach_console(&self) {}

    /// Konsol yoksa açar: pencere açılamadığında kurulum konsolda sürer.
    fn ensure_console(&self) {}

    /// İndirilen adb'yi çalıştırılabilir yapar (Unix: chmod +x).
    fn make_executable(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }

    /// Arayüz dili için sistemin dil etiketi, ör. "tr-TR".
    fn language(&self) -> Option<String> {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
    }

    /// Uygulama klasörü yazılamıyorsa kullanılacak kullanıcıya özel veri klasörü.
    fn user_data_dir(&self) -> Option<PathBuf>;
}

/// Derlenen hedefin platformu.
pub fn current() -> &'static dyn Platform {
    #[cfg(windows)]
    {
        &windows::WindowsPlatform
    }
    #[cfg(target_os = "linux")]
    {
        &linux::LinuxPlatform
    }
    #[cfg(target_os = "macos")]
    {
        &macos::MacPlatform
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        compile_error!("Raito Kernel Uploader supports Windows, Linux and macOS only")
    }
}
