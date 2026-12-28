//! egui penceresi: installer.rs'deki akışın grafik ön yüzü.
//!
//! Kurulum ayrı bir iş parçacığında, konsoldakiyle aynı `Installer` ile çalışır. `Channel` onun çıktısını ve
//! sorularını olay olarak pencereye yollar; soru sorulunca iş parçacığı, pencereden cevap gelene kadar bekler.
//! Pencere telefona giden hiçbir komutu kendisi vermez.

use crate::adb::Adb;
use crate::checksum;
use crate::copy::CopyMenu;
use crate::device::{self, Level};
use crate::github::{self, Release};
use crate::guide::{self, Files};
use crate::installer::{self, Installer, STEP_TITLES};
use crate::lang::tr;
use crate::platform::Platform;
use crate::recovery;
use crate::report;
use crate::requirements::{Firmware, FormatData, Plan};
use crate::ui::{Color, End, Fact, Frontend, Ui as Output, human_bytes};
use crate::watch::{PhoneView, Watcher};
use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

/// Telefonun yeniden başlatıldığı ilk adım; buradan sonra pencere sorulmadan kapanmaz.
const FIRST_PHONE_STEP: u8 = 5;

pub struct Options {
    pub zip: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    /// Uygulamanın bulunduğu klasör.
    pub here: PathBuf,
    /// GitHub'a yeni sürüm sorulsun mu?
    pub update_check: bool,
}

/// Pencere açılamadıysa `opened` false'tur ve çağıran konsola dönebilir.
pub struct GuiError {
    pub opened: bool,
    pub message: String,
}

pub fn run(platform: &'static dyn Platform, opts: Options) -> Result<(), GuiError> {
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Raito Kernel Uploader")
            .with_app_id("raito-kernel-uploader")
            .with_icon(icon())
            .with_inner_size([960.0, 680.0])
            .with_min_inner_size([760.0, 540.0])
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    let opened = Arc::new(AtomicBool::new(false));
    let opened_in_app = opened.clone();
    eframe::run_native(
        "raito-kernel-uploader",
        native,
        Box::new(move |cc| {
            opened_in_app.store(true, Ordering::Relaxed);
            // Pencere açıldı: çift tıkla gelen boş konsol penceresine artık gerek yok.
            platform.detach_console();
            install_fonts(&cc.egui_ctx);
            install_style(&cc.egui_ctx);
            Ok(Box::new(App::new(platform, opts, &cc.egui_ctx)))
        }),
    )
    .map_err(|e| GuiError {
        opened: opened.load(Ordering::Relaxed),
        message: e.to_string(),
    })
}

// ---------------------------------------------------------------------------------------------
// Kurulum iş parçacığı <-> pencere
// ---------------------------------------------------------------------------------------------

enum Question {
    Confirm {
        what: String,
        risky: bool,
    },
    Retry {
        what: String,
    },
    /// Seçenekler: (cevap, düğme yazısı).
    Choose {
        what: String,
        options: Vec<(String, String)>,
    },
}

enum Event {
    Line(String, Color),
    Step(u8),
    Progress(String, Option<f32>),
    Fact(Fact, String),
    Plan(Plan),
    End(End),
    /// Cevap `Sender`a yazılır; None: kullanıcı vazgeçti.
    Ask(Question, Sender<Option<String>>),
    Finished(Result<(), String>),
}

struct Channel {
    events: Sender<Event>,
    ctx: egui::Context,
}

impl Channel {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
        self.ctx.request_repaint();
    }

    /// Pencere kapanırsa cevap kanalı düşer ve None döner: sorular hiçbir zaman kendiliğinden onaylanmaz.
    fn ask(&self, question: Question) -> Option<String> {
        let (reply, answer) = mpsc::channel();
        self.send(Event::Ask(question, reply));
        answer.recv().ok().flatten()
    }
}

impl Frontend for Channel {
    fn line(&self, text: &str, color: Color) {
        self.send(Event::Line(tr(text), color));
    }

    fn step(&self, number: u8, total: u8, title: &str) {
        self.send(Event::Step(number));
        self.line("", Color::Plain);
        self.line(&format!("[{number}/{total}] {}", tr(title)), Color::Green);
    }

    fn progress(&self, text: &str, fraction: Option<f32>) {
        self.send(Event::Progress(tr(text), fraction));
    }

    fn confirm(&self, what: &str, risky: bool) -> bool {
        self.ask(Question::Confirm {
            what: tr(what),
            risky,
        })
        .is_some()
    }

    fn retry(&self, what: &str) -> bool {
        self.ask(Question::Retry { what: tr(what) }).is_some()
    }

    fn choose(&self, what: &str, options: &[(&str, &str)]) -> Option<String> {
        self.ask(Question::Choose {
            what: tr(what),
            options: options
                .iter()
                .map(|(answer, label)| (answer.to_string(), tr(label)))
                .collect(),
        })
    }

    fn interactive(&self) -> bool {
        true
    }

    fn captures_output(&self) -> bool {
        true
    }

    fn fact(&self, fact: Fact, value: &str) {
        self.send(Event::Fact(fact, value.to_string()));
    }

    fn plan(&self, plan: &Plan) {
        self.send(Event::Plan(plan.clone()));
    }

    fn end(&self, end: &End) {
        self.send(Event::End(end.clone()));
    }
}

/// Başlatılmış bir kurulumun pencerede gösterilen durumu.
struct Run {
    events: Receiver<Event>,
    log_path: Option<PathBuf>,
    step: u8,
    lines: Vec<(String, Color)>,
    progress: Option<(String, Option<f32>)>,
    facts: Vec<(Fact, String)>,
    plan: Option<Plan>,
    end: Option<End>,
    question: Option<(Question, Sender<Option<String>>)>,
    result: Option<Result<(), String>>,
}

impl Run {
    fn log_text(&self) -> String {
        let lines: Vec<&str> = self.lines.iter().map(|(t, _)| t.as_str()).collect();
        lines.join("\n")
    }

    /// Kurulum ekranının tamamı: telefon bilgisi, gerekenler, soru, sonuç ve günlük.
    fn text(&self) -> String {
        let mut out = String::new();
        for (name, fact) in [
            ("Phone", Fact::Phone),
            ("Battery", Fact::Battery),
            ("Installed ROM", Fact::InstalledRom),
            ("Recovery", Fact::Recovery),
        ] {
            out.push_str(&format!("{}: {}\n", tr(name), self.fact(fact)));
        }
        if let Some(plan) = &self.plan {
            for line in plan.reasons.iter().chain(&plan.notes) {
                out.push_str(&format!("{}\n", tr(line)));
            }
        }
        match &self.question {
            Some((Question::Confirm { what, .. } | Question::Retry { what }, _)) => {
                out.push_str(&format!("{what}\n"));
            }
            Some((Question::Choose { what, .. }, _)) => {
                out.push_str(&format!("{}\n", tr("Choose {}.").replace("{}", what)));
            }
            None => {}
        }
        match &self.result {
            Some(Ok(())) => {
                let (title, text, _) = self.ending();
                out.push_str(&format!("{title}\n{text}\n"));
            }
            Some(Err(e)) => out.push_str(&format!("{}: {e}\n", tr("Not installed"))),
            None => {}
        }
        out.push_str(&format!("\n{}", self.log_text()));
        out
    }

