//! UI language. Portuguese text in the code is the key; `lang/en.json` holds the English.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

static ENGLISH: AtomicBool = AtomicBool::new(false);
static EN: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../lang/en.json"))
        .expect("lang/en.json is checked by a test")
});

pub fn english() -> bool {
    ENGLISH.load(Relaxed)
}

/// `None` follows Windows: Portuguese there means Portuguese here, anything else means English.
pub fn set_english(choice: Option<bool>) {
    const LANG_PORTUGUESE: u16 = 0x16;
    let system = || unsafe { GetUserDefaultUILanguage() } & 0x3ff != LANG_PORTUGUESE;
    ENGLISH.store(choice.unwrap_or_else(system), Relaxed);
}

/// Text in the current language; Portuguese when a translation is missing.
pub fn tr(pt: &'static str) -> &'static str {
    if !english() {
        return pt;
    }
    EN.get(pt).map_or(pt, |s| s.as_str())
}

/// `tr`, with `{}` replaced by `arg`.
pub fn trf(pt: &'static str, arg: impl std::fmt::Display) -> String {
    tr(pt).replacen("{}", &arg.to_string(), 1)
}

#[cfg(test)]
mod tests {
    use super::EN;
    use std::collections::BTreeSet;

    /// Literals passed to `tr(` / `trf(` in the app's sources.
    fn keys() -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for src in [
            include_str!("main.rs"),
            include_str!("backup.rs"),
            include_str!("model.rs"),
            include_str!("update.rs"),
            include_str!("sftp.rs"),
            include_str!("vnc.rs"),
        ] {
            for call in ["tr(", "trf("] {
                for (at, _) in src.match_indices(call) {
                    if src[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let arg = src[at + call.len()..].trim_start();
                    let lit = arg.strip_prefix('"').expect("tr takes a literal");
                    keys.insert(lit[..lit.find('"').unwrap()].to_string());
                }
            }
        }
        keys
    }

    #[test]
    fn every_text_has_an_english_version() {
        let keys = keys();
        assert!(keys.len() > 100, "the scan found only {}", keys.len());
        let en: BTreeSet<String> = EN.keys().cloned().collect();
        assert_eq!(keys, en, "left: used in the code, right: lang/en.json");
        for (pt, en) in EN.iter() {
            for slot in ["{}", "{n}", "{path}"] {
                assert_eq!(pt.contains(slot), en.contains(slot), "{slot} in {pt:?}");
            }
        }
    }
}
