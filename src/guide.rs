//! İlk kurulum rehberi: stoktan ya da başka bir ROM'dan gelen telefonda recovery ve vbmeta'nın Odin ile yazılması.
//! Uygulama doğru dosyaları seçer, indirir ve doğrular; Odin'i kullanıcı çalıştırır, bu uygulama hiçbir bölüme yazmaz.
//! Adımlar ROM README'sindeki "First-time install" ile aynıdır.

use crate::github::{Asset, Release};

pub const MODELS: [&str; 4] = ["SM-G780G", "SM-G781B", "SM-G7810", "SM-G781N"];

/// Odin'e verilecek iki dosya.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    /// AP yuvası.
    pub recovery: Asset,
    /// USERDATA yuvası.
    pub vbmeta: Asset,
}

/// Bu model için dosyalar. Salt okunur Skyward kurulum yapamaz, seçilmez.
pub fn files_for(model: &str, release: &Release) -> Result<Files, String> {
    let recovery = release
        .assets
        .iter()
        .find(|a| {
            a.name.starts_with("Skyward-r8q-")
                && a.name.ends_with("-AP.tar.md5")
                && !a.name.contains("readonly")
        })
        .ok_or("This recovery release has no Odin file for Skyward.")?;
    let name = format!("vbmeta-disabled-{model}.tar.md5");
    let vbmeta = release
        .assets
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| {
            format!(
                "The recovery release {} has no vbmeta file for the {model}. Do not use the file of another model: wait for \
                 a release that has yours.",
                release.tag
            )
        })?;
    Ok(Files {
        recovery: recovery.clone(),
        vbmeta: vbmeta.clone(),
    })
}

/// Rehberin adımları: (başlık, açıklama). Dosya adları indirme bitince yerine yazılır.
pub fn steps(model: &str, files: Option<&Files>) -> Vec<(String, String)> {
    let recovery = files.map_or("Skyward-r8q-<...>-AP.tar.md5", |f| f.recovery.name.as_str());
    let vbmeta = files.map_or_else(
        || format!("vbmeta-disabled-{model}.tar.md5"),
        |f| f.vbmeta.name.clone(),
    );
    let s = |a: &str, b: String| (a.to_string(), b);
    vec![
        s(
            "Back up the whole phone",
            "These steps erase everything on the phone, the internal storage too. Copy what you need to the PC first.".into(),
        ),
        s(
            "Update the official firmware",
            "The phone must already run Android 13 firmware or newer. If the start page says the firmware is too old, install \
             the latest official Samsung firmware first."
                .into(),
        ),
        s(
            "Unlock the bootloader",
            "Settings > Developer options > OEM unlocking. Then switch the phone off, hold Volume Up and Volume Down and \
             connect the cable; on the warning screen hold Volume Up until it asks, and confirm. This erases the phone and \
             ends Knox (Samsung Pay, Secure Folder) for good."
                .into(),
        ),
        s(
            "Get the files and Odin",
            "The button below downloads the two files of your model and checks their SHA-256. Install Samsung's USB driver \
             (developer.samsung.com/android-usb-driver). Samsung does not publish Odin; get Odin3 from a source you trust."
                .into(),
        ),
        s(
            "Flash with Odin",
            format!(
                "Put the phone in download mode again and open Odin. In Options untick Auto Reboot. Choose {recovery} in AP \
                 and {vbmeta} in USERDATA, leave BL, CP and CSC empty, press Start and wait for PASS."
            ),
        ),
        s(
            "Start Skyward at once",
            "Hold Volume Down and Power until the screen goes off, then at once hold Volume Up and Power, with the cable \
             connected, until Skyward appears. If stock Android starts first it replaces the recovery: flash again."
                .into(),
        ),
        s(
            "Erase the data, only this once",
            "In Skyward: Wipe > Factory reset > Keep nothing, then slide to confirm. If it stops with an error, do not start \
             the system; save a log here and open a GitHub issue."
                .into(),
        ),
        s(
            "Install the ROM with this app",
            "Leave the phone in Skyward, go back to the first page, choose the release zip and press Check the zip and the \
             phone."
                .into(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::{parse_release, tests::SKYWARD};

    #[test]
    fn the_files_fit_the_model() {
        let release = parse_release(SKYWARD).unwrap();
        let files = files_for("SM-G780G", &release).unwrap();
        assert_eq!(
            files.recovery.name,
            "Skyward-r8q-eb741de-2026.12.19-AP.tar.md5"
        );
        assert_eq!(files.vbmeta.name, "vbmeta-disabled-SM-G780G.tar.md5");
        let text = steps("SM-G780G", Some(&files))[4].1.clone();
        assert!(text.contains(&files.recovery.name) && text.contains(&files.vbmeta.name));
    }

    #[test]
    fn a_model_without_a_vbmeta_file_gets_none() {
        let release = parse_release(SKYWARD).unwrap();
        for model in ["SM-G7810", "SM-G781N", "SM-G781B"] {
            let e = files_for(model, &release).unwrap_err();
            assert!(e.contains(model) && e.contains("another model"), "{e}");
        }
    }
}