    fn new(events: Receiver<Event>, log_path: Option<PathBuf>) -> Self {
        Run {
            events,
            log_path,
            step: 0,
            lines: Vec::new(),
            progress: None,
            facts: Vec::new(),
            plan: None,
            end: None,
            question: None,
            result: None,
        }
    }

    fn start(
        platform: &'static dyn Platform,
        opts: &Options,
        zip: PathBuf,
        ctx: &egui::Context,
    ) -> Self {
        let (events, rx) = mpsc::channel();
        let mut out = Output::new(Box::new(Channel {
            events: events.clone(),
            ctx: ctx.clone(),
        }));
        crate::open_log(&mut out, platform, &opts.here);
        let run = Run::new(rx, out.log_path().map(Path::to_path_buf));
        let here = opts.here.clone();
        let install = installer::Options {
            zip,
            adb: opts.adb.clone(),
        };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = Installer::new(&out, platform, here, install).run();
            if let Err(e) = &result {
                out.error(&e.to_string());
            }
            let _ = events.send(Event::Finished(result.map_err(|e| tr(&e.to_string()))));
            ctx.request_repaint();
        });
        run
    }

    fn poll(&mut self) {
        loop {
            match self.events.try_recv() {
                Ok(event) => self.apply(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Finished gelmeden kapandıysa iş parçacığı çökmüştür; "bitti" sanılmamalı.
                    if self.result.is_none() {
                        self.finish(Err(
                            "The installer stopped unexpectedly. Check the phone's screen before you do anything else, \
                             and attach the log to a GitHub issue."
                                .into(),
                        ));
                    }
                    break;
                }
            }
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Line(text, color) => {
                self.progress = None;
                // Art arda boş satır ve baştaki boşluk pencerede yalnızca yer kaplar.
                if text.is_empty() && self.lines.last().is_none_or(|(t, _)| t.is_empty()) {
                    return;
                }
                self.lines.push((text, color));
            }
            Event::Step(n) => {
                self.step = n;
                self.progress = None;
            }
            Event::Progress(text, fraction) => self.progress = Some((text, fraction)),
            Event::Fact(fact, value) => match self.facts.iter_mut().find(|(f, _)| *f == fact) {
                Some(entry) => entry.1 = value,
                None => self.facts.push((fact, value)),
            },
            Event::Plan(p) => self.plan = Some(p),
            Event::End(e) => self.end = Some(e),
            Event::Ask(question, reply) => self.question = Some((question, reply)),
            Event::Finished(result) => self.finish(result),
        }
    }

    /// Hatasız biten kurulumun başlığı, açıklaması ve sonuç kesin mi.
    fn ending(&self) -> (String, String, bool) {
        let (title, text, sure) = match &self.end {
            Some(End::Running(rom)) => (
                "Installed, and Android has started",
                format!("{rom} is running on the phone."),
                true,
            ),
            Some(End::Installed) => (
                "Installed",
                "The first start can take several minutes: do not turn the phone off while the Samsung logo is shown."
                    .into(),
                true,
            ),
            Some(End::NotSeen) => (
                "Installed, but the start was not seen from here",
                "If the phone works, nothing else is needed. If it is still on the Samsung logo, follow 'If the first boot \
                 does not finish' in the README."
                    .into(),
                false,
            ),
            Some(End::Sent) | None => (
                "The release was sent",
                "The recovery's result could not be read here. Check on the phone that the install ended without errors, then \
                 restart into the system (Reboot > System)."
                    .into(),
                false,
            ),
        };
        (tr(title), tr(&text), sure)
    }

    fn finish(&mut self, result: Result<(), String>) {
        self.progress = None;
        self.question = None;
        self.result = Some(result);
    }

    fn answer(&mut self, answer: Option<String>) {
        if let Some((_, reply)) = self.question.take() {
            let _ = reply.send(answer);
        }
    }

    fn fact(&self, fact: Fact) -> &str {
        self.facts
            .iter()
            .find(|(f, _)| *f == fact)
            .map_or("-", |(_, v)| v)
    }

    /// Telefon yeniden başlatılıyor ya da zip gönderiliyor: pencere kapanırsa kurulum yarım kalır.
    /// Soru beklerken telefonda süren bir iş yoktur; o sırada kapatmak vazgeçmektir.
    fn phone_busy(&self) -> bool {
        self.result.is_none() && self.question.is_none() && self.step >= FIRST_PHONE_STEP
    }

    fn sending(&self) -> bool {
        self.phone_busy() && usize::from(self.step) == STEP_TITLES.len()
    }
}

// ---------------------------------------------------------------------------------------------
// Pencere
// ---------------------------------------------------------------------------------------------

struct Zip {
    path: PathBuf,
    size: u64,
    has_checksum: bool,
}

impl Zip {
    fn new(path: PathBuf) -> Self {
        Zip {
            size: std::fs::metadata(&path).map_or(0, |m| m.len()),
            has_checksum: checksum::sha_file_for(&path).is_file(),
            path,
        }
    }
}

struct App {
    platform: &'static dyn Platform,
    opts: Options,
    zip: Option<Zip>,
    run: Option<Run>,
    /// Kurulum sürerken kapatma istendi; kullanıcıya soruluyor.
    closing: bool,
    /// Açılış ekranındaki telefon kartı.
    watcher: Watcher,
    /// "Save a log" ya da tam bugreport, sürüyorsa ya da bittiyse.
    log_job: Option<LogJob>,
    /// Günlüğe root modülleri de girsin (telefondan root ister).
    log_root: bool,
    /// Her yazı için sağ tık menüsü.
    copy: CopyMenu,
    /// İlk kurulum rehberi açıksa.
    guide: Option<Guide>,
    /// Bu uygulamanın daha yeni sürümü; açılışta bir kez sorulur.
    newer: Arc<Mutex<Option<Release>>>,
}

impl App {
    fn new(platform: &'static dyn Platform, opts: Options, ctx: &egui::Context) -> Self {
        let wake = ctx.clone();
        let watcher = Watcher::start(
            platform,
            opts.here.clone(),
            opts.adb.clone(),
            std::sync::Arc::new(move || wake.request_repaint()),
        );
        let newer = Arc::new(Mutex::new(None));
        if opts.update_check {
            let (found, wake) = (newer.clone(), ctx.clone());
            std::thread::spawn(move || {
                *found.lock().unwrap_or_else(|e| e.into_inner()) = github::newer_self();
                wake.request_repaint();
            });
        }
        App {
            watcher,
            guide: None,
            newer,
            log_job: None,
            log_root: false,
            copy: CopyMenu::default(),
            platform,
            zip: opts.zip.clone().map(Zip::new),
            opts,
            run: None,
            closing: false,
        }
    }

    fn take_dropped_zip(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(path) = dropped {
            self.zip = Some(Zip::new(zip_for_dropped(path)));
        }
    }

