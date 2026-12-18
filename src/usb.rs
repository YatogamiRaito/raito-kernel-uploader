//! install.ps1'deki `Show-UsbDiagnosis` fonksiyonu.
//!
//! Sideload modunda Skyward ve OrangeFox USB ürün kimliği D001 (üretici 04E8 veya 18D1) kullanır. Windows bu
//! aygıtı Samsung sürücüsüyle değil, kendi WinUSB sürücüsüyle bağlar. İşletim sisteminin ne gördüğü yazılır ki
//! hata ayırt edilebilsin: hiç aygıt yok (kablo, port, USB-C yuvası) ya da sürücü sorunu olan bir aygıt var.

use crate::adb::Adb;
use crate::platform::{Platform, UsbDevice};
use crate::ui::Ui;

#[derive(Debug, PartialEq, Eq)]
pub enum UsbVerdict {
    /// İşletim sistemi telefonu USB'de hiç görmüyor.
    NotSeen,
    /// Telefon USB'de ama sideload modunda değil (PID_D001 yok).
    NotInSideload,
    /// Sideload aygıtı var ama sürücüsü çalışmıyor.
    DriverProblem,
    /// Sideload aygıtı var ve sürücüsü sağlam; adb sunucusu yeniden başlatılır.
    SideloadOk,
}

/// `$_.InstanceId -match 'VID_(04E8|18D1)'` (PowerShell -match büyük/küçük harf duyarsızdır).
pub fn is_phone(dev: &UsbDevice) -> bool {
    let id = dev.instance_id.to_uppercase();
    id.contains("VID_04E8") || id.contains("VID_18D1")
}

pub fn classify(devices: &[UsbDevice]) -> UsbVerdict {
    let phones: Vec<&UsbDevice> = devices.iter().filter(|d| is_phone(d)).collect();
    if phones.is_empty() {
        return UsbVerdict::NotSeen;
    }
    let sideload: Vec<&&UsbDevice> = phones
        .iter()
        .filter(|d| d.instance_id.to_uppercase().contains("PID_D001"))
        .collect();
    if sideload.is_empty() {
        UsbVerdict::NotInSideload
    } else if sideload
        .iter()
        .any(|d| !d.status.eq_ignore_ascii_case("OK"))
    {
        UsbVerdict::DriverProblem
    } else {
        UsbVerdict::SideloadOk
    }
}

/// Show-UsbDiagnosis: ne görüldüğünü yazar; sideload aygıtı sağlamsa adb sunucusunu yeniden başlatır.
pub fn show_diagnosis(ui: &Ui, platform: &dyn Platform, adb: &Adb) {
    let Some(devices) = platform.usb_devices() else {
        ui.yellow(&format!(
            "    USB diagnosis is not available on {} yet.",
            platform.name()
        ));
        return;
    };
    let phones: Vec<&UsbDevice> = devices.iter().filter(|d| is_phone(d)).collect();
    if phones.is_empty() {
        ui.yellow(&format!(
            "    {} does not see the phone on USB at all: check the cable, the USB port and the plug orientation.",
            platform.name()
        ));
        return;
    }
    for d in &phones {
        ui.plain(&format!(
            "    USB: {} | {} | {}",
            d.status, d.friendly_name, d.instance_id
        ));
    }
    match classify(&devices) {
        UsbVerdict::NotInSideload => {
            ui.yellow("    The phone is on USB but not in sideload mode (no PID_D001 device).")
        }
        UsbVerdict::DriverProblem => {
            for line in platform.usb_driver_hint() {
                ui.yellow(line);
            }
        }
        UsbVerdict::SideloadOk => {
            ui.yellow(&format!(
                "    {} sees the sideload device and its driver is OK; restarting the adb server.",
                platform.name()
            ));
            adb.quiet(&["kill-server"]);
            adb.quiet(&["start-server"]);
        }
        UsbVerdict::NotSeen => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(status: &str, id: &str) -> UsbDevice {
        UsbDevice {
            status: status.into(),
            friendly_name: "x".into(),
            instance_id: id.into(),
        }
    }

    #[test]
    fn classifies_like_show_usb_diagnosis() {
        assert_eq!(classify(&[]), UsbVerdict::NotSeen);
        assert_eq!(
            classify(&[dev("OK", r"USB\VID_046D&PID_C52B\1")]),
            UsbVerdict::NotSeen
        );
        assert_eq!(
            classify(&[dev("OK", r"USB\VID_04E8&PID_6860\R58N")]),
            UsbVerdict::NotInSideload
        );
        assert_eq!(
            classify(&[dev("Error", r"USB\VID_18D1&PID_D001\R58N")]),
            UsbVerdict::DriverProblem
        );
        assert_eq!(
            classify(&[dev("Unknown", r"usb\vid_04e8&pid_d001\r58n")]),
            UsbVerdict::DriverProblem
        );
        assert_eq!(
            classify(&[dev("OK", r"USB\VID_18D1&PID_D001\R58N")]),
            UsbVerdict::SideloadOk
        );
    }
}
