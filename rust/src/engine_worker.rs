//! Alt süreç: stdin/stdout üzerinden satır başına bir JSON. stdin kapanınca çıkar.
//!
//! İstekler: `{"op":"load","key","model","vocabs":[..]}`,
//! `{"op":"translate","models":[key..],"text"}`, `{"op":"free","key"}`.
//!
//! Sözcük kısa listesi (lex) bilerek kullanılmaz: kaynak sözcük başına yalnızca 50 aday bırakıp Türkçe ekleri
//! eliyor ("kabul edip etmeyeceğim emin değilim"). Tam sözlükle en→tr kalitesi ölçülür biçimde artıyor, model
//! başına ~4 MB daha az bellek gidiyor; çözme yavaşlıyor ama WASM motorundan yine hızlı.
//!
//! Yanıt: `{"result":..}` ya da `{"error":"..","dropped":[key..]}` (dropped: panic yüzünden atılan modeller).
use flate2::read::GzDecoder;
use fxtranslate::{
    engine::Engine,
    segment::{IcuSegmenter, Segmenter, MAX_SOURCE_TOKENS},
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, Read, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    sync::mpsc,
};

/// Birlikte çözülen cümlelerin dolgulu toplam belirteç sınırı (WASM'daki mini-batch-words gibi).
const BATCH_TOKENS: usize = 1024;

pub fn run() -> i32 {
    // stdin ayrı thread'de okunur: daemon uzun bir çevirinin ortasında ölürse süreç hemen kapanır.
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.read_line(&mut line) {
                Ok(n) if n > 0 => {
                    if tx.send(std::mem::take(&mut line)).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
        std::process::exit(0);
    });

    let mut models: HashMap<String, Engine> = HashMap::new();
    let mut stdout = std::io::stdout().lock();
    for line in rx {
        let mut reply = handle(&mut models, &line).to_string();
        reply.push('\n');
        if stdout.write_all(reply.as_bytes()).and_then(|()| stdout.flush()).is_err() {
            return 1;
        }
    }
    0
}

/// Kütüphane panic'i yalnızca isteği düşürür; panic'in geçtiği modeller bellekten atılır.
fn handle(models: &mut HashMap<String, Engine>, line: &str) -> Value {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return json!({ "error": format!("geçersiz istek: {e}"), "dropped": [] }),
    };
    let str_of = |key: &str| req[key].as_str().unwrap_or_default().to_string();
    let list_of = |key: &str| -> Vec<String> {
        req[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
    };
    match str_of("op").as_str() {
        "load" => {
            let key = str_of("key");
            models.remove(&key);
            match guard(|| load(Path::new(&str_of("model")), &list_of("vocabs"))) {
                Ok(engine) => {
                    models.insert(key, engine);
                    trim_heap();
                    json!({ "result": true })
                }
                Err(message) => json!({ "error": message, "dropped": [key] }),
            }
        }
        "translate" => {
            let keys = list_of("models");
            let mut text = str_of("text");
            for key in &keys {
                let Some(engine) = models.get(key) else {
                    return json!({ "error": format!("model yüklü değil: {key}"), "dropped": [key] });
                };
                match guard(|| Ok(translate(engine, &text))) {
                    Ok(out) => text = out,
                    Err(message) => {
                        models.remove(key);
                        return json!({ "error": message, "dropped": [key] });
                    }
                }
            }
            json!({ "result": text })
        }
        "free" => {
            models.remove(&str_of("key"));
            trim_heap();
            json!({ "result": true })
        }
        op => json!({ "error": format!("bilinmeyen işlem: {op}"), "dropped": [] }),
    }
}

fn guard<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            let detail = p
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| p.downcast_ref::<&str>().copied())
                .unwrap_or("bilinmeyen panic");
            Err(format!("motor beklenmedik şekilde durdu: {detail}"))
        }
    }
}

