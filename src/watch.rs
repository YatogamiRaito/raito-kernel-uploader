//! Pencerenin açılış ekranı için telefonu arka planda izler: adb'yi bulur, telefonun bağlanmasını bekler,
//! durumu değişince okur. Yalnızca okur; kurulum sürerken durur ki adb'yi kurulumla paylaşmasın.

use crate::adb::Adb;
use crate::device::{self, Finding, Snapshot};
use crate::platform::Platform;
use crate::recovery::{self, RecoverySnapshot};
use crate::tools;
use crate::ui::{Color, Frontend, Ui};
use crate::usb::{self, UsbVerdict};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Telefonun pencerede gösterilen durumu.
#[derive(Clone, Debug)]
pub enum PhoneView {
    /// adb aranıyor ya da indiriliyor.
    Preparing(String),
    AdbProblem(String),
    /// Telefon yok; işletim sisteminin USB'de gördüğü, varsa.
    Waiting(Option<String>),
    Unauthorized,
    Offline,
    NoPermission,
    Several(usize),
    Reading,
    Android {
        snapshot: Box<Snapshot>,
        findings: Vec<Finding>,
    },
    Recovery {
        snapshot: Box<RecoverySnapshot>,
        findings: Vec<Finding>,
    },
    Sideload,
}

/// (adb, bağlı tek telefonun seri numarası ve durumu)
type Found = (Option<PathBuf>, Option<(String, String)>);

pub struct Watcher {
    view: Arc<Mutex<PhoneView>>,
    refresh: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    /// Bulunan adb ve bağlı tek telefon (seri, durum); günlük kaydetmek için.
    found: Arc<Mutex<Found>>,
}

/// adb'yi bulurken gelen mesajları durum satırına çevirir; soru sormaz.
struct Quiet {
    view: Arc<Mutex<PhoneView>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Quiet {
    fn set(&self, text: &str) {
        let text = text.trim().trim_start_matches("==>").trim();
        if !text.is_empty() {
            *self.view.lock().unwrap_or_else(|e| e.into_inner()) =
                PhoneView::Preparing(text.to_string());
            (self.wake)();
        }
    }
}

impl Frontend for Quiet {
    fn line(&self, text: &str, _color: Color) {
        self.set(text);
    }
    fn step(&self, _number: u8, _total: u8, _title: &str) {}
    fn progress(&self, text: &str, _fraction: Option<f32>) {
        self.set(text);
    }
    fn choose(&self, _what: &str, _options: &[(&str, &str)]) -> Option<String> {
        None
    }
    fn retry(&self, _what: &str) -> bool {
        false
    }
    fn confirm(&self, _what: &str, _risky: bool) -> bool {
        false
    }
    fn interactive(&self) -> bool {
        false
    }
    fn captures_output(&self) -> bool {
        true
    }
}

impl Watcher {
    pub fn start(
        platform: &'static dyn Platform,
        here: PathBuf,
        adb_override: Option<PathBuf>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let view = Arc::new(Mutex::new(PhoneView::Preparing("Looking for adb".into())));
        let refresh = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let found = Arc::new(Mutex::new((None, None)));
        let w = Watcher {
            view: view.clone(),
            refresh: refresh.clone(),
            paused: paused.clone(),
            found: found.clone(),
        };
        std::thread::spawn(move || {
            let set = |v: PhoneView| {
                *view.lock().unwrap_or_else(|e| e.into_inner()) = v;
                wake();
            };
            let ui = Ui::new(Box::new(Quiet {
                view: view.clone(),
                wake: wake.clone(),
            }));
            let adb =
                match tools::locate_or_install_adb(&ui, platform, &here, adb_override.as_deref()) {
                    Ok(path) => {
                        found.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(path.clone());
                        Adb::new(path).hide_windows(true)
                    }
                    Err(e) => return set(PhoneView::AdbProblem(e.to_string())),
                };
            set(PhoneView::Waiting(None));
            let mut last = String::new();
            let mut again_at: Option<Instant> = None;
            loop {
                if paused.load(Ordering::Relaxed) {
                    // Kurulumdan dönülünce telefon baştan okunur.
                    last.clear();
                    sleep(Duration::from_millis(400));
                    continue;
                }
                let devices = adb.devices();
                let key = devices
                    .iter()
                    .map(|d| format!("{}={}", d.serial, d.state))
                    .collect::<Vec<_>>()
                    .join(",");
                let due = again_at.is_some_and(|t| Instant::now() >= t);
                if key != last || refresh.swap(false, Ordering::Relaxed) || due {
                    last = key;
                    again_at = None;
                    found.lock().unwrap_or_else(|e| e.into_inner()).1 = match devices.as_slice() {
                        [d] => Some((d.serial.clone(), d.state.clone())),
                        _ => None,
                    };
                    let next = match devices.as_slice() {
                        [] => PhoneView::Waiting(usb_hint(platform)),
                        [d] if d.state == "device" => {
                            set(PhoneView::Reading);
                            let snapshot = device::parse_snapshot(
                                &adb.lines(&["shell", device::STATUS_PROBE]),
                            );
                            if snapshot.props.is_empty() {
                                again_at = Some(Instant::now() + Duration::from_secs(3));
                                PhoneView::Offline
                            } else {
                                // Android açılırken okunduysa açılış bitince yeniden okunur.
                                if snapshot.prop("sys.boot_completed") != "1" {
                                    again_at = Some(Instant::now() + Duration::from_secs(8));
                                }
                                let findings = device::diagnose(&snapshot);
                                PhoneView::Android {
                                    snapshot: Box::new(snapshot),
                                    findings,
                                }
                            }
                        }
                        [d] if d.state == "recovery" => {
                            set(PhoneView::Reading);
                            let view = read_recovery(&adb);
                            if matches!(view, PhoneView::Offline) {
                                again_at = Some(Instant::now() + Duration::from_secs(3));
                            }
                            view
                        }
                        [d] if d.state == "sideload" => PhoneView::Sideload,
                        [d] if d.state == "unauthorized" => PhoneView::Unauthorized,
                        [d] if d.state.starts_with("no permissions") => PhoneView::NoPermission,
                        [_] => PhoneView::Offline,
                        many => PhoneView::Several(many.len()),
                    };
                    set(next);
                }
                for _ in 0..8 {
                    if refresh.load(Ordering::Relaxed) || paused.load(Ordering::Relaxed) {
                        break;
                    }
                    sleep(Duration::from_millis(200));
                }
            }
        });
        w
    }

