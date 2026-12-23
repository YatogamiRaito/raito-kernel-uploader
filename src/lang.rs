//! Arayüz dili. Kaynak dil İngilizcedir ve kodda durur; günlük dosyası ve kaydedilen telefon günlüğü hep İngilizce kalır
//! ki geliştirici okuyabilsin. Çeviri yalnızca ekrana yazılırken yapılır: `tr` İngilizce metni `lang/<kod>.json`'da arar.
//!
//! `lang/*.json`: `{"İngilizce metin": "çevirisi"}`. Koddaki değişken yerler anahtarda `{}` olarak durur; çeviride sırayla
//! `{}` ya da sıra değişiyorsa `{1}`, `{2}`... yazılır. Çevirisi olmayan metin İngilizce gösterilir.
//! Dil sistemden seçilir (telefondaki uygulama gibi); `--lang` ile elle verilebilir.

use crate::platform::Platform;
use regex::Regex;
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{LazyLock, Mutex, OnceLock};

macro_rules! languages {
    ($($code:literal),* $(,)?) => {
        const LANGUAGES: &[(&str, &str)] = &[$(($code, include_str!(concat!("../lang/", $code, ".json")))),*];
    };
}

languages!(
    "cs", "de", "es", "fr", "hi", "id", "it", "nl", "pl", "pt", "ro", "ru", "th", "tr", "uk", "vi"
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lang(&'static str);

pub const ENGLISH: Lang = Lang("en");

impl FromStr for Lang {
    type Err = String;

    /// `tr`, `tr-TR`, `tr_TR.UTF-8` -> tr.
    fn from_str(tag: &str) -> Result<Self, String> {
        let code = tag
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        // Eski ISO kodu; Java ve bazı sistemler hâlâ bunu verir.
        let code = if code == "in" { "id".into() } else { code };
        if code == "en" {
            return Ok(ENGLISH);
        }
        LANGUAGES
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(c, _)| Lang(c))
            .ok_or_else(|| {
                let known: Vec<&str> = LANGUAGES.iter().map(|(c, _)| *c).collect();
                format!("known languages: en, {}", known.join(", "))
            })
    }
}

/// Sistemin dili; çevirisi yoksa İngilizce.
pub fn preferred(platform: &dyn Platform) -> Lang {
    platform
        .language()
        .and_then(|tag| tag.parse().ok())
        .unwrap_or(ENGLISH)
}

/// Konsolda gösterilecek dil: Windows'un klasik konsolu Hintçe ve Tayca harfleri çizemez.
pub fn for_console(lang: Lang) -> Lang {
    if cfg!(windows) && ["hi", "th"].contains(&lang.0) {
        ENGLISH
    } else {
        lang
    }
}

/// Bir dilin tablosu: sabit metinler ve `{}` taşıyan kalıplar.
struct Table {
    exact: HashMap<String, String>,
    patterns: Vec<(Regex, String)>,
}

impl Table {
    fn new(json: &str) -> Self {
        let all: HashMap<String, String> = serde_json::from_str(json).unwrap_or_default();
        let (with, exact): (HashMap<_, _>, HashMap<_, _>) =
            all.into_iter().partition(|(k, _)| k.contains("{}"));
        // Uzun kalıp önce: "{} is empty" gibi genel kalıplar özel cümleleri yutmasın.
        let mut with: Vec<(String, String)> = with.into_iter().collect();
        with.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
        let patterns = with
            .into_iter()
            .filter_map(|(k, v)| {
                let body: Vec<String> = k.split("{}").map(regex::escape).collect();
                let re = Regex::new(&format!("(?s)^{}$", body.join("(.*?)"))).ok()?;
                Some((re, v))
            })
            .collect();
        Table { exact, patterns }
    }

    /// `depth`: kalıbın içine giren metin de çevrilir (ör. bir cümlenin içindeki başka bir cümle).
    fn find(&self, text: &str, depth: u8) -> Option<String> {
        if let Some(t) = self.exact.get(text) {
            return Some(t.clone());
        }
        let (re, to) = self.patterns.iter().find(|(re, _)| re.is_match(text))?;
        let args: Vec<String> = re
            .captures(text)?
            .iter()
            .skip(1)
            .map(|m| {
                let arg = m.map_or("", |m| m.as_str());
                if depth == 0 {
                    return arg.to_string();
                }
                let inner = arg.trim();
                match self.find(inner, depth - 1) {
                    Some(t) if !inner.is_empty() => arg.replacen(inner, &t, 1),
                    _ => arg.to_string(),
                }
            })
            .collect();
        Some(fill(to, &args))
    }
}

/// `{}` sıradaki, `{2}` ikinci değer.
fn fill(to: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(to.len() + 32);
    let mut rest = to;
    let mut next = 0;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|c| open + c) else {
            break;
        };
        out.push_str(&rest[..open]);
        let inside = &rest[open + 1..close];
        let index = if inside.is_empty() {
            next += 1;
            Some(next)
        } else {
            inside.parse::<usize>().ok()
        };
        match index.and_then(|i| args.get(i.wrapping_sub(1))) {
            Some(a) => out.push_str(a),
            None => out.push_str(&rest[open..=close]),
        }
        rest = &rest[close + 1..];
    }
    out + rest
}