/// Yükleme sırasında kullanılan geçici tamponları işletim sistemine geri verir.
fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim herhangi bir anda çağrılabilir; argümanı bırakılacak boşluk miktarıdır.
    unsafe {
        libc::malloc_trim(0);
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let fail = |e: std::io::Error| format!("{} okunamadı: {e}", path.display());
    let raw = std::fs::read(path).map_err(fail)?;
    if !is_gz(path) {
        return Ok(raw);
    }
    let mut out = Vec::new();
    GzDecoder::new(&raw[..]).read_to_end(&mut out).map_err(fail)?;
    Ok(out)
}

fn is_gz(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "gz")
}

fn load(model: &Path, vocabs: &[String]) -> Result<Engine, String> {
    // fxtranslate 0.5.0 AVX2 çekirdeğini CPU denetimi yapmadan çağırır; denetlemezsek SIGILL alırız.
    #[cfg(target_arch = "x86_64")]
    if fxtranslate::gemm::backend() == "avx2" && !std::is_x86_feature_detected!("avx2") {
        return Err("bu işlemci AVX2 desteklemediği için çevrimdışı çeviri kullanılamıyor".into());
    }
    let (Some(src), Some(trg)) = (vocabs.first(), vocabs.last()) else {
        return Err("sözlük dosyası verilmedi".into());
    };
    let (src, trg) = (Path::new(src), Path::new(trg));
    if is_gz(model) || is_gz(src) || is_gz(trg) {
        let src_bytes = read_file(src)?;
        let trg_bytes = if src == trg { src_bytes.clone() } else { read_file(trg)? };
        Engine::from_bytes(&read_file(model)?, &src_bytes, &trg_bytes)
    } else {
        Engine::load_mmapped(model, src, trg)
    }
}

/// Bir seferde çözülen parça: kaynaktaki bayt aralığı ve dolgulu uzunluk hesabı için belirteç sayısı.
struct Unit {
    start: usize,
    end: usize,
    tokens: usize,
}

fn translate(engine: &Engine, text: &str) -> String {
    let mut units = Vec::new();
    // ICU satır sonlarında da böler; cümle araları (boşluk, boş satır) kaynaktan aynen geri konur.
    for span in IcuSegmenter::new().sentences(text) {
        split_to_window(engine, text, span.start, span.end, &mut units);
    }
    // Yalnızca boşluktan oluşan metin WASM motorunda da boş döner.
    if units.is_empty() {
        return String::new();
    }

    let mut outputs = vec![String::new(); units.len()];
    let mut order = Vec::with_capacity(units.len());
    for (i, u) in units.iter().enumerate() {
        let src = &text[u.start..u.end];
        if u.tokens > 0 && src.chars().any(char::is_alphanumeric) {
            order.push(i);
        } else {
            // Emoji, "=====" gibi çevrilecek yanı olmayan parçaları model uydurmasın.
            outputs[i] = src.to_string();
        }
    }
    order.sort_by_key(|&i| units[i].tokens);
    let mut rest = &order[..];
    while !rest.is_empty() {
        let mut n = 1;
        while n < rest.len() && (n + 1) * units[rest[n]].tokens <= BATCH_TOKENS {
            n += 1;
        }
        let (batch, tail) = rest.split_at(n);
        let sources: Vec<&str> = batch.iter().map(|&i| &text[units[i].start..units[i].end]).collect();
        // translate_batch, translate'ten farklı olarak cross-attention K/V'yi adım başına yeniden hesaplamaz.
        for (&i, out) in batch.iter().zip(engine.translate_batch(&sources)) {
            let src = &text[units[i].start..units[i].end];
            outputs[i] = clean_output(src, &out);
        }
        rest = tail;
    }

    let mut result = text[..units[0].start].to_string();
    for (i, u) in units.iter().enumerate() {
        result.push_str(&outputs[i]);
        let next = units.get(i + 1).map_or(text.len(), |n| n.start);
        result.push_str(&text[u.end..next]);
    }
    result
}

/// Belirteç sayısı (EOS hariç).
fn count(engine: &Engine, text: &str) -> usize {
    engine.src_ids(text).len() - 1
}

