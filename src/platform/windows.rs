//! Windows uygulaması (windows-rs).
//!
//! USB tanılaması install.ps1'deki `Get-PnpDevice -PresentOnly` çağrısının yerine SetupAPI + CfgMgr32 ile
//! yapılır: şu an takılı tüm aygıtlar gezilir, aygıt kimliği, adı ve durumu okunur.

use super::{Platform, UsbDevice};
use std::ffi::OsStr;
use std::io::IsTerminal;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DEVNODE_STATUS_FLAGS, CM_Get_DevNode_Status, CM_PROB, CR_SUCCESS, DIGCF_ALLCLASSES,
    DIGCF_PRESENT, DN_HAS_PROBLEM, DN_STARTED, HDEVINFO, SETUP_DI_GET_CLASS_DEVS_FLAGS,
    SETUP_DI_REGISTRY_PROPERTY, SP_DEVINFO_DATA, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceRegistryPropertyW,
};
use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Console::{
    AllocConsole, CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, FreeConsole, GetConsoleMode,
    GetConsoleProcessList, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
};
use windows::Win32::UI::Shell::IsUserAnAdmin;
use windows::core::PCWSTR;

pub struct WindowsPlatform;

/// Bu konsolu kullanan süreç sayısı; konsol yoksa 0.
fn console_processes() -> u32 {
    let mut list = [0u32; 4];
    // SAFETY: dilim uzunluğu çağrıya aktarılır.
    unsafe { GetConsoleProcessList(&mut list) }
}

/// Üst süreç stdin vermedi mi? (Gezgin vermez; betik ve servisler boru ya da NUL verir.)
fn stdin_is_missing() -> bool {
    // SAFETY: yalnızca bu sürecin tutamacı okunur.
    match unsafe { GetStdHandle(STD_INPUT_HANDLE) } {
        Ok(handle) => handle.is_invalid(),
        Err(_) => true,
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// NUL'a kadar olan UTF-16 bölümünü String'e çevirir.
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// REG_SZ aygıt özelliğini okur (FriendlyName / DeviceDesc).
fn registry_string(
    set: HDEVINFO,
    data: &SP_DEVINFO_DATA,
    property: SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut buf = vec![0u8; 1024];
    let mut required = 0u32;
    // SAFETY: tampon ve boyutu windows-rs tarafından dilimden alınır; set/data geçerli bir numaralandırmadan gelir.
    let ok = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            set,
            data,
            property,
            None,
            Some(&mut buf),
            Some(&mut required),
        )
    };
    if ok.is_err() {
        return None;
    }
    let len = (required as usize).min(buf.len());
    let units: Vec<u16> = buf[..len]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let s = from_wide(&units);
    (!s.is_empty()).then_some(s)
}

/// Get-PnpDevice'taki Status alanına denk: sorun kodu varsa "Error", çalışıyorsa "OK", yoksa "Unknown".
fn device_status(dev_inst: u32) -> String {
    let mut status = CM_DEVNODE_STATUS_FLAGS(0);
    let mut problem = CM_PROB(0);
    // SAFETY: çıktı işaretçileri yerel değişkenlere işaret eder.
    let cr = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, dev_inst, 0) };
    if cr != CR_SUCCESS {
        return "Unknown".into();
    }
    if status.0 & DN_HAS_PROBLEM.0 != 0 {
        "Error".into()
    } else if status.0 & DN_STARTED.0 != 0 {
        "OK".into()
    } else {
        "Unknown".into()
    }
}

