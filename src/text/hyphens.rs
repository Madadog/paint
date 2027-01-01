//! Where words may be divided at the end of a line, language by language.

use hypher::{Lang, hyphenate};
use unicode_segmentation::UnicodeSegmentation;

/// The languages whose words can be divided, by the codes they go by in
/// files. Those whose scripts have no hyphens are left out.
pub const LANGUAGES: [(&str, &str); 35] = [
    ("af", "Afrikaans"),
    ("sq", "Albanian"),
    ("be", "Belarusian"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("hr", "Croatian"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("nl", "Dutch"),
    ("en", "English"),
    ("et", "Estonian"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("gl", "Galician"),
    ("ka", "Georgian"),
    ("de", "German"),
    ("el", "Greek"),
    ("hu", "Hungarian"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("ku", "Kurmanji"),
    ("la", "Latin"),
    ("lt", "Lithuanian"),
    ("mn", "Mongolian"),
    ("no", "Norwegian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ru", "Russian"),
    ("sr", "Serbian"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("es", "Spanish"),
    ("sv", "Swedish"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
];

/// A hyphen that is only seen where a line ends after it.
pub const SOFT: char = '\u{ad}';

/// What a language is called, by its code.
pub fn name(code: &str) -> Option<&'static str> {
    LANGUAGES.iter().find(|l| l.0 == code).map(|l| l.1)
}

/// The places in a text where a line may end with a hyphen, in order: after
/// the soft hyphens in it, and with a language within its words. A word
/// that has soft hyphens is divided at those alone.
pub fn places(text: &str, language: Option<&str>) -> Vec<usize> {
    let mut out: Vec<usize> = text.match_indices(SOFT).map(|(i, _)| i + SOFT.len_utf8()).collect();
    let known = language.filter(|code| name(code).is_some()).and_then(|code| Lang::from_iso(code.as_bytes().try_into().ok()?));
    if let Some(language) = known {
        for (from, word) in text.unicode_word_indices().filter(|(_, w)| !w.contains(SOFT) && w.chars().all(char::is_alphabetic)) {
            let mut at = from;
            for part in hyphenate(word, language) {
                at += part.len();
                if at < from + word.len() {
                    out.push(at);
                }
            }
        }
        out.sort_unstable();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_divided_as_their_language_has_it() {
        let parts = |text: &str, language: Option<&str>| {
            let mut out = text.to_owned();
            places(text, language).iter().rev().for_each(|i| out.insert(*i, '-'));
            out
        };
        assert_eq!(parts("An extensive test", Some("en")), "An ex-ten-sive test");
        assert_eq!(parts("Silbentrennung", Some("de")), "Sil-ben-tren-nung");
        assert_eq!(parts("extensive", None), "extensive");
        // Soft hyphens count in any language, and instead of its own.
        assert_eq!(parts("exten\u{ad}sive", Some("en")), "exten\u{ad}-sive");
        assert_eq!(parts("exten\u{ad}sive", None), "exten\u{ad}-sive");
        for (code, _) in LANGUAGES {
            assert!(Lang::from_iso(code.as_bytes().try_into().unwrap()).is_some_and(|l| l.hyphenation_character().is_some()), "{code}");
        }
    }
}