/// Modelin penceresine sığmayan cümleyi önce noktalama, sonra boşluk, o da yoksa karakter sınırından böler.
fn split_to_window(engine: &Engine, text: &str, mut start: usize, end: usize, units: &mut Vec<Unit>) {
    let whole = count(engine, &text[start..end]);
    if whole <= MAX_SOURCE_TOKENS {
        units.push(Unit { start, end, tokens: whole + 1 });
        return;
    }
    while start < end {
        let (mut tokens, mut cut, mut soft) = (0, start, None);
        for word in text[start..end].split_inclusive(char::is_whitespace) {
            let n = if word.trim().is_empty() { 0 } else { word_tokens(engine, word) };
            if tokens + n > MAX_SOURCE_TOKENS {
                break;
            }
            tokens += n;
            cut += word.len();
            if tokens * 2 > MAX_SOURCE_TOKENS && word.trim_end().ends_with([',', ';', ':', '—', '–', ')']) {
                soft = Some((cut, tokens));
            }
        }
        if cut == start {
            // Tek başına sığmayan boşluksuz dizi.
            (cut, tokens) = char_prefix(engine, &text[start..end]);
            cut += start;
        } else if let (true, Some(s)) = (cut < end, soft) {
            (cut, tokens) = s;
        }
        units.push(Unit { start, end: start + text[start..cut].trim_end().len(), tokens: tokens + 1 });
        start = end - text[cut..end].trim_start().len();
    }
}

/// Çok uzun bir "sözcük" zaten pencereye sığmaz; tamamını kodlamaya gerek yok.
fn word_tokens(engine: &Engine, word: &str) -> usize {
    let limit = floor_boundary(word, MAX_SOURCE_TOKENS * 64);
    count(engine, &word[..limit]) + if limit < word.len() { MAX_SOURCE_TOKENS } else { 0 }
}