    fn guard_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested())
            && !self.closing
            && self.run.as_ref().is_some_and(Run::phone_busy)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = true;
        }
        if !self.closing {
            return;
        }
        if !self.run.as_ref().is_some_and(Run::phone_busy) {
            self.closing = false;
            return;
        }
        egui::Modal::new(egui::Id::unique("closing")).show(ctx, |ui| {
            ui.set_width(420.0);
            let c = Palette::of(ui);
            ui.label(RichText::new(tr("The install is still running")).size(18.0));
            ui.add_space(6.0);
            ui.label(tr(if self.run.as_ref().is_some_and(Run::sending) {
                "Closing now can leave the phone with a half-written system that does not start."
            } else {
                "The release has not been sent yet. If you close now, the phone stays in its recovery; \
                 restart it from there to use it again."
            }));
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, &tr("Keep installing")).clicked() {
                    self.closing = false;
                }
                if outline_button(ui, &tr("Close anyway"), c.error).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
    }

    /// Telefon kartının altında: günlüğü kaydetme düğmeleri ve son işin durumu.
    fn log_section(&mut self, ui: &mut egui::Ui, view: &PhoneView) {
        let android = matches!(view, PhoneView::Android { .. });
        if !android && !matches!(view, PhoneView::Recovery { .. }) && self.log_job.is_none() {
            return;
        }
        let c = Palette::of(ui);
        let busy = self.log_job.as_ref().is_some_and(LogJob::running);
        ui.add_space(10.0);
        let mut start = None;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!busy && (android || matches!(view, PhoneView::Recovery { .. })), |ui| {
                if ui
                    .button(tr("Save a log"))
                    .on_hover_text(tr("Reads the phone's logs into a zip, with personal data removed. Nothing on the phone changes."))
                    .clicked()
                {
                    start = Some(false);
                }
                if android
                    && ui
                        .button(tr("Full bug report"))
                        .on_hover_text(tr("Android's own complete report. Takes 2-3 minutes and still contains personal data."))
                        .clicked()
                {
                    start = Some(true);
                }
            });
        });
        // düğmelerin yanında değil altında: uzun dillerde pencereye sığmıyordu
        ui.label(
            RichText::new(tr(
                "If something does not work, save a log and send it to the developer.",
            ))
            .color(c.muted),
        );
        if android {
            ui.add_enabled_ui(!busy, |ui| {
                ui.checkbox(
                    &mut self.log_root,
                    tr("Include the root modules in the log"),
                )
                .on_hover_text(tr(
                    "For phones with root: reads the module list and the kernel log with root. \
                         Nothing is changed. Allow root for Shell in the root manager.",
                ));
            });
        }
        if let Some(full) = start
            && let Some((adb, serial, state)) = self.watcher.phone()
        {
            let dir = crate::log_dir(self.platform, &self.opts.here);
            self.log_job = Some(LogJob::start(
                adb,
                serial,
                state,
                dir,
                full,
                self.log_root,
                ui.ctx(),
            ));
        }
        let Some(job) = &self.log_job else {
            return;
        };
        ui.add_space(6.0);
        match job.view() {
            LogState::Running(text, fraction) => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0).color(c.accent));
                    ui.label(if job.full {
                        format!(
                            "{} {text}",
                            tr("Making the full bug report (2-3 minutes)...")
                        )
                    } else {
                        tr(&text)
                    });
                });
                if let Some(f) = fraction {
                    ui.add(egui::ProgressBar::new(f).desired_height(6.0).fill(c.accent));
                }
            }
            LogState::Done(Ok((path, note))) => {
                ui.label(
                    RichText::new(tr(&format!("Saved: {}", installer::file_name(&path))))
                        .color(c.ok),
                );
                ui.label(
                    RichText::new(path.parent().unwrap_or(Path::new("")).display().to_string())
                        .color(c.muted),
                );
                ui.label(RichText::new(tr(&note)).color(if job.full { c.warn } else { c.muted }));
                ui.horizontal(|ui| {
                    if ui.button(tr("Show the file")).clicked() {
                        show_file(&path);
                    }
                    if ui.button(tr("Copy the path")).clicked() {
                        ui.ctx().copy_text(path.display().to_string());
                    }
                });
                ui.label(tr(
                    "Send this file to the developer in a private message, not in a public group.",
                ));
            }
            LogState::Done(Err(e)) => {
                ui.label(RichText::new(tr(&e)).color(c.error));
            }
        }
    }

    /// Görünen sayfanın tamamı, kaydırılmış kısımlar dahil.
    fn page_text(&self) -> String {
        let mut parts = vec![format!(
            "Raito Kernel Uploader {}",
            env!("CARGO_PKG_VERSION")
        )];
        if let Some(run) = &self.run {
            parts.push(run.text());
            return parts.join("\n\n");
        }
        if let Some(guide) = &self.guide {
            parts.push(guide.text());
            return parts.join("\n\n");
        }
        parts.push(view_text(&self.watcher.view()));
        match self.log_job.as_ref().map(LogJob::view) {
            Some(LogState::Running(text, _)) => parts.push(text),
            Some(LogState::Done(Ok((path, note)))) => {
                parts.push(format!("Saved: {}\n{note}", path.display()));
            }
            Some(LogState::Done(Err(e))) => parts.push(e),
            None => {}
        }
        if let Some(zip) = &self.zip {
            parts.push(format!("Release zip: {}", zip.path.display()));
        }
        parts.join("\n\n")
    }

    fn pick_zip(&mut self, frame: &eframe::Frame) {
        let mut dialog = rfd::FileDialog::new()
            .set_title(tr("Choose the release zip"))
            .add_filter("Release zip", &["zip"])
            .set_parent(frame);
        if let Some(dir) = self.zip.as_ref().and_then(|z| z.path.parent()) {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.zip = Some(Zip::new(path));
        }
    }

    // ---- Başlangıç ekranı --------------------------------------------------------------------

    fn start_screen(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let c = Palette::of(ui);
        ui.label(RichText::new(tr("Your phone")).size(24.0));
        ui.add_space(8.0);
        let view = self.watcher.view();
        if phone_card(ui, &view) {
            self.watcher.refresh();
        }
        self.log_section(ui, &view);

        ui.add_space(24.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Install a Raito ROM release")).size(20.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button(tr("First install guide"))
                    .on_hover_text(tr("For a phone that comes from stock or another ROM and has no custom recovery yet."))
                    .clicked()
                {
                    self.guide = Some(Guide::new(&view));
                }
            });
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(tr("One UI 9 for Galaxy S20 FE (SM-G780G, G781B, G7810, G781N), sent over adb sideload."))
            .color(c.muted),
        );
        ui.add_space(10.0);

        let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let stroke = if hovering { c.accent } else { c.border };
        egui::Frame::new()
            .fill(c.card)
            .stroke(Stroke::new(if hovering { 2.0 } else { 1.0 }, stroke))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                match &self.zip {
                    None => {
                        ui.label(RichText::new(tr("Drop the release zip here")).size(17.0));
                        ui.label(
                            RichText::new(tr("S20FE-OneUI9-<version>.zip, with its .sha256 file in the same folder."))
                            .color(c.muted),
                        );
                    }
                    Some(zip) => {
                        ui.label(RichText::new(installer::file_name(&zip.path)).size(17.0));
                        let folder = zip.path.parent().unwrap_or(Path::new("")).display();
                        ui.label(
                            RichText::new(format!("{}, {folder}", human_bytes(zip.size)))
                                .color(c.muted),
                        );
                        ui.add_space(4.0);
                        if zip.has_checksum {
                            ui.label(RichText::new(tr("Checksum file found")).color(c.ok));
                        } else {
                            ui.label(
                                RichText::new(tr(&format!(
                                    "{} is missing. Download it from the same release and put it next to the zip.",
                                    installer::file_name(&checksum::sha_file_for(&zip.path))
                                )))
                                .color(c.error),
                            );
                        }
                    }
                }
                ui.add_space(12.0);
                let label = if self.zip.is_some() {
                    "Choose another zip"
                } else {
                    "Choose zip"
                };
                if ui.button(tr(label)).clicked() {
                    self.pick_zip(frame);
                }
            });

        ui.add_space(16.0);
        for (color, text) in [
            (
                c.text,
                "Updating Raito ROM keeps your apps and files. This app never formats or wipes anything.",
            ),
            (
                c.warn,
                "Coming from UN1CA, stock or another ROM, back up first: that install needs Format Data.",
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                dot(ui, color);
                ui.label(RichText::new(tr(text)).color(color));
            });
        }

        ui.add_space(20.0);
        let ready = self.zip.as_ref().is_some_and(|z| z.has_checksum);
        ui.add_enabled_ui(ready, |ui| {
            if primary_button(ui, &tr("Check the zip and the phone")).clicked()
                && let Some(zip) = &self.zip
            {
                self.watcher.pause(true);
                self.run = Some(Run::start(
                    self.platform,
                    &self.opts,
                    zip.path.clone(),
                    ui.ctx(),
                ));
            }
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr("You are asked once more before the phone restarts.")).color(c.muted),
        );
    }

    // ---- İlk kurulum rehberi ----------------------------------------------------------------

    fn guide_screen(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let c = Palette::of(ui);
        let Some(guide) = &mut self.guide else {
            return;
        };
        let mut back = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("First install")).size(24.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                back = ui.button(tr("Back to start")).clicked();
            });
        });
        ui.label(
            RichText::new(tr("From stock One UI or another ROM. You run Odin yourself; this app writes nothing to the phone here."))
            .color(c.muted),
        );
        ui.add_space(12.0);
        let busy = guide.running();
        ui.horizontal(|ui| {
            ui.set_min_height(34.0); // etiket düğmelerle aynı hizada dursun
            ui.label(tr("Model"));
            for model in guide::MODELS {
                let chosen = guide.model == Some(model);
                if ui
                    .add_enabled(!busy, egui::Button::new(model).selected(chosen))
                    .clicked()
                    && !chosen
                {
                    guide.model = Some(model);
                    guide.job = None;
                }
            }
        });
        let Some(model) = guide.model else {
            ui.add_space(8.0);
            ui.label(tr("Choose the model on the phone's label or in Settings > About phone. A file of another model can stop the phone from starting."));
            if back {
                self.guide = None;
            }
            return;
        };
        ui.add_space(12.0);
        let state = guide.state();
        let files = match &state {
            Some(GuideState::Done(Ok((files, _)))) => Some(files),
            _ => None,
        };
        for (i, (title, text)) in guide::steps(model, files).iter().enumerate() {
            ui.horizontal_top(|ui| {
                step_marker(ui, i as u8 + 1, StepState::Pending);
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr(title)).size(16.0));
                    ui.label(RichText::new(tr(text)).color(c.muted));
                });
            });
            ui.add_space(8.0);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!busy, |ui| {
                if primary_button(ui, &tr("Download the two files")).clicked()
                    && let Some(dir) = rfd::FileDialog::new()
                        .set_title(tr("Folder for the recovery files"))
                        .set_directory(&self.opts.here)
                        .set_parent(frame)
                        .pick_folder()
                {
                    guide.download(model, dir, ui.ctx());
                }
            });
            if ui.button(tr("Open the recovery's release page")).clicked() {
                open(github::releases_page(github::RECOVERY_REPO));
            }
        });
        match state {
            Some(GuideState::Running(text, f)) => {
                ui.label(RichText::new(tr(&text)).color(c.muted));
                ui.add(egui::ProgressBar::new(f).desired_height(6.0).fill(c.accent));
            }
            Some(GuideState::Done(Ok((files, dir)))) => {
                ui.label(
                    RichText::new(tr("Downloaded, and the SHA-256 of both files is right."))
                        .color(c.ok),
                );
                ui.label(format!("AP: {}", files.recovery.name));
                ui.label(format!("USERDATA: {}", files.vbmeta.name));
                if ui.button(tr("Open the folder")).clicked() {
                    open_folder(&dir);
                }
            }
            Some(GuideState::Done(Err(e))) => {
                ui.label(RichText::new(tr(&e)).color(c.error));
            }
            None => {}
        }
        if back {
            self.guide = None;
        }
    }

    // ---- Kurulum ekranı ----------------------------------------------------------------------

    /// Alt şerit: soru, sonuç ya da ilerleme. Kullanıcının yapacağı iş hep aynı yerde durur.
    fn action_bar(&mut self, ui: &mut egui::Ui) {
        let c = Palette::of(ui);
        let Some(run) = &mut self.run else {
            return;
        };
        if let Some((question, _)) = &run.question {
            let mut answer = None;
            match question {
                Question::Confirm { what, risky } => {
                    ui.label(RichText::new(what).size(16.0).color(if *risky {
                        c.warn
                    } else {
                        c.text
                    }));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        // Riskli soruda öne çıkan düğme vazgeçmektir.
                        if *risky {
                            if primary_button(ui, &tr("Stop here")).clicked() {
                                answer = Some(None);
                            }
                            if outline_button(ui, &tr("Continue anyway"), c.error).clicked() {
                                answer = Some(Some(String::new()));
                            }
                        } else {
                            if primary_button(ui, &tr("Continue")).clicked() {
                                answer = Some(Some(String::new()));
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                answer = Some(None);
                            }
                        }
                    });
                }
                Question::Retry { what } => {
                    ui.label(
                        RichText::new(tr("{}, then look again.").replace("{}", what)).size(16.0),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if primary_button(ui, &tr("Look again")).clicked() {
                            answer = Some(Some(String::new()));
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            answer = Some(None);
                        }
                    });
                }
                Question::Choose { what, options } => {
                    ui.label(RichText::new(tr("Choose {}.").replace("{}", what)).size(16.0));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        for (value, label) in options {
                            if ui.button(label).clicked() {
                                answer = Some(Some(value.clone()));
                            }
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            answer = Some(None);
                        }
                    });
                }
            }
            if let Some(answer) = answer {
                run.answer(answer);
            }
            return;
        }

        if let Some(result) = &run.result {
            match result {
                Ok(()) => {
                    let (title, text, sure) = run.ending();
                    let color = if sure { c.ok } else { c.warn };
                    ui.label(RichText::new(title).size(18.0).color(color));
                    ui.label(text);
                }
                Err(message) => {
                    ui.label(RichText::new(tr("Not installed")).size(18.0).color(c.error));
                    ui.label(message);
                }
            }
            ui.add_space(10.0);
            let mut again = false;
            ui.horizontal(|ui| {
                again = primary_button(ui, &tr("Back to start")).clicked();
                if let Some(dir) = run.log_path.as_deref().and_then(Path::parent)
                    && ui.button(tr("Open log folder")).clicked()
                {
                    open_folder(dir);
                }
            });
            if again {
                self.run = None;
                self.watcher.pause(false);
                // .sha256 bu arada eklenmiş olabilir.
                self.zip = self.zip.take().map(|z| Zip::new(z.path));
            }
            return;
        }

        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(18.0).color(c.accent));
            let title = STEP_TITLES
                .get(usize::from(run.step.saturating_sub(1)))
                .copied()
                .unwrap_or_default();
            ui.label(RichText::new(tr(title)).size(16.0));
            if run.phone_busy() {
                ui.label(
                    RichText::new(tr("Keep the cable connected and leave this window open."))
                        .color(c.warn),
                );
            }
        });
        if let Some((text, fraction)) = &run.progress {
            ui.add_space(8.0);
            if let Some(f) = fraction {
                ui.add(
                    egui::ProgressBar::new(*f)
                        .desired_height(8.0)
                        .corner_radius(CornerRadius::same(4))
                        .fill(c.accent),
                );
            }
            ui.label(RichText::new(text.trim()).color(c.muted));
        }
    }

    fn run_screen(&self, ui: &mut egui::Ui) {
        let Some(run) = &self.run else {
            return;
        };
        let c = Palette::of(ui);

        ui.columns(4, |cols| {
            for (col, (label, fact)) in cols.iter_mut().zip([
                ("Phone", Fact::Phone),
                ("Battery", Fact::Battery),
                ("Installed ROM", Fact::InstalledRom),
                ("Recovery", Fact::Recovery),
            ]) {
                // Sütunlar metni iki yana yaslar; uzun bir ROM adı harf harf açılmasın.
                col.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.label(RichText::new(tr(label)).size(12.0).color(c.muted));
                    ui.label(RichText::new(tr(run.fact(fact))).size(15.0));
                });
            }
        });
        ui.add_space(12.0);

        if let Some(plan) = &run.plan {
            plan_card(ui, plan);
            ui.add_space(12.0);
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Log")).size(12.0).color(c.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(tr("Copy the log")).clicked() {
                    ui.ctx().copy_text(run.log_text());
                }
            });
        });
        ui.add_space(4.0);

        egui::Frame::new()
            .fill(c.log)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        for (text, color) in &run.lines {
                            let color = match color {
                                Color::Plain => c.text,
                                Color::Cyan => c.accent,
                                Color::Red => c.error,
                                Color::Green => c.ok,
                                Color::Yellow => c.warn,
                            };
                            ui.label(RichText::new(text).monospace().color(color));
                        }
                    });
            });
    }

    fn steps(&self, ui: &mut egui::Ui) {
        let c = Palette::of(ui);
        let (current, result) = self
            .run
            .as_ref()
            .map_or((0, None), |r| (r.step, r.result.as_ref()));
        for (i, title) in STEP_TITLES.iter().enumerate() {
            let number = i as u8 + 1;
            let state = if number < current || matches!(result, Some(Ok(()))) {
                StepState::Done
            } else if number > current {
                StepState::Pending
            } else if result.is_some() {
                StepState::Failed
            } else {
                StepState::Active
            };
            ui.horizontal(|ui| {
                step_marker(ui, number, state);
                let color = match state {
                    StepState::Pending => c.muted,
                    StepState::Failed => c.error,
                    _ => c.text,
                };
                ui.add(egui::Label::new(RichText::new(tr(title)).color(color)).wrap());
            });
            ui.add_space(8.0);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(run) = &mut self.run {
            run.poll();
        } else {
            self.take_dropped_zip(&ctx);
        }
        self.guard_close(&ctx);

        let c = Palette::of(ui);
        egui::Panel::left("steps")
            .resizable(false)
            .exact_size(232.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(c.side)
                    .inner_margin(Margin::symmetric(18, 22)),
            )
            .show(ui, |ui| {
                ui.label(RichText::new(tr("Raito Kernel Uploader")).size(16.0));
                ui.label(
                    RichText::new(tr(concat!("Version ", env!("CARGO_PKG_VERSION"))))
                        .color(c.muted),
                );
                let newer = self.newer.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(release) = newer {
                    ui.add_space(6.0);
                    let text = format!("{} is available", release.tag);
                    ui.label(RichText::new(tr(&text)).color(c.warn));
                    if ui.button(tr("Open the download page")).clicked() {
                        open(&release.page);
                    }
                }
                ui.add_space(22.0);
                self.steps(ui);
            });

        if self.run.is_some() {
            egui::Panel::bottom("action")
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(c.card)
                        .inner_margin(Margin::symmetric(24, 16)),
                )
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.action_bar(ui);
                });
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(Margin::symmetric(24, 22)),
            )
            .show(ui, |ui| {
                if self.run.is_some() {
                    self.run_screen(ui);
                } else {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if self.guide.is_some() {
                                self.guide_screen(ui, frame);
                            } else {
                                self.start_screen(ui, frame);
                            }
                        });
                }
            });

        let mut copy = std::mem::take(&mut self.copy);
        copy.show(&ctx, || self.page_text());
        self.copy = copy;
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        self.copy.watch_selection(output);
    }
}

