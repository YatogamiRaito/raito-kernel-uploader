//! Kurulum akışının kullanıcıyla konuştuğu katman ve log dosyası.
//!
//! `Ui`, install.ps1'deki `Say` (==> camgöbeği), `Fail` (ERROR: kırmızı) ve `Write-Host -ForegroundColor`
//! çağrılarının karşılığıdır. Nereye yazılacağını bir `Frontend` belirler: `Console` (bu dosya) ya da grafik
//! pencere (gui.rs). Her satır ayrıca renksiz olarak log dosyasına yazılır; böylece kullanıcı bir GitHub
//! issue'suna çıktının tamamını ekleyebilir.

use crate::lang::tr;
use crate::requirements::Plan;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Plain,
    Cyan,
    Red,
    Green,
    Yellow,
}

impl Color {
    fn ansi(self) -> &'static str {
        match self {
            Color::Plain => "",
            Color::Cyan => "\x1b[36m",
            Color::Red => "\x1b[31m",
            Color::Green => "\x1b[32m",
            Color::Yellow => "\x1b[33m",
        }
    }
}

/// Kurulum sırasında öğrenilenler. Konsolda zaten satır olarak yazılır; pencere bunları kartlarda gösterir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact {
    Phone,
    Battery,
    InstalledRom,
    Recovery,
}

/// Başarıyla biten kurulumun sonu; pencere sonuç metnini buna göre seçer. Başarısızlık `Err` ile döner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Gönderildi, recovery'nin sonucu okunamadı.
    Sent,
    /// Recovery hatasız kurdu.
    Installed,
    /// Kuruldu ve Android açıldı: çalışan ROM.
    Running(String),
    /// Kuruldu, telefon başlatıldı ama açıldığı buradan görülemedi.
    NotSeen,
}

/// Kurulum akışının çıktısını gösteren ve sorularını soran taraf.
pub trait Frontend: Send + Sync {
    fn line(&self, text: &str, color: Color);

    /// Adım başlığı.
    fn step(&self, number: u8, total: u8, title: &str);

    /// Geçici ilerleme bilgisi; `fraction` biliniyorsa 0.0 - 1.0.
    fn progress(&self, text: &str, fraction: Option<f32>);

    /// Bir satır metin ister (yalnızca konsol). Cevap alınamazsa None.
    fn read_line(&self, _prompt: &str) -> Option<String> {
        None
    }

    /// `what` ile anlatılan şeyi ("the model from ...") seçeneklerden ister. Her seçenek (cevap, düğme yazısı):
    /// konsolda cevap yazılır, pencerede düğmeye basılır; ikisinde de cevap döner.
    fn choose(&self, what: &str, options: &[(&str, &str)]) -> Option<String>;

    /// Kullanıcı `what`ı yaptıktan sonra yeniden denensin mi?
    fn retry(&self, what: &str) -> bool;

    /// Devam onayı. `risky`: devam etmek veri ya da telefon için riskli.
    fn confirm(&self, what: &str, risky: bool) -> bool;

    /// Kullanıcı sorulara cevap verebilir mi?
    fn interactive(&self) -> bool;

    /// true: adb'nin çıktısı yakalanıp buraya verilir. false: adb doğrudan konsola yazar.
    fn captures_output(&self) -> bool {
        false
    }

    fn fact(&self, _fact: Fact, _value: &str) {}

    /// Kurulumdan önce ne gerektiği belli oldu.
    fn plan(&self, _plan: &Plan) {}

    fn end(&self, _end: &End) {}
}

/// Terminal çıktısı: renkler, aynı satırı güncelleyen ilerleme ve stdin'den cevap.
pub struct Console {
    color: bool,
    assume_yes: bool,
    progress_shown: Mutex<bool>,
}

impl Console {
    pub fn new(color: bool, assume_yes: bool) -> Self {
        Console {
            color,
            assume_yes,
            progress_shown: Mutex::new(false),
        }
    }