fn floor_boundary(s: &str, max: usize) -> usize {
    let mut i = max.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// `s`'nin pencereye sığan en uzun karakter öneki: (bayt, belirteç). En az bir karakter ilerler.
fn char_prefix(engine: &Engine, s: &str) -> (usize, usize) {
    let word_end = s.find(char::is_whitespace).unwrap_or(s.len());
    let limit = floor_boundary(&s[..word_end], MAX_SOURCE_TOKENS * 16);
    let bounds: Vec<usize> = s[..limit].char_indices().map(|(i, c)| i + c.len_utf8()).collect();
    // Karakter arttıkça belirteç sayısı hemen hemen tekdüze artar; küçük sapmalar pencereyi az aşabilir.
    let (mut lo, mut hi) = (0, bounds.len().saturating_sub(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if count(engine, &s[..bounds[mid]]) <= MAX_SOURCE_TOKENS {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let end = bounds.get(lo).copied().unwrap_or(s.len());
    (end, count(engine, &s[..end]))
}

/// fxtranslate sözlükte olmayan karakterlerin bayt parçalarını ("<0xF0><0x9F>…") düz metin olarak bırakır;
/// ardışık parçaları UTF-8 karaktere çevirir, geçersiz kalanları atar.
fn join_byte_pieces(s: &str) -> String {
    fn byte_at(s: &str) -> Option<u8> {
        let hex = s.strip_prefix("<0x")?.get(..3)?.strip_suffix('>')?;
        u8::from_str_radix(hex, 16).ok()
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("<0x") {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let mut bytes = Vec::new();
        while let Some(b) = byte_at(rest) {
            bytes.push(b);
            rest = &rest[6..];
        }
        if bytes.is_empty() {
            out.push_str("<0x");
            rest = &rest[3..];
        }
        out.extend(bytes.utf8_chunks().map(|c| c.valid()));
    }
    out.push_str(rest);
    out
}

/// Model çıktısını temizler: bayt parçalarını birleştirir, kaynak parça tireyle başlamıyorsa
/// modelin kısa cümlelerin başına eklediği `- ` önekini temizler; boş kalan çıktıda kaynağı korur.
fn clean_output(src: &str, out: &str) -> String {
    let out = if src.contains("<0x") { out.to_string() } else { join_byte_pieces(out) };
    let out = if !src.trim_start().starts_with(['-', '–', '—']) {
        out.strip_prefix("- ").unwrap_or(&out)
    } else {
        &out
    };
    let out = out.trim_end();
    // Model bazı kısa girdilere ("HEAD") boş yanıt verir; metinden parça kaybetmektense kaynağı koru.
    if out.trim().is_empty() { src.to_string() } else { out.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_pieces_become_characters() {
        assert_eq!(join_byte_pieces("Harika! <0xF0><0x9F><0x91><0x8D> bitti"), "Harika! 👍 bitti");
        assert_eq!(join_byte_pieces("<0xF0><0x9F> x"), " x");
        assert_eq!(join_byte_pieces("a <0xZZ> b <0x"), "a <0xZZ> b <0x");
        assert_eq!(join_byte_pieces("düz ğ"), "düz ğ");
    }

    #[test]
    fn spurious_leading_dash_is_stripped_unless_source_starts_with_dash() {
        assert_eq!(clean_output("How are you?", "- Nasılsın?"), "Nasılsın?");
        assert_eq!(clean_output("How are you?", "- Nasılsın?  "), "Nasılsın?");
        assert_eq!(clean_output("- How are you?", "- Nasılsın?"), "- Nasılsın?");
        assert_eq!(clean_output("  - Item one", "- Öğe bir"), "- Öğe bir");
        assert_eq!(clean_output("— How are you?", "- Nasılsın?"), "- Nasılsın?");
        assert_eq!(clean_output("How are you?", "- "), "How are you?");
        assert_eq!(clean_output("HEAD", "   "), "HEAD");
        assert_eq!(clean_output("a-b", "-a-b"), "-a-b");
    }

    #[test]
    fn short_sentence_with_real_model_has_no_spurious_dash() {
        let Some(home) = std::env::var_os("HOME") else { return };
        let dir = Path::new(&home).join(".local/share/translate/packs/en-tr");
        let Ok(meta_text) = std::fs::read_to_string(dir.join("pack.json")) else { return };
        let Ok(meta) = serde_json::from_str::<Value>(&meta_text) else { return };
        let Some(files) = meta["files"].as_object() else { return };
        let Some(model) = files.get("model").and_then(Value::as_str) else { return };
        let vocabs: Vec<String> = match files.get("vocab").and_then(Value::as_str) {
            Some(v) => vec![dir.join(v).to_string_lossy().into_owned()],
            None => ["srcvocab", "trgvocab"]
                .into_iter()
                .filter_map(|k| files.get(k).and_then(Value::as_str))
                .map(|v| dir.join(v).to_string_lossy().into_owned())
                .collect(),
        };
        let engine = load(&dir.join(model), &vocabs).unwrap();
        let out = translate(&engine, "How are you?");
        assert!(!out.starts_with("- "), "beklenmeyen tire öneki: {out:?}");
        assert!(!out.is_empty());
        let dashed = translate(&engine, "- How are you?");
        assert!(dashed.starts_with("- "), "kaynak tireliyken tire korunmalı: {dashed:?}");
    }

    #[test]
    fn bad_requests_get_an_error_reply() {
        let mut models = HashMap::new();
        for line in ["", "{", r#"{"op":"x"}"#, r#"{"op":"translate","models":["yok"],"text":"a"}"#] {
            assert!(handle(&mut models, line)["error"].is_string(), "{line}");
        }
        assert!(handle(&mut models, r#"{"op":"load","key":"k","model":"/yok","vocabs":[]}"#)["error"].is_string());
    }

    #[test]
    fn panics_become_errors() {
        let err = guard::<()>(|| panic!("dizin {} sınır dışı", 7)).unwrap_err();
        assert!(err.contains("dizin 7 sınır dışı"), "{err}");
    }
}
