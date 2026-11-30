//! Eski Node karşılığı (git b324596): daemon/src/engines/detect.js
//!
//! Çevrimdışı mod için hafif dil tahmini. Amaç her dili tanımak değil, kurulu paketlerin kaynak
//! dilleri arasından en olası olanı seçmektir.
use regex::Regex;
use std::sync::OnceLock;

struct Signal {
    lang: &'static str,
    chars: &'static str,
    words: &'static [&'static str],
}

const SIGNALS: &[Signal] = &[
    Signal {
        lang: "tr",
        chars: "çğışöüÇĞİŞÖÜ",
        words: &[
            "ve", "bir", "bu", "için", "ile", "da", "de", "ne", "çok", "daha", "gibi", "ama", "olarak",
            "ben", "sen", "biz", "siz", "onlar", "değil", "var", "yok", "mi", "mı", "mu", "mü", "şey", "kadar",
            "sonra", "önce", "nasıl", "neden", "evet", "hayır", "merhaba", "teşekkür", "ederim", "olan", "her",
            "şu", "çünkü", "eğer", "ise", "veya", "hem", "diye", "bunu", "şimdi", "artık", "bile",
        ],
    },
    Signal {
        lang: "en",
        chars: "",
        words: &[
            "the", "and", "is", "are", "of", "to", "in", "that", "it", "you", "for", "with", "on", "this",
            "was", "be", "have", "not", "what", "how", "why", "hello", "thanks", "please", "i", "we", "they",
            "he", "she", "a", "an", "or", "but", "from", "by", "at", "as", "will", "can", "do", "does", "my", "your",
        ],
    },
    Signal {
        lang: "de",
        chars: "äöüßÄÖÜ",
        words: &["der", "die", "das", "und", "ist", "nicht", "ich", "sie", "es", "mit", "auf", "für", "ein", "eine", "zu", "den"],
    },
    Signal {
        lang: "fr",
        chars: "éèêàùâîôûœ",
        words: &["le", "la", "les", "et", "est", "un", "une", "des", "du", "pour", "pas", "que", "qui", "dans", "je", "vous", "nous"],
    },
    Signal {
        lang: "es",
        chars: "ñáéíóú¿¡",
        words: &["el", "la", "los", "las", "y", "es", "un", "una", "que", "de", "en", "por", "para", "con", "no", "yo", "usted"],
    },
];

const SCRIPT_HINTS: &[(&str, char, char)] = &[
    ("ru", '\u{0400}', '\u{04FF}'),
    ("ar", '\u{0600}', '\u{06FF}'),
    ("el", '\u{0370}', '\u{03FF}'),
    ("ja", '\u{3040}', '\u{30FF}'),
    ("zh", '\u{4E00}', '\u{9FFF}'),
    ("ko", '\u{AC00}', '\u{D7AF}'),
];

fn word_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\p{L}+").expect("sabit regex"))
}

pub fn detect_language(text: &str, candidates: &[String]) -> String {
    if let [only] = candidates {
        return only.clone();
    }
    let sample: String = text.chars().take(2000).collect();
    let has = |lang: &str| candidates.iter().any(|c| c == lang);

    // JS'teki sample.length UTF-16 birimi sayar.
    let threshold = sample.encode_utf16().count() as f64 * 0.2;
    for &(lang, lo, hi) in SCRIPT_HINTS {
        let hits = sample.chars().filter(|c| (lo..=hi).contains(c)).count();
        if hits as f64 > threshold && has(lang) {
            return lang.to_string();
        }
    }

    let lower = sample.to_lowercase();
    let tokens: Vec<&str> = word_regex().find_iter(&lower).map(|m| m.as_str()).collect();
    let mut best = if has("en") { "en" } else { candidates.first().map_or("en", String::as_str) };
    let mut best_score = 0.0;

    for lang in candidates {
        let Some(sig) = SIGNALS.iter().find(|s| s.lang == lang) else { continue };
        let words = tokens.iter().filter(|t| sig.words.contains(t)).count();
        let chars = sample.chars().filter(|c| sig.chars.contains(*c)).count();
        let score = words as f64 + chars as f64 * 1.5;
        if score > best_score {
            best = lang;
            best_score = score;
        }
    }
    best.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(text: &str, candidates: &[&str]) -> String {
        detect_language(text, &candidates.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn turkce_ve_ingilizce_ayrilir() {
        let c = ["en", "tr"];
        assert_eq!(detect("Bugün hava çok güzel, dışarı çıkalım mı?", &c), "tr");
        assert_eq!(detect("The weather is nice today, shall we go out?", &c), "en");
        assert_eq!(detect("Merhaba", &c), "tr");
        assert_eq!(detect("OK 123", &c), "en"); // sinyal yoksa varsayılan en
        assert_eq!(detect("Привет, как дела?", &["en", "ru"]), "ru");
    }

    #[test]
    fn adaylar_sinirlar() {
        assert_eq!(detect("Merhaba", &["de"]), "de");
        assert_eq!(detect("123", &["fr", "de"]), "fr");
        assert_eq!(detect("Привет", &["en", "tr"]), "en");
        assert_eq!(detect("Der Hund ist nicht hier", &["en", "de"]), "de");
        assert_eq!(detect("こんにちは世界", &["en", "zh", "ja"]), "ja");
    }

    #[test]
    fn yalniz_ilk_2000_karakter() {
        let text = format!("{}{}", "1 ".repeat(1000), "çok güzel bir gün");
        assert_eq!(detect(&text, &["en", "tr"]), "en");
    }
}