// ---------------------------------------------------------------------------------------------
// Parçalar
// ---------------------------------------------------------------------------------------------

/// `x.zip.sha256` bırakıldıysa yanındaki `x.zip` kastedilmiştir.
fn zip_for_dropped(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sha256"))
    {
        let zip = path.with_extension("");
        if zip.is_file() {
            return zip;
        }
    }
    path
}

/// Telefon kartının düz metni, kopyalamak için.
fn view_text(view: &PhoneView) -> String {
    match view {
        PhoneView::Preparing(text) => text.clone(),
        PhoneView::AdbProblem(e) => format!("adb is not available\n{e}"),
        PhoneView::Waiting(usb) => match usb {
            Some(usb) => format!("Waiting for the phone\n{usb}"),
            None => "Waiting for the phone".into(),
        },
        PhoneView::Unauthorized => "The phone has not allowed this computer yet".into(),
        PhoneView::Offline => "The phone does not answer".into(),
        PhoneView::NoPermission => "This user may not open the phone".into(),
        PhoneView::Several(n) => format!("{n} Android devices are connected"),
        PhoneView::Reading => "Reading the phone".into(),
        PhoneView::Sideload => "The phone is on the sideload screen".into(),
        PhoneView::Recovery { snapshot, .. } => recovery::text(snapshot),
        PhoneView::Android { snapshot, .. } => report::status_text(snapshot),
    }
}

