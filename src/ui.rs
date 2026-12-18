//! Konsol çıktısı, renkler, kullanıcıdan girdi alma ve log dosyası.
//!
//! install.ps1'deki `Say` (==> camgöbeği), `Fail` (ERROR: kırmızı) ve `Write-Host -ForegroundColor`
//! çağrılarının karşılığı burada. Her satır ayrıca renksiz olarak log dosyasına yazılır; böylece kullanıcı
//! bir GitHub issue'suna çıktının tamamını ekleyebilir.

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

pub struct Ui {
    color: bool,
    assume_yes: bool,
    log: Mutex<Option<File>>,
    log_path: Option<PathBuf>,
    progress_shown: Mutex<bool>,
}

impl Ui {
    pub fn new(color: bool, assume_yes: bool) -> Self {
        Ui {
            color,
            assume_yes,
            log: Mutex::new(None),
            log_path: None,
            progress_shown: Mutex::new(false),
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

    /// Write-Host karşılığı: tek satır, isteğe bağlı renkli.
    pub fn line(&self, text: &str, color: Color) {
        self.end_progress();
        if self.color && color != Color::Plain {
            println!("{}{}\x1b[0m", color.ansi(), text);
        } else {
            println!("{text}");
        }
        let _ = io::stdout().flush();
        self.write_log(text);
    }

    pub fn plain(&self, text: &str) {
        self.line(text, Color::Plain);
    }

    pub fn yellow(&self, text: &str) {
        self.line(text, Color::Yellow);
    }

    pub fn green(&self, text: &str) {
        self.line(text, Color::Green);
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
        self.blank();
        self.line(&format!("[{number}/{total}] {title}"), Color::Green);
    }

    /// Aynı satırı güncelleyen ilerleme göstergesi. Yalnızca terminalde gösterilir, log'a yazılmaz.
    pub fn progress(&self, text: &str) {
        if !io::stdout().is_terminal() {
            return;
        }
        print!("\r    {text}\x1b[K");
        let _ = io::stdout().flush();
        *self
            .progress_shown
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = true;
    }

    /// Read-Host karşılığı: "<prompt>: " yazar ve bir satır okur. stdin kapalıysa None döner.
    pub fn read_line(&self, prompt: &str) -> Option<String> {
        self.end_progress();
        print!("{prompt}: ");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        match io::stdin().lock().read_line(&mut buf) {
            Ok(0) | Err(_) => {
                self.write_log(&format!("{prompt}: <no input>"));
                None
            }
            Ok(_) => {
                let answer = buf.trim_end_matches(['\r', '\n']).to_string();
                self.write_log(&format!("{prompt}: {answer}"));
                Some(answer)
            }
        }
    }

    /// Devam etmek için Enter ister. Bilerek "yes" yazdırılmaz: OrangeFox'un Format Data ekranı da
    /// "yes" ister ve bir güncelleme asla formatlamamalı (install.ps1'deki model sorusuyla aynı gerekçe).
    /// `--yes` verildiyse veya stdin bir terminal değilse (otomasyon) sormadan devam eder.
    pub fn confirm_enter(&self, what: &str) -> bool {
        if self.assume_yes || !io::stdin().is_terminal() {
            return true;
        }
        self.read_line(&format!("{what} Press Enter to continue (Ctrl+C cancels)"))
            .is_some()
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
