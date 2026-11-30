//! Gömülü en↔tr sözlük (Wiktionary, CC BY-SA 4.0; `scripts/build-dictionary.py` üretir).
//!
//! Dosyalar ikilinin salt okunur bölümündedir: arama yapılmadıkça sayfaları belleğe alınmaz.
use serde_json::{json, Value};

const EN_TR: &str = include_str!("../assets/dictionary/en-tr.tsv");
const TR_EN: &str = include_str!("../assets/dictionary/tr-en.tsv");
const MAX_CHARS: usize = 40;

/// Tek kelime (ya da sözlükte geçen kısa öbek) için `[{pos, terms: [{word, synonyms}]}]`; yoksa boş.
pub fn lookup(text: &str, from: &str, to: &str) -> Value {
    let data = match (from, to) {
        ("en", "tr") => EN_TR,
        ("tr", "en") => TR_EN,
        _ => return json!([]),
    };
    let word = text.trim_matches(|c: char| !c.is_alphanumeric());
    if word.is_empty() || word.chars().count() > MAX_CHARS || word.contains('\n') {
        return json!([]);
    }
    let word = lower(word, from == "tr");
    let mut body = find(data, &word);
    if body.is_none() && from == "en" {
        body = english_stems(&word).iter().find_map(|stem| find(data, stem));
    }
    // Çekimli biçim köküne yönlenir (tek adım).
    if let Some(root) = body.and_then(|b| b.strip_prefix('>')) {
        body = find(data, root);
    }
    body.filter(|b| !b.starts_with('>')).map_or_else(|| json!([]), groups)
}

fn lower(text: &str, turkish: bool) -> String {
    let text = text.replace('’', "'");
    if turkish { text.replace('I', "ı").replace('İ', "i").to_lowercase() } else { text.to_lowercase() }
}

/// Bayt sırasındaki satırlarda ikili arama.
fn find<'a>(data: &'a str, word: &str) -> Option<&'a str> {
    let bytes = data.as_bytes();
    let (mut low, mut high) = (0, bytes.len());
    while low < high {
        let middle = low + (high - low) / 2;
        let start = bytes[..middle].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let end = bytes[middle..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |i| middle + i);
        let (key, body) = data[start..end].split_once('\t')?;
        match key.as_bytes().cmp(word.as_bytes()) {
            std::cmp::Ordering::Equal => return Some(body),
            std::cmp::Ordering::Less => low = end + 1,
            std::cmp::Ordering::Greater => high = start,
        }
    }
    None
}

/// `scripts/build-dictionary.py` içindeki kurallarla aynı.
fn english_stems(word: &str) -> Vec<String> {
    let mut out = Vec::new();
    let rules: [(&str, &[&str]); 6] =
        [("ies", &["y"]), ("ied", &["y"]), ("es", &["", "e"]), ("s", &[""]), ("ed", &["", "e"]), ("ing", &["", "e"])];
    for (suffix, adds) in rules {
        let Some(base) = word.strip_suffix(suffix).filter(|b| b.len() >= 2) else { continue };
        out.extend(adds.iter().map(|a| format!("{base}{a}")));
        let mut ends = base.chars().rev();
        if matches!(suffix, "ed" | "ing") && base.len() > 2 && base.is_ascii() && ends.next() == ends.next() {
            out.push(base[..base.len() - 1].into());
        }
    }
    out
}

fn groups(body: &str) -> Value {
    body.split(';')
        .filter_map(|group| group.split_once(':'))
        .map(|(pos, terms)| {
            let pos = match pos {
                "n" => "noun",
                "v" => "verb",
                "a" => "adjective",
                "r" => "adverb",
                "p" => "pronoun",
                "e" => "preposition",
                "c" => "conjunction",
                "i" => "interjection",
                "m" => "numeral",
                "d" => "determiner",
                "b" => "abbreviation",
                _ => "phrase",
            };
            let terms: Vec<Value> = terms.split('|').map(|t| json!({ "word": t, "synonyms": [] })).collect();
            json!({ "pos": pos, "terms": terms })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_is_sorted_and_found() {
        for data in [EN_TR, TR_EN] {
            let mut last = "";
            for line in data.lines() {
                let (word, body) = line.split_once('\t').unwrap();
                assert!(last.as_bytes() < word.as_bytes(), "{last} {word}");
                last = word;
                assert_eq!(find(data, word), Some(body));
                match body.strip_prefix('>') {
                    Some(root) => assert!(find(data, root).is_some(), "{line}"),
                    None => assert!(!groups(body).as_array().unwrap().is_empty(), "{line}"),
                }
            }
            for missing in ["", "!", "zzzzzz", "\u{10ffff}"] {
                assert_eq!(find(data, missing), None);
            }
        }
    }

    #[test]
    fn words_and_inflections() {
        let first = |text: &str, from, to| lookup(text, from, to)[0]["terms"][0]["word"].as_str().unwrap_or("").to_string();
        assert_eq!(first("Book", "en", "tr"), "kitap");
        assert_eq!(first(" “books,” ", "en", "tr"), "kitap");
        assert_eq!(first("stopped", "en", "tr"), first("stop", "en", "tr"));
        assert_eq!(first("went", "en", "tr"), first("go", "en", "tr"));
        assert_eq!(first("IŞIK", "tr", "en"), "light");
        assert_eq!(first("evler", "tr", "en"), "house");
        assert!(lookup("give up", "en", "tr").to_string().contains("vazgeçmek"));
        for (text, from, to) in [("The weather is nice today.", "en", "tr"), ("book", "en", "de"), ("...", "en", "tr"), ("", "tr", "en")] {
            assert_eq!(lookup(text, from, to), json!([]), "{text}");
        }
    }
}