    pub fn view(&self) -> PhoneView {
        self.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn refresh(&self) {
        self.refresh.store(true, Ordering::Relaxed);
    }

    /// adb ve bağlı tek telefonun (seri, durum) bilgisi; telefon yoksa ya da birden çoksa None.
    pub fn phone(&self) -> Option<(PathBuf, String, String)> {
        let found = self.found.lock().unwrap_or_else(|e| e.into_inner());
        let (serial, state) = found.1.clone()?;
        Some((found.0.clone()?, serial, state))
    }

    pub fn pause(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }
}

fn read_recovery(adb: &Adb) -> PhoneView {
    let snapshot = recovery::parse(&adb.lines(&["shell", recovery::RECOVERY_STATUS_PROBE]));
    if !snapshot.answered() {
        return PhoneView::Offline;
    }
    let findings = recovery::diagnose(&snapshot);
    PhoneView::Recovery {
        snapshot: Box::new(snapshot),
        findings,
    }
}

/// Telefon adb'de yokken işletim sisteminin USB'de gördüğü.
fn usb_hint(platform: &dyn Platform) -> Option<String> {
    let devices = platform.usb_devices()?;
    Some(match usb::classify(&devices) {
        UsbVerdict::NotSeen => format!("{} does not see a phone on USB yet.", platform.name()),
        UsbVerdict::NotInSideload => {
            "The phone is connected, but USB debugging is off or this computer is not allowed yet."
                .into()
        }
        UsbVerdict::DriverProblem => platform
            .usb_driver_hint()
            .iter()
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join(" "),
        UsbVerdict::SideloadOk => "The phone is on the sideload screen; adb is starting.".into(),
    })
}