struct Active {
    table: Table,
    /// Pencere her karede aynı metinleri sorar.
    seen: Mutex<HashMap<String, String>>,
}

static ACTIVE: OnceLock<Option<Active>> = OnceLock::new();

/// Dili bir kez, başlangıçta seçer.
pub fn set(lang: Lang) {
    let _ = ACTIVE.set(
        LANGUAGES
            .iter()
            .find(|(c, _)| *c == lang.0)
            .map(|(_, json)| Active {
                table: Table::new(json),
                seen: Mutex::new(HashMap::new()),
            }),
    );
}

/// Satır başındaki işaretler çeviriye girmez.
fn split_marks(text: &str) -> (&str, &str) {
    static MARKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:==> |\[(?:PROBLEM|WARNING|INFO)\] |\d+\. )?").unwrap()
    });
    let at = MARKS.find(text).map_or(0, |m| m.end());
    text.split_at(at)
}

fn translate(table: &Table, text: &str) -> Option<String> {
    if let Some(t) = table.find(text, 3) {
        return Some(t);
    }
    let (marks, rest) = split_marks(text);
    let body = rest.trim_end();
    let tail = &rest[body.len()..];
    if let Some(t) = table.find(body, 3) {
        return Some(format!("{marks}{t}{tail}"));
    }
    // Konsoldaki "etiket      değer" satırları; değerler alt alta kalsın.
    let (label, value) = body.split_once("  ")?;
    let value = value.trim_start();
    let column = body[..body.len() - value.len()].chars().count();
    let (l, v) = (table.find(label, 0), table.find(value, 3));
    if l.is_none() && v.is_none() {
        return None;
    }
    let l = l.unwrap_or_else(|| label.to_string());
    let v = v.unwrap_or_else(|| value.to_string());
    let gap = column.saturating_sub(l.chars().count()).max(1);
    Some(format!("{marks}{l}{}{v}{tail}", " ".repeat(gap)))
}

