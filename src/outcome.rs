//! Gönderilen zip gerçekten kuruldu mu? `adb sideload` yalnızca aktarımın bittiğini söyler; sonucu recovery bilir.
//!
//! Dayanaklar (hepsi yalnız okunur):
//! - Skyward her kurulumun sonucunu `/cache/recovery/install-timeline.json`'a yazar: `"outcome": "script ended with 0"`.
//!   Betiğin çıktısı `/skyward/run/install-script.log`'dadır ve her kurulumda baştan yazılır. Kurulum bitmediyse
//!   `/cache/recovery/skyward-unfinished` durur.
//! - OrangeFox/TWRP'de updater'ın çıktısı `/tmp/recovery.log`'dadır: "script succeeded", "script aborted: E3004: ...",
//!   "Updater process ended with ERROR: 1". Yeniden başlayınca günlük `/cache/recovery/last_log`'a geçebilir.
//!
//! Eski bir kurulumun izi yenisinin sonucu sanılmasın diye aynı okuma gönderimden önce de yapılır; önce ve sonra
//! aynıysa sonuç bilinmiyor sayılır.

use regex::Regex;
use std::sync::LazyLock;

/// Çift tırnak yok: Windows'ta argüman aktarımı sade kalsın.
pub const OUTCOME_PROBE: &str = "echo ==timeline; for f in /cache/recovery/install-timeline.json /metadata/skyward/install-timeline.json; do [ -f $f ] && head -c 4096 $f && break; done; echo; echo ==mark; [ -f /cache/recovery/skyward-unfinished ] && echo unfinished; echo ==script; cat /skyward/run/install-script.log 2>/dev/null | tail -n 40; echo ==log; for f in /cache/recovery/last_log /tmp/recovery.log; do [ -f $f ] && grep -a -e 'script succeeded' -e 'script aborted' -e 'Updater process ended' -e 'Error installing zip' $f | tail -n 20; done; true";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Installed,
    /// Recovery'nin verdiği sebep (İngilizce, tek satır).
    Failed(String),
    /// Yeni bir kayıt yok ya da okunamadı.
    Unknown,
}

/// Bir anda okunan izler.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trace {
    /// Skyward: (başlangıç zamanı, paket boyutu, sonuç).
    timeline: Option<(u64, u64, String)>,
    unfinished: bool,
    script: Vec<String>,
    log: Vec<String>,
    answered: bool,
}

fn field<'a>(re: &Regex, text: &'a str) -> Option<&'a str> {
    re.captures(text)?.get(1).map(|m| m.as_str())
}