/// Açılış ekranının telefon kartı. "Yeniden oku"ya basıldıysa true döner.
fn phone_card(ui: &mut egui::Ui, view: &PhoneView) -> bool {
    let c = Palette::of(ui);
    let mut refresh = false;
    let (border, _) = match view {
        PhoneView::Android { findings, .. } | PhoneView::Recovery { findings, .. } => {
            let worst = findings.iter().map(|f| f.level).min();
            let color = match worst {
                Some(Level::Error) => c.error,
                Some(Level::Warning) => c.warn,
                _ => c.ok,
            };
            (color, device::problems(findings))
        }
        PhoneView::AdbProblem(_) => (c.error, 0),
        _ => (c.border, 0),
    };
    egui::Frame::new()
        .fill(c.card)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let waiting = |ui: &mut egui::Ui, text: &str| {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0).color(c.accent));
                    ui.label(RichText::new(tr(text)).size(16.0));
                });
            };
            match view {
                PhoneView::Preparing(text) => waiting(ui, text),
                PhoneView::Reading => waiting(ui, "Reading the phone..."),
                PhoneView::AdbProblem(e) => {
                    ui.label(RichText::new(tr("adb is not available")).size(16.0).color(c.error));
                    ui.label(tr(e));
                }
                PhoneView::Waiting(usb) => {
                    waiting(ui, "Waiting for the phone");
                    ui.add_space(6.0);
                    for step in [
                        "1. On the phone: Settings > About phone > Software information, tap Build number 7 times.",
                        "2. Settings > Developer options: turn on USB debugging.",
                        "3. Connect the cable and tap Allow on the phone. A phone in its recovery is found too.",
                    ] {
                        ui.label(RichText::new(tr(step)).color(c.muted));
                    }
                    if let Some(usb) = usb {
                        ui.add_space(4.0);
                        ui.label(RichText::new(tr(usb)).color(c.warn));
                    }
                }
                PhoneView::Unauthorized => {
                    waiting(ui, "Allow this computer on the phone");
                    ui.label(tr("Unlock the phone and tap Allow on 'Allow USB debugging?'. Tick 'Always allow from this computer'."));
                }
                PhoneView::Offline => {
                    waiting(ui, "The phone does not answer");
                    ui.label(RichText::new(tr("Unlock it. If this stays, unplug the cable and plug it in again.")).color(c.muted));
                }
                PhoneView::NoPermission => {
                    ui.label(RichText::new(tr("This user may not open the phone")).size(16.0).color(c.warn));
                    ui.label(tr("Install the udev rule for Android phones (see the README), then reconnect."));
                }
                PhoneView::Several(n) => {
                    ui.label(RichText::new(tr(&format!("{n} Android devices are connected"))).size(16.0).color(c.warn));
                    ui.label(tr("Unplug the others and close emulators, so only the S20 FE is connected."));
                }
                PhoneView::Sideload => {
                    ui.label(RichText::new(tr("The phone is on the sideload screen")).size(16.0));
                    ui.label(RichText::new(tr("It waits for a zip. Choose the release below and install it; nothing else can be read in this mode.")).color(c.muted));
                }
                PhoneView::Recovery { snapshot, findings } => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr(&format!("The phone is in {}", recovery::kind_name(snapshot)))).size(16.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            refresh = ui.button(tr("Read again")).clicked();
                            if ui.button(tr("Copy")).clicked() {
                                ui.ctx().copy_text(view_text(view));
                            }
                        });
                    });
                    ui.add_space(6.0);
                    egui::Grid::new("recovery").num_columns(2).spacing([18.0, 4.0]).show(ui, |ui| {
                        for (k, v) in recovery::summary(snapshot) {
                            ui.label(RichText::new(tr(k)).color(c.muted));
                            ui.label(tr(&v));
                            ui.end_row();
                        }
                    });
                    ui.add_space(10.0);
                    findings_list(ui, findings, border);
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr("Start the phone in Android to see what is installed and its full health check.")).color(c.muted));
                }
                PhoneView::Android { snapshot, findings } => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr("Galaxy S20 FE")).size(18.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            refresh = ui.button(tr("Read again")).clicked();
                            if ui.button(tr("Copy")).clicked() {
                                ui.ctx().copy_text(view_text(view));
                            }
                        });
                    });
                    ui.add_space(6.0);
                    egui::Grid::new("phone").num_columns(2).spacing([18.0, 4.0]).show(ui, |ui| {
                        for (k, v) in device::summary(snapshot) {
                            ui.label(RichText::new(tr(k)).color(c.muted));
                            ui.label(tr(&v));
                            ui.end_row();
                        }
                    });
                    ui.add_space(10.0);
                    findings_list(ui, findings, border);
                }
            }
        });
    refresh
}