/// Ekrana yazılacak metin, seçili dilde.
pub fn tr(text: &str) -> String {
    let Some(Some(active)) = ACTIVE.get() else {
        return text.to_string();
    };
    let mut seen = active.seen.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = seen.get(text) {
        return t.clone();
    }
    let t = translate(&active.table, text).unwrap_or_else(|| text.to_string());
    // İlerleme satırları sürekli değişir; bellek sınırsız büyümesin.
    if seen.len() > 4000 {
        seen.clear();
    }
    seen.insert(text.to_string(), t.clone());
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn map(json: &str) -> HashMap<String, String> {
        serde_json::from_str(json).unwrap()
    }

    fn places(s: &str) -> usize {
        static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\d*\}").unwrap());
        PLACE.find_iter(s).count()
    }

    #[test]
    fn every_language_has_every_text_with_the_same_places() {
        let keys: BTreeSet<String> =
            serde_json::from_str::<Vec<String>>(include_str!("../lang/keys.json"))
                .unwrap()
                .into_iter()
                .collect();
        for (code, json) in LANGUAGES {
            let table = map(json);
            let have: BTreeSet<String> = table.keys().cloned().collect();
            let missing: Vec<_> = keys.difference(&have).collect();
            let extra: Vec<_> = have.difference(&keys).collect();
            assert!(
                missing.is_empty() && extra.is_empty(),
                "{code}: missing {missing:?}, extra {extra:?}"
            );
            for (k, v) in &table {
                assert!(!v.trim().is_empty(), "{code}: {k}");
                assert_eq!(places(k), places(v), "{code}: {k}\n{v}");
                let args: Vec<String> = (1..=places(k)).map(|i| format!("<{i}>")).collect();
                let filled = fill(v, &args);
                for a in &args {
                    assert!(filled.contains(a), "{code}: {a} is lost: {v}");
                }
            }
        }
    }

    /// Kodda ekrana yazılan her İngilizce cümle `lang/keys.json`'da olmalı.
    #[test]
    fn no_shown_text_is_left_without_a_translation() {
        let keys: BTreeSet<String> =
            serde_json::from_str::<Vec<String>>(include_str!("../lang/keys.json"))
                .unwrap()
                .into_iter()
                .collect();
        let literal = Regex::new(r#"(?s)"((?:[^"\\]|\\.)*)""#).unwrap();
        let comment = Regex::new(r"(?m)^\s*//.*$").unwrap();
        let wrap = Regex::new(r"\\\n\s*").unwrap();
        let place = Regex::new(r"\{[^{}]*\}").unwrap();
        let mut left = Vec::new();
        for (name, source) in [
            ("installer", include_str!("installer.rs")),
            ("requirements", include_str!("requirements.rs")),
            ("recovery", include_str!("recovery.rs")),
            ("device", include_str!("device.rs")),
            ("usb", include_str!("usb.rs")),
            ("tools", include_str!("tools.rs")),
            ("guide", include_str!("guide.rs")),
            ("github", include_str!("github.rs")),
            ("watch", include_str!("watch.rs")),
            ("gui", include_str!("gui.rs")),
            ("main", include_str!("main.rs")),
        ] {
            let source = source.replace("\r\n", "\n");
            let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            let code = code.split("#[cfg(test)]\npub mod tests").next().unwrap();
            let code = comment.replace_all(code, "");
            for m in literal.captures_iter(&code) {
                let text = wrap.replace_all(&m[1], "").replace("\\\"", "\"");
                let text = place.replace_all(&text, "{}").into_owned();
                let (_, text) = split_marks(&text);
                let text = text.trim();
                // Cümle: büyük harfle başlar, en az üç kelimedir; kabuk komutları ve kullanım metni değildir.
                let sentence = text.starts_with(|c: char| c.is_ascii_uppercase())
                    && text.split_whitespace().filter(|w| *w != "{}").count() >= 3
                    && !text.contains(";;")
                    && !text.contains("\\n");
                if sentence && !keys.contains(text) && !IGNORED.iter().any(|i| text.starts_with(i))
                {
                    left.push(format!("{name}: {text}"));
                }
            }
        }
        assert!(
            left.is_empty(),
            "not in lang/keys.json:\n{}",
            left.join("\n")
        );
    }

    /// Yardım metni ve telefonda aranan satırlar.
    const IGNORED: &[&str] = &[
        "Installs a Raito ROM",
        "Input dispatching timed out",
        "Unable to handle",
        "Raito Kernel",
        "Galaxy S20 FE",
        "USB: {}",
    ];

    #[test]
    fn marks_values_and_inner_texts_are_kept() {
        let t = Table::new(
            r#"{"Phone":"Telefon","unknown":"bilinmiyor","Battery is low ({}%)":"Pil az (%{})","{} is running (before: {}).":"{1} çalışıyor (önce: {2}).","Swap {} and {}":"{2} ile {1}"}"#,
        );
        let tr = |s| translate(&t, s);
        assert_eq!(tr("==> Swap a and b").as_deref(), Some("==> b ile a"));
        assert_eq!(
            tr("    [WARNING] Battery is low (12%)").as_deref(),
            Some("    [WARNING] Pil az (%12)")
        );
        assert_eq!(
            tr("    Phone             SM-G780G (4G)").as_deref(),
            Some("    Telefon           SM-G780G (4G)")
        );
        assert_eq!(
            tr("Raito ROM is running (before: unknown).").as_deref(),
            Some("Raito ROM çalışıyor (önce: bilinmiyor).")
        );
        assert_eq!(tr("something else"), None);
    }

    #[test]
    fn system_language_tags_are_understood() {
        assert_eq!("tr-TR".parse(), Ok(Lang("tr")));
        assert_eq!("tr_TR.UTF-8".parse(), Ok(Lang("tr")));
        assert_eq!("in".parse(), Ok(Lang("id")));
        assert_eq!("en-GB".parse(), Ok(ENGLISH));
        // Pencere sağdan sola yazı çizemez; Arapça bilerek yok.
        assert!("ar-SA".parse::<Lang>().is_err());
    }
}