impl Platform for WindowsPlatform {
    fn name(&self) -> &'static str {
        "Windows"
    }

    fn platform_tools_url(&self) -> &'static str {
        // install.ps1: $PlatformToolsUrl
        "https://dl.google.com/android/repository/platform-tools-latest-windows.zip"
    }

    fn adb_file_name(&self) -> &'static str {
        "adb.exe"
    }

    /// Get-Command gibi PATHEXT uzantılarını dener (adb.exe önce).
    fn executable_names(&self, stem: &str) -> Vec<String> {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let mut names = vec![format!("{stem}.exe")];
        for ext in pathext.split(';').filter(|e| !e.is_empty()) {
            let name = format!("{stem}{}", ext.to_lowercase());
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    fn enable_ansi(&self) -> bool {
        // SAFETY: yalnızca bu sürecin konsol tutamacı okunur ve modu güncellenir.
        unsafe {
            let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE) else {
                return false;
            };
            let mut mode = CONSOLE_MODE(0);
            if GetConsoleMode(handle, &mut mode).is_err() {
                return false;
            }
            SetConsoleMode(
                handle,
                CONSOLE_MODE(mode.0 | ENABLE_VIRTUAL_TERMINAL_PROCESSING.0),
            )
            .is_ok()
        }
    }

    fn is_elevated(&self) -> Option<bool> {
        // SAFETY: parametresiz, yan etkisiz çağrı.
        Some(unsafe { IsUserAnAdmin() }.as_bool())
    }

    fn free_space(&self, path: &Path) -> Option<u64> {
        let w = wide(path.as_os_str());
        let mut free = 0u64;
        // SAFETY: w NUL sonlu ve çağrı boyunca yaşıyor; çıktı yerel değişkene yazılır.
        unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.ok()?;
        Some(free)
    }

    fn usb_devices(&self) -> Option<Vec<UsbDevice>> {
        // SAFETY: numaralandırma tutamacı bu fonksiyonda açılıp kapatılır; tüm tamponlar yerel.
        unsafe {
            let flags = SETUP_DI_GET_CLASS_DEVS_FLAGS(DIGCF_PRESENT.0 | DIGCF_ALLCLASSES.0);
            let set = SetupDiGetClassDevsW(None, PCWSTR::null(), None, flags).ok()?;
            let mut out = Vec::new();
            let mut index = 0u32;
            loop {
                let mut data = SP_DEVINFO_DATA {
                    cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInfo(set, index, &mut data).is_err() {
                    break; // ERROR_NO_MORE_ITEMS
                }
                index += 1;

                let mut id_buf = [0u16; 512];
                if SetupDiGetDeviceInstanceIdW(set, &data, Some(&mut id_buf), None).is_err() {
                    continue;
                }
                let instance_id = from_wide(&id_buf);
                // Yalnızca Samsung (04E8) ve Google (18D1) aygıtları ilgilendiriyor; gerisi atlanır.
                let upper = instance_id.to_uppercase();
                if !upper.contains("VID_04E8") && !upper.contains("VID_18D1") {
                    continue;
                }
                let friendly_name = registry_string(set, &data, SPDRP_FRIENDLYNAME)
                    .or_else(|| registry_string(set, &data, SPDRP_DEVICEDESC))
                    .unwrap_or_default();
                out.push(UsbDevice {
                    status: device_status(data.DevInst),
                    friendly_name,
                    instance_id,
                });
            }
            let _ = SetupDiDestroyDeviceInfoList(set);
            Some(out)
        }
    }

    fn usb_driver_hint(&self) -> &'static [&'static str] {
        // install.ps1 Show-UsbDiagnosis içindeki metin, birebir.
        &[
            "    Windows sees the sideload device but has no working driver for it. In Device Manager, update the 'SAMSUNG_Android' device with the Google USB Driver (or the generic 'WinUSB Device' / 'ADB Interface').",
        ]
    }

    /// Konsolu yalnızca bu süreç kullanıyorsa uygulama Gezgin'den çift tıkla açılmıştır.
    fn launched_in_own_console(&self) -> bool {
        console_processes() == 1
    }

    /// build.rs'in gömdüğü `consoleAllocationPolicy=detached` sayesinde yeni Windows 11'de çift tıkta konsol hiç
    /// açılmaz (konsol yok, stdin yok). Eski sürümlerde uygulama kendine ait bir konsolla başlar.
    fn opened_from_desktop(&self) -> bool {
        match console_processes() {
            0 => stdin_is_missing(),
            1 => std::io::stdin().is_terminal(),
            _ => false,
        }
    }

    fn detach_console(&self) {
        if self.launched_in_own_console() {
            // SAFETY: konsolu yalnızca bu süreç kullanıyor.
            let _ = unsafe { FreeConsole() };
        }
    }

    fn ensure_console(&self) {
        if console_processes() == 0 {
            // SAFETY: parametresiz; std, tutamaçları her yazmada yeniden sorar.
            let _ = unsafe { AllocConsole() };
        }
    }

    /// Windows'un görüntü dili (bölge biçimi değil).
    fn language(&self) -> Option<String> {
        let mut buf = [0u16; 85];
        // SAFETY: arabellek çağrı boyunca yaşar, uzunluğu dilimle aktarılır.
        let len =
            unsafe { LCIDToLocaleName(u32::from(GetUserDefaultUILanguage()), Some(&mut buf), 0) };
        (len > 0).then(|| from_wide(&buf))
    }

    fn user_data_dir(&self) -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("RaitoKernelUploader"))
    }
}