pub fn parse(lines: &[String]) -> Trace {
    static STARTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""started_unix_ms"\s*:\s*(\d+)"#).unwrap());
    static BYTES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""package_bytes"\s*:\s*(\d+)"#).unwrap());
    static OUTCOME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""outcome"\s*:\s*"((?:[^"\\]|\\.)*)""#).unwrap());

    let mut trace = Trace::default();
    let mut section = String::new();
    let mut json = String::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if let Some(name) = line.strip_prefix("==") {
            section = name.trim().to_string();
            trace.answered = true;
            continue;
        }
        let filled = line.trim();
        if filled.is_empty() {
            continue;
        }
        match section.as_str() {
            "timeline" => json.push_str(line),
            "mark" => trace.unfinished |= filled == "unfinished",
            "script" => trace.script.push(filled.to_string()),
            "log" => trace.log.push(filled.to_string()),
            _ => {}
        }
    }
    trace.timeline = (|| {
        Some((
            field(&STARTED, &json)?.parse().ok()?,
            field(&BYTES, &json)?.parse().ok()?,
            field(&OUTCOME, &json)?.replace("\\\"", "\""),
        ))
    })();
    trace
}

/// "script aborted: E3004: This package is for..." -> "E3004: This package is for..."
fn reason(lines: &[String]) -> Option<String> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bE\d{4}: .+").unwrap());
    lines
        .iter()
        .rev()
        .find_map(|l| CODE.find(l).map(|m| m.as_str().to_string()))
        .or_else(|| {
            lines
                .iter()
                .rev()
                .find_map(|l| l.split_once("script aborted: ").map(|(_, r)| r.to_string()))
        })
}

/// `zip_bytes`: gönderilen zip'in boyutu; başka bir paketin kaydı bu kurulumun sayılmaz.
/// `before` yoksa (telefon baştan sideload'daydı, okunamadı) kayıtlar yalnızca başarısızlık için kullanılır.
pub fn judge(before: Option<&Trace>, after: &Trace, zip_bytes: u64) -> Outcome {
    if !after.answered {
        return Outcome::Unknown;
    }
    if let Some((started, bytes, outcome)) = &after.timeline {
        let old = before.and_then(|b| b.timeline.as_ref());
        let new = before.is_some() && old.is_none_or(|(s, ..)| s != started);
        if new && *bytes == zip_bytes {
            if outcome == "script ended with 0" && !after.unfinished {
                return Outcome::Installed;
            }
            return Outcome::Failed(reason(&after.script).unwrap_or_else(|| outcome.clone()));
        }
    }
    if after.unfinished {
        // İşaret betikten önce konur, yalnız iyi bitince silinir: eski ya da yeni, sistem yarım.
        return Outcome::Failed(
            reason(&after.script)
                .unwrap_or_else(|| "the recovery says the install did not finish".into()),
        );
    }
    let Some(before) = before else {
        return Outcome::Unknown;
    };
    if after.log == before.log {
        return Outcome::Unknown;
    }
    match after.log.last() {
        Some(last) if last.contains("script succeeded") => Outcome::Installed,
        Some(last) => Outcome::Failed(reason(&after.log).unwrap_or_else(|| last.clone())),
        None => Outcome::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZIP: u64 = 3_600_000_000;

    fn trace(timeline: &str, mark: &str, script: &str, log: &str) -> Trace {
        let text =
            format!("==timeline\n{timeline}\n==mark\n{mark}\n==script\n{script}\n==log\n{log}\n");
        parse(&text.lines().map(String::from).collect::<Vec<_>>())
    }

    fn timeline(started: u64, bytes: u64, outcome: &str) -> String {
        format!(
            "{{\n  \"version\": 3,\n  \"started_unix_ms\": {started},\n  \"origin\": \"computer\",\n  \"package_bytes\": {bytes},\n  \"outcome\": \"{outcome}\",\n  \"total_ms\": 9"
        )
    }

    #[test]
    fn skyward_says_it_installed() {
        let before = trace(&timeline(1, ZIP, "script ended with 0"), "", "", "");
        let after = trace(
            &timeline(2, ZIP, "script ended with 0"),
            "",
            "script succeeded: result was [ ]",
            "",
        );
        assert_eq!(judge(Some(&before), &after, ZIP), Outcome::Installed);
        // Aynı kayıt: yeni bir kurulum olmamış.
        assert_eq!(judge(Some(&after), &after, ZIP), Outcome::Unknown);
        // Başka bir zip'in kaydı.
        assert_eq!(judge(Some(&before), &after, ZIP + 1), Outcome::Unknown);
        // Öncesi okunamadıysa eski bir kayıt olabilir.
        assert_eq!(judge(None, &after, ZIP), Outcome::Unknown);
    }

    #[test]
    fn skyward_gives_the_scripts_reason() {
        let after = trace(
            &timeline(2, ZIP, "script ended with 7"),
            "unfinished",
            "script aborted: E3004: This package is for \"r8q\" devices; this is a \"x\".\nE3004: This package is for \"r8q\" devices; this is a \"x\".",
            "",
        );
        let Outcome::Failed(why) = judge(Some(&Trace::default()), &after, ZIP) else {
            panic!("not failed");
        };
        assert!(why.starts_with("E3004: This package"), "{why}");
        let cut = trace("", "unfinished", "", "");
        assert!(matches!(judge(None, &cut, ZIP), Outcome::Failed(_)));
    }

    #[test]
    fn a_success_with_the_unfinished_mark_is_not_a_success() {
        let after = trace(
            &timeline(2, ZIP, "script ended with 0"),
            "unfinished",
            "",
            "",
        );
        assert!(matches!(
            judge(Some(&Trace::default()), &after, ZIP),
            Outcome::Failed(_)
        ));
    }

    #[test]
    fn orangefox_is_read_from_its_log() {
        let ok = "script succeeded: result was [1.000000]";
        let bad = "script aborted: E1001: Failed to update system image.\nUpdater process ended with ERROR: 1";
        let one = trace("", "", "", ok);
        let two = trace("", "", "", &format!("{ok}\n{ok}"));
        let failed = trace("", "", "", &format!("{ok}\n{bad}"));
        assert_eq!(judge(Some(&one), &two, ZIP), Outcome::Installed);
        assert_eq!(judge(Some(&one), &one, ZIP), Outcome::Unknown);
        assert_eq!(
            judge(Some(&one), &failed, ZIP),
            Outcome::Failed("E1001: Failed to update system image.".into())
        );
    }

    #[test]
    fn silence_is_unknown() {
        assert_eq!(judge(None, &parse(&[]), ZIP), Outcome::Unknown);
        assert_eq!(
            judge(Some(&trace("", "", "", "")), &trace("", "", "", ""), ZIP),
            Outcome::Unknown
        );
    }
}
