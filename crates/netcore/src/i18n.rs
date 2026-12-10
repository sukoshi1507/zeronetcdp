//! English and French interface text. The English sentence is the lookup key,
//! so a missing translation falls back to English; a test keeps the table
//! complete.

use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    #[default]
    En,
    Fr,
}

thread_local! {
    // The interface runs on one thread; each test thread has its own language.
    static CURRENT: Cell<Lang> = const { Cell::new(Lang::En) };
}

static FRENCH: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| crate::french::TABLE.iter().copied().collect());

pub fn current() -> Lang {
    CURRENT.get()
}

pub fn set(lang: Lang) {
    CURRENT.set(lang);
}

pub fn tr(english: &'static str) -> &'static str {
    match CURRENT.get() {
        Lang::En => english,
        Lang::Fr => FRENCH.get(english).copied().unwrap_or(english),
    }
}

/// Translates a message produced elsewhere, such as a driver error, when it is
/// one of the known sentences.
pub fn tr_known(english: &str) -> String {
    match CURRENT.get() {
        Lang::En => english.to_owned(),
        Lang::Fr => FRENCH
            .get(english)
            .map_or_else(|| english.to_owned(), |s| (*s).to_owned()),
    }
}

/// Translates a template and fills its `{}` markers in order.
pub fn trf(english: &'static str, values: &[&dyn Display]) -> String {
    let mut parts = tr(english).split("{}");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for (i, part) in parts.enumerate() {
        if let Some(value) = values.get(i) {
            out.push_str(&value.to_string());
        }
        out.push_str(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn sources(dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if !path.ends_with("i18n.rs") && !path.ends_with("french.rs") {
                out.push(std::fs::read_to_string(path).unwrap());
            }
        }
    }

    /// Every literal passed to `tr` or `trf`.
    fn literals() -> Vec<String> {
        let mut files = Vec::new();
        // The app's sentences are translated here too.
        let core = Path::new(env!("CARGO_MANIFEST_DIR"));
        sources(&core.join("src"), &mut files);
        sources(&core.join("../../src"), &mut files);
        let mut out = Vec::new();
        for text in files {
            for marker in ["tr(", "trf("] {
                for (at, _) in text.match_indices(marker) {
                    let before = text[..at].chars().next_back();
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let rest = text[at + marker.len()..].trim_start();
                    if let Some(quoted) = rest.strip_prefix('"') {
                        out.push(quoted[..quoted.find('"').unwrap()].to_owned());
                    }
                }
            }
        }
        out
    }

    #[test]
    fn every_sentence_has_a_translation_with_the_same_markers() {
        let literals = literals();
        assert!(literals.len() > 60, "the scan found {}", literals.len());
        for english in &literals {
            assert!(
                FRENCH.contains_key(english.as_str()),
                "untranslated: {english}"
            );
        }
        for (english, french) in crate::french::TABLE {
            assert_eq!(
                english.matches("{}").count(),
                french.matches("{}").count(),
                "{english}"
            );
        }
    }

    #[test]
    fn values_are_not_reinterpreted_as_markers() {
        set(Lang::En);
        assert_eq!(trf("{} of {} events", &[&"{}", &2]), "{} of 2 events");
    }
}