/// Sağlık kontrolünün başlığı ve bulguları; `border` kartın en kötü bulgunun rengi.
fn findings_list(ui: &mut egui::Ui, findings: &[device::Finding], border: Color32) {
    let c = Palette::of(ui);
    let (color, text) = match device::problems(findings) {
        0 => (c.ok, "Health check: looks healthy".to_string()),
        n => (border, format!("Health check: {n} problem(s) found")),
    };
    ui.label(RichText::new(tr(&text)).size(16.0).color(color));
    for f in findings {
        let color = match f.level {
            Level::Error => c.error,
            Level::Warning => c.warn,
            Level::Info => c.muted,
        };
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            dot(ui, color);
            ui.label(RichText::new(tr(&f.title)).strong().color(color));
        });
        ui.indent(f.title.as_str(), |ui| {
            ui.label(
                RichText::new(tr(&f.detail)).color(if f.level == Level::Info {
                    c.muted
                } else {
                    c.text
                }),
            );
        });
    }
}

/// "Ne gerekiyor?" kartı: stok firmware ve Format Data, her biri kendi satırında.
fn plan_card(ui: &mut egui::Ui, plan: &Plan) {
    let c = Palette::of(ui);
    let firmware = match &plan.firmware {
        Firmware::Ok { current } => (c.ok, format!("Not needed ({current} is new enough)")),
        Firmware::TooOld { current, min } => (
            c.error,
            format!("Needed first ({current} is older than {min})"),
        ),
        Firmware::NotChecked { .. } => (c.muted, "Could not be checked here".to_string()),
    };
    let format = match plan.format {
        FormatData::NotNeeded => (c.ok, "Not needed, your apps and data are kept"),
        FormatData::Done => (c.ok, "Done, this is a clean install"),
        FormatData::Required => (c.error, "Needed first, your data cannot be kept"),
        FormatData::Ask => (c.muted, "Not known yet"),
    };
    let border = if plan.blocked() { c.error } else { c.ok };
    egui::Frame::new()
        .fill(c.card)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("plan").num_columns(2).show(ui, |ui| {
                for (label, (color, value)) in [
                    ("Stock firmware", firmware),
                    ("Format Data", (format.0, format.1.to_string())),
                ] {
                    ui.label(RichText::new(tr(label)).color(c.muted));
                    ui.label(RichText::new(tr(&value)).size(15.0).color(color));
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            for reason in &plan.reasons {
                ui.label(tr(reason));
            }
            // Uzun modül listesi günlüğü ekrandan itmesin; notların tamamı günlükte de var.
            if !plan.notes.is_empty() {
                egui::CollapsingHeader::new(tr(&format!("Notes ({})", plan.notes.len())))
                    .id_salt("notes")
                    .default_open(plan.notes.len() == 1)
                    .show(ui, |ui| {
                        for note in &plan.notes {
                            ui.label(RichText::new(tr(note)).color(c.muted));
                        }
                    });
            }
        });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepState {
    Pending,
    Active,
    Done,
    Failed,
}

/// Adım işareti; yazı tipindeki simgelere bağlı kalmamak için çizilir.
fn step_marker(ui: &mut egui::Ui, number: u8, state: StepState) {
    let c = Palette::of(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), egui::Sense::hover());
    let center = rect.center();
    let paint = ui.painter();
    let mark = Stroke::new(2.0, c.on_accent);
    match state {
        StepState::Pending | StepState::Active => {
            let (fill, stroke, text) = if state == StepState::Active {
                (c.accent, c.accent, c.on_accent)
            } else {
                (Color32::TRANSPARENT, c.border, c.muted)
            };
            paint.circle(center, 11.0, fill, Stroke::new(1.5, stroke));
            paint.text(
                center,
                egui::Align2::CENTER_CENTER,
                number,
                egui::FontId::proportional(13.0),
                text,
            );
        }
        StepState::Done => {
            paint.circle_filled(center, 11.0, c.ok);
            paint.line_segment(
                [
                    center + egui::vec2(-4.5, 0.5),
                    center + egui::vec2(-1.5, 3.5),
                ],
                mark,
            );
            paint.line_segment(
                [
                    center + egui::vec2(-1.5, 3.5),
                    center + egui::vec2(4.5, -3.5),
                ],
                mark,
            );
        }
        StepState::Failed => {
            paint.circle_filled(center, 11.0, c.error);
            for x in [-3.5, 3.5] {
                paint.line_segment(
                    [center + egui::vec2(-x, -3.5), center + egui::vec2(x, 3.5)],
                    mark,
                );
            }
        }
    }
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 18.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 2.5, color);
}

fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let c = Palette::of(ui);
    ui.add(
        egui::Button::new(RichText::new(text).size(15.0).color(c.on_accent))
            .fill(c.accent)
            .min_size(Vec2::new(0.0, 34.0)),
    )
}

fn outline_button(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(15.0).color(color))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, color))
            .min_size(Vec2::new(0.0, 34.0)),
    )
}

#[derive(Clone)]
enum GuideState {
    Running(String, f32),
    /// (dosyalar, klasör) ya da hata.
    Done(Result<(Files, PathBuf), String>),
}

/// İlk kurulum rehberi: seçilen model ve dosyalarını indirme işi.
struct Guide {
    model: Option<&'static str>,
    job: Option<Arc<Mutex<GuideState>>>,
}

impl Guide {
    /// Bağlı telefonun modeli okunduysa seçili gelir.
    fn new(view: &PhoneView) -> Self {
        let bootloader = match view {
            PhoneView::Android { snapshot, .. } => snapshot.prop("ro.boot.bootloader"),
            PhoneView::Recovery { snapshot, .. } => snapshot.prop("ro.boot.bootloader"),
            _ => "",
        };
        Guide {
            model: installer::model_from_bootloader(bootloader),
            job: None,
        }
    }

    fn state(&self) -> Option<GuideState> {
        let job = self.job.as_ref()?;
        Some(job.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn running(&self) -> bool {
        matches!(self.state(), Some(GuideState::Running(..)))
    }

    fn download(&mut self, model: &'static str, dir: PathBuf, ctx: &egui::Context) {
        let state = Arc::new(Mutex::new(GuideState::Running(
            "Asking GitHub for the files".into(),
            0.0,
        )));
        self.job = Some(state.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let set = |s: GuideState| {
                *state.lock().unwrap_or_else(|e| e.into_inner()) = s;
                ctx.request_repaint();
            };
            let get = || {
                let release =
                    github::latest(github::RECOVERY_REPO, std::time::Duration::from_secs(20))
                        .map_err(|e| {
                            format!("Could not ask GitHub for the recovery release: {e}")
                        })?;
                let files = guide::files_for(model, &release)?;
                for asset in [&files.vbmeta, &files.recovery] {
                    github::fetch(asset, &dir, &mut |t, f| {
                        set(GuideState::Running(t.to_string(), f));
                    })?;
                }
                Ok((files, dir.clone()))
            };
            let result = get();
            set(GuideState::Done(result));
        });
    }

    fn text(&self) -> String {
        let model = self.model.unwrap_or("SM-G780G");
        let files = match self.state() {
            Some(GuideState::Done(Ok((files, _)))) => Some(files),
            _ => None,
        };
        guide::steps(model, files.as_ref())
            .iter()
            .enumerate()
            .map(|(i, (title, text))| format!("{}. {}\n{}", i + 1, tr(title), tr(text)))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

#[derive(Clone)]
enum LogState {
    Running(String, Option<f32>),
    /// (dosya, kullanıcıya not) ya da hata.
    Done(Result<(PathBuf, String), String>),
}

/// Günlük kaydetme işi; telefonu arka planda okur.
struct LogJob {
    full: bool,
    state: Arc<Mutex<LogState>>,
}

impl LogJob {
    fn start(
        adb: PathBuf,
        serial: String,
        phone_state: String,
        dir: PathBuf,
        full: bool,
        root: bool,
        ctx: &egui::Context,
    ) -> Self {
        let state = Arc::new(Mutex::new(LogState::Running(
            "Reading the phone".into(),
            None,
        )));
        let shared = state.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let set = |s: LogState| {
                *shared.lock().unwrap_or_else(|e| e.into_inner()) = s;
                ctx.request_repaint();
            };
            let adb = Adb::new(adb).hide_windows(true);
            let result = if full {
                report::bugreport(&adb, &dir, |t| set(LogState::Running(t.trim().to_string(), None))).map(|p| {
                    (p, "This report still contains personal data (accounts, Wi-Fi names). Send it only privately.".to_string())
                })
            } else {
                report::save(&adb, &serial, &phone_state, &dir, &dir, root, |t, f| {
                    set(LogState::Running(t.to_string(), Some(f)))
                })
                .map(|saved| {
                    let removed: Vec<String> = saved
                        .removed
                        .iter()
                        .map(|(k, n)| format!("{k} ({n})"))
                        .collect();
                    let note = if removed.is_empty() {
                        "No personal data was found in it.".to_string()
                    } else {
                        format!("Removed from it: {}.", removed.join(", "))
                    };
                    let note = match saved.root {
                        Some(true) => format!("{note} The root modules are in it."),
                        Some(false) => format!("{note}\n{}", report::ROOT_DENIED),
                        None => note,
                    };
                    (saved.path, note)
                })
            };
            set(LogState::Done(result));
        });
        LogJob { full, state }
    }

    fn view(&self) -> LogState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn running(&self) -> bool {
        matches!(self.view(), LogState::Running(..))
    }
}

/// Dosyayı klasöründe seçili gösterir (Windows); diğerlerinde klasörü açar.
fn show_file(path: &Path) {
    if cfg!(windows) {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path.as_os_str());
        let _ = std::process::Command::new("explorer").arg(arg).spawn();
    } else if let Some(dir) = path.parent() {
        open_folder(dir);
    }
}

fn open_folder(dir: &Path) {
    open(dir);
}

/// Klasörü ya da web adresini sistemin kendi uygulamasıyla açar.
fn open(target: impl AsRef<std::ffi::OsStr>) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(target).spawn();
}

// ---------------------------------------------------------------------------------------------
// Görünüm
// ---------------------------------------------------------------------------------------------

/// Sistemin açık ya da koyu temasına göre renkler.
#[derive(Clone, Copy)]
struct Palette {
    text: Color32,
    muted: Color32,
    accent: Color32,
    on_accent: Color32,
    ok: Color32,
    warn: Color32,
    error: Color32,
    border: Color32,
    card: Color32,
    side: Color32,
    log: Color32,
}

impl Palette {
    fn of(ui: &egui::Ui) -> Self {
        Palette::new(ui.visuals().dark_mode)
    }