    /// Yarım kalmış bir ilerleme satırı varsa yeni satıra geçer.
    fn end_progress(&self) {
        let mut shown = self
            .progress_shown
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *shown {
            println!();
            *shown = false;
        }
    }
}

impl Frontend for Console {
    fn line(&self, text: &str, color: Color) {
        self.end_progress();
        let text = tr(text);
        if self.color && color != Color::Plain {
            println!("{}{}\x1b[0m", color.ansi(), text);
        } else {
            println!("{text}");
        }
        let _ = io::stdout().flush();
    }

    fn step(&self, number: u8, total: u8, title: &str) {
        self.line("", Color::Plain);
        self.line(&format!("[{number}/{total}] {}", tr(title)), Color::Green);
    }

    /// Aynı satırı günceller. Yalnızca terminalde gösterilir.
    fn progress(&self, text: &str, _fraction: Option<f32>) {
        if !io::stdout().is_terminal() {
            return;
        }
        print!("\r    {}\x1b[K", tr(text));
        let _ = io::stdout().flush();
        *self
            .progress_shown
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = true;
    }

    /// Read-Host karşılığı: "<prompt>: " yazar ve bir satır okur. stdin kapalıysa None döner.
    fn read_line(&self, prompt: &str) -> Option<String> {
        self.end_progress();
        print!("{}: ", tr(prompt));
        let _ = io::stdout().flush();
        let mut buf = String::new();
        match io::stdin().lock().read_line(&mut buf) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(buf.trim_end_matches(['\r', '\n']).to_string()),
        }
    }

    fn choose(&self, what: &str, options: &[(&str, &str)]) -> Option<String> {
        let answers: Vec<&str> = options.iter().map(|(answer, _)| *answer).collect();
        self.read_line(&format!(
            "{} ({})",
            tr("Type {}").replace("{}", &tr(what)),
            answers.join(" / ")
        ))
    }

    fn retry(&self, what: &str) -> bool {
        self.read_line(
            &tr("{}, then press Enter to look again (Ctrl+C cancels)").replace("{}", &tr(what)),
        )
        .is_some()
    }

    /// Devam etmek için Enter ister. Bilerek "yes" yazdırılmaz: OrangeFox'un Format Data ekranı da
    /// "yes" ister ve bir güncelleme asla formatlamamalı (install.ps1'deki model sorusuyla aynı gerekçe).
    /// `--yes` verildiyse veya stdin bir terminal değilse (otomasyon) sormadan devam eder.
    fn confirm(&self, what: &str, _risky: bool) -> bool {
        if self.assume_yes || !io::stdin().is_terminal() {
            return true;
        }
        self.read_line(&format!(
            "{} {}",
            tr(what),
            tr("Press Enter to continue (Ctrl+C cancels)")
        ))
        .is_some()
    }

    fn interactive(&self) -> bool {
        io::stdin().is_terminal()
    }
}

pub struct Ui {
    front: Box<dyn Frontend>,
    log: Mutex<Option<File>>,
    log_path: Option<PathBuf>,
}

impl Ui {
    pub fn new(front: Box<dyn Frontend>) -> Self {
        Ui {
            front,
            log: Mutex::new(None),
            log_path: None,
        }
    }