    fn new(dark: bool) -> Self {
        let rgb = Color32::from_rgb;
        if dark {
            Palette {
                text: rgb(0xE6, 0xE8, 0xEC),
                muted: rgb(0x9A, 0xA1, 0xAD),
                accent: rgb(0x6F, 0xB4, 0xE8),
                on_accent: rgb(0x0C, 0x1A, 0x26),
                ok: rgb(0x6C, 0xC9, 0x8F),
                warn: rgb(0xE8, 0xB9, 0x5C),
                error: rgb(0xF0, 0x82, 0x7C),
                border: rgb(0x3D, 0x44, 0x50),
                card: rgb(0x24, 0x29, 0x31),
                side: rgb(0x16, 0x1A, 0x20),
                log: rgb(0x14, 0x17, 0x1C),
            }
        } else {
            Palette {
                text: rgb(0x1C, 0x22, 0x2B),
                muted: rgb(0x5B, 0x65, 0x73),
                accent: rgb(0x1B, 0x66, 0xA6),
                on_accent: rgb(0xFF, 0xFF, 0xFF),
                ok: rgb(0x1E, 0x7A, 0x45),
                warn: rgb(0x8A, 0x5A, 0x00),
                error: rgb(0xB3, 0x2D, 0x27),
                border: rgb(0xC3, 0xCB, 0xD6),
                card: rgb(0xFF, 0xFF, 0xFF),
                side: rgb(0xE6, 0xEA, 0xF0),
                log: rgb(0xFF, 0xFF, 0xFF),
            }
        }
    }
}

fn install_style(ctx: &egui::Context) {
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let dark = theme == egui::Theme::Dark;
        let c = Palette::new(dark);
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            v.panel_fill = if dark {
                Color32::from_rgb(0x1B, 0x1F, 0x26)
            } else {
                Color32::from_rgb(0xF3, 0xF5, 0xF8)
            };
            v.window_fill = c.card;
            // İlerleme çubuğunun boş kısmı.
            v.extreme_bg_color = if dark { c.log } else { c.side };
            v.window_stroke = Stroke::new(1.0, c.border);
            v.selection.bg_fill = c.accent.gamma_multiply(0.4);
            v.widgets.noninteractive.fg_stroke.color = c.text;
            for w in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                w.corner_radius = CornerRadius::same(6);
                w.fg_stroke.color = c.text;
                w.bg_stroke = Stroke::new(1.0, c.border);
            }
            v.widgets.hovered.bg_stroke.color = c.accent;
            v.widgets.active.bg_stroke.color = c.accent;
            style.spacing.button_padding = Vec2::new(14.0, 7.0);
            style.spacing.item_spacing = Vec2::new(8.0, 6.0);
            for (kind, size) in [
                (egui::TextStyle::Body, 14.5),
                (egui::TextStyle::Button, 14.5),
                (egui::TextStyle::Monospace, 12.5),
            ] {
                if let Some(font) = style.text_styles.get_mut(&kind) {
                    font.size = size;
                }
            }
        });
    }
}

/// Windows'ta sistemin kendi yazı tipleri kullanılır; okunamazsa egui'nin gömülü yazı tipleri kalır.
fn install_fonts(ctx: &egui::Context) {
    let Some(windir) = std::env::var_os("WINDIR") else {
        return;
    };
    let dir = PathBuf::from(windir).join("Fonts");
    let mut fonts = egui::FontDefinitions::default();
    for (file, family) in [
        ("segoeui.ttf", egui::FontFamily::Proportional),
        ("consola.ttf", egui::FontFamily::Monospace),
    ] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts
                .font_data
                .insert(file.into(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, file.into());
        }
    }
    ctx.set_fonts(fonts);
}

/// Pencere simgesi: yuvarlak zemin üzerinde yukarı ok (yükleme).
fn icon() -> egui::IconData {
    const SIZE: i32 = 64;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (2 * x + 1 - SIZE, 2 * y + 1 - SIZE);
            let inside = dx * dx + dy * dy <= SIZE * SIZE;
            let head = (14..34).contains(&y) && dx.abs() <= 2 * (y - 14);
            let stem = (34..50).contains(&y) && dx.abs() <= 12;
            rgba.extend_from_slice(match (inside, head || stem) {
                (true, true) => &[0xFF, 0xFF, 0xFF, 0xFF],
                (true, false) => &[0x1B, 0x66, 0xA6, 0xFF],
                _ => &[0, 0, 0, 0],
            });
        }
    }
    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> (Sender<Event>, Run) {
        let (tx, rx) = mpsc::channel();
        (tx, Run::new(rx, None))
    }

    #[test]
    fn the_copied_page_has_the_result_and_the_whole_log() {
        let (tx, mut run) = run();
        for i in 0..200 {
            tx.send(Event::Line(format!("line {i}"), Color::Plain))
                .unwrap();
        }
        tx.send(Event::Finished(Err("checksum mismatch".into())))
            .unwrap();
        run.poll();
        let text = run.text();
        assert!(text.contains("Not installed: checksum mismatch"), "{text}");
        assert!(text.contains("line 0\n") && text.contains("line 199"));
    }

    #[test]
    fn window_is_guarded_only_while_the_phone_is_busy() {
        let (tx, mut run) = run();
        tx.send(Event::Step(4)).unwrap();
        run.poll();
        assert!(!run.phone_busy());
        tx.send(Event::Step(5)).unwrap();
        run.poll();
        assert!(run.phone_busy() && !run.sending());
        tx.send(Event::Step(6)).unwrap();
        run.poll();
        assert!(run.sending());
        tx.send(Event::Finished(Ok(()))).unwrap();
        run.poll();
        assert!(!run.phone_busy());
    }

    #[test]
    fn closing_at_a_question_needs_no_warning() {
        let (tx, mut run) = run();
        let (reply, answer) = mpsc::channel();
        let question = Question::Confirm {
            what: "Continue with a low battery?".into(),
            risky: true,
        };
        tx.send(Event::Step(5)).unwrap();
        tx.send(Event::Ask(question, reply)).unwrap();
        run.poll();
        assert!(!run.phone_busy());
        drop(run);
        assert!(answer.recv().is_err());
    }

    #[test]
    fn dead_worker_is_never_a_success() {
        let (tx, mut run) = run();
        tx.send(Event::Step(6)).unwrap();
        drop(tx);
        run.poll();
        assert!(matches!(run.result, Some(Err(_))));
    }

    #[test]
    fn unanswered_question_is_a_refusal() {
        let (events, rx) = mpsc::channel();
        let channel = Channel {
            events,
            ctx: egui::Context::default(),
        };
        drop(rx); // pencere kapandı
        assert!(!channel.confirm("The phone will restart into the recovery now.", false));
        assert!(!channel.retry("Connect the phone"));
        assert_eq!(channel.choose("the model", &[("G780G", "4G")]), None);
    }

    #[test]
    fn answers_reach_the_installer() {
        let (events, rx) = mpsc::channel();
        let channel = Channel {
            events,
            ctx: egui::Context::default(),
        };
        let worker = std::thread::spawn(move || {
            channel.choose("the model", &[("G780G", "4G"), ("G781B", "5G")])
        });
        let mut run = Run::new(rx, None);
        while run.question.is_none() {
            run.poll();
            std::thread::yield_now();
        }
        run.answer(Some("G781B".into()));
        assert_eq!(worker.join().unwrap().as_deref(), Some("G781B"));
    }
}