    /// Log dosyasını açar. Açılamazsa sessizce logsuz devam eder (log, kurulumun ön şartı değildir).
    pub fn open_log(&mut self, dir: &Path, file_name: &str) {
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        let path = dir.join(file_name);
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
            *self.log.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
            self.log_path = Some(path);
        }
    }

    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    fn write_log(&self, text: &str) {
        if let Some(file) = self.log.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = writeln!(file, "{text}");
        }
    }

    /// Write-Host karşılığı: tek satır, isteğe bağlı renkli.
    pub fn line(&self, text: &str, color: Color) {
        self.front.line(text, color);
        self.write_log(text);
    }

    pub fn plain(&self, text: &str) {
        self.line(text, Color::Plain);
    }

    pub fn yellow(&self, text: &str) {
        self.line(text, Color::Yellow);
    }

    pub fn blank(&self) {
        self.line("", Color::Plain);
    }

    /// install.ps1: `function Say($msg) { Write-Host "==> $msg" -ForegroundColor Cyan }`
    pub fn say(&self, msg: &str) {
        self.line(&format!("==> {msg}"), Color::Cyan);
    }

    /// install.ps1: `Write-Host "ERROR: $msg" -ForegroundColor Red` (çıkış main'de yapılır).
    pub fn error(&self, msg: &str) {
        self.line(&format!("ERROR: {msg}"), Color::Red);
    }

    /// Kurulumun adım başlığı (install.ps1'de yoktu; kullanıcı nerede olduğunu görsün diye eklendi).
    pub fn step(&self, number: u8, total: u8, title: &str) {
        self.front.step(number, total, title);
        self.write_log(&format!("\n[{number}/{total}] {title}"));
    }

    /// Geçici ilerleme bilgisi; log'a yazılmaz.
    pub fn progress(&self, text: &str) {
        self.front.progress(text, None);
    }

    /// Oranı bilinen ilerleme; log'a yazılmaz.
    pub fn progress_at(&self, text: &str, done: u64, total: u64) {
        let fraction = (total > 0).then(|| (done as f64 / total as f64).clamp(0.0, 1.0) as f32);
        self.front.progress(text, fraction);
    }

    fn log_answer(&self, prompt: &str, answer: Option<&str>) {
        self.write_log(&format!("{prompt}: {}", answer.unwrap_or("<no input>")));
    }

    pub fn read_line(&self, prompt: &str) -> Option<String> {
        let answer = self.front.read_line(prompt);
        self.log_answer(prompt, answer.as_deref());
        answer
    }

    pub fn choose(&self, what: &str, options: &[(&str, &str)]) -> Option<String> {
        let answer = self.front.choose(what, options);
        self.log_answer(what, answer.as_deref());
        answer
    }

    pub fn retry(&self, what: &str) -> bool {
        let again = self.front.retry(what);
        self.log_answer(what, Some(if again { "look again" } else { "cancel" }));
        again
    }

    pub fn confirm_enter(&self, what: &str) -> bool {
        self.confirm(what, false)
    }

    /// Devam etmenin veri ya da telefon için riskli olduğu onaylar.
    pub fn confirm_risky(&self, what: &str) -> bool {
        self.confirm(what, true)
    }

    fn confirm(&self, what: &str, risky: bool) -> bool {
        let ok = self.front.confirm(what, risky);
        self.log_answer(what, Some(if ok { "continue" } else { "cancel" }));
        ok
    }

    pub fn interactive(&self) -> bool {
        self.front.interactive()
    }

    pub fn captures_output(&self) -> bool {
        self.front.captures_output()
    }

    pub fn fact(&self, fact: Fact, value: &str) {
        self.front.fact(fact, value);
    }

    pub fn plan(&self, plan: &Plan) {
        self.front.plan(plan);
    }

    pub fn end(&self, end: &End) {
        self.front.end(end);
    }
}

/// İlerleme satırını en fazla 4 kez/saniye güncellemek için küçük bir zamanlayıcı.
pub struct Throttle {
    last: Option<Instant>,
}

impl Throttle {
    pub fn new() -> Self {
        Throttle { last: None }
    }

    pub fn ready(&mut self) -> bool {
        let now = Instant::now();
        match self.last {
            Some(t) if now.duration_since(t) < Duration::from_millis(250) => false,
            _ => {
                self.last = Some(now);
                true
            }
        }
    }
}

/// Bayt sayısını okunur hale getirir (ör. 3.4 GB).
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_bytes_formats_units() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }
}
