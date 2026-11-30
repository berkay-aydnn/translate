//! Eski Node karşılığı (git b324596): daemon/src/engines/deepl.js
//!
//! DeepL API (kullanıcının kendi anahtarıyla). Ücretsiz anahtarlar ":fx" ile biter ve api-free uç noktasını kullanır.
use super::{network_error, OnlineResult, SERVER_ERROR};
use crate::{error::{AppError, Result}, http::HttpClient};
use serde_json::{json, Value};
use std::time::Duration;

pub fn translate(http: &dyn HttpClient, text: &str, from: &str, to: &str, api_key: &str, timeout_ms: u64) -> Result<OnlineResult> {
    if api_key.is_empty() {
        return Err(AppError::new(400, "no_api_key", "DeepL API anahtarı ayarlanmamış"));
    }

    // Başlığa yazılamayacak bir değer, HTTP kitaplığının hata metninde anahtarı açığa çıkarabilir.
    if !api_key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(AppError::new(502, "invalid_api_key", "DeepL API anahtarı geçersiz karakter içeriyor"));
    }

    let host = if api_key.ends_with(":fx") { "api-free.deepl.com" } else { "api.deepl.com" };
    let explicit_source = !from.is_empty() && from != "auto";
    let mut body = json!({ "text": [text], "target_lang": target_code(to) });
    if explicit_source {
        body["source_lang"] = Value::from(source_code(from));
    }

    let auth = format!("DeepL-Auth-Key {api_key}");
    let redact = |message: String| network_error(message.replace(api_key, "••••"));
    let res = http
        .request(
            "POST",
            &format!("https://{host}/v2/translate"),
            &[("Authorization", &auth), ("Content-Type", "application/json")],
            Some(body.to_string().as_bytes()),
            Duration::from_millis(timeout_ms),
        )
        .map_err(redact)?;

    if !res.ok() {
        let code = match res.status {
            403 => "invalid_api_key",
            429 => "rate_limited",
            456 => "quota_exceeded",
            500.. => SERVER_ERROR,
            _ => "online_failed",
        };
        return Err(AppError::new(502, code, format!("DeepL isteği başarısız (HTTP {})", res.status)));
    }

    let data = res.json().map_err(redact)?;
    let first = &data["translations"][0];
    let Some(translation) = first["text"].as_str().filter(|s| !s.is_empty()) else {
        return Err(AppError::new(502, "online_failed", "DeepL boş bir çeviri döndürdü"));
    };
    let detected = first["detected_source_language"].as_str().filter(|s| !s.is_empty());

    Ok(OnlineResult {
        translation: translation.to_string(),
        // Kaynak verilmişse istenen kod korunur: DeepL yalnız temel dili ("ZH") bildirir.
        from: if explicit_source { from.to_string() } else { detected.unwrap_or("auto").to_lowercase() },
        to: to.to_string(),
        provider: "deepl",
    })
}

/// Hedef dil: Çince yazı biçimiyle (ZH-HANS/ZH-HANT), İngilizce ve Portekizce bölgeyle istenir.
fn target_code(lang: &str) -> String {
    match lang {
        "en" => "EN-US".to_string(),
        "pt" => "PT-BR".to_string(),
        "zh" | "zh-Hans" | "zh-CN" => "ZH-HANS".to_string(),
        "zh-Hant" | "zh-TW" => "ZH-HANT".to_string(),
        other => other.to_uppercase(),
    }
}

/// Kaynak dilde DeepL alt etiket kabul etmez.
fn source_code(lang: &str) -> String {
    lang.split('-').next().unwrap_or(lang).to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::{fake::FakeHttp, NETWORK_ERROR};

    #[test]
    fn istek_bicimi() {
        let http = FakeHttp::reply(200, json!({"translations": [{"text": "Hello", "detected_source_language": "TR"}]}));
        let r = translate(&http, "Merhaba", "auto", "en", "k:fx", 99).unwrap();
        assert_eq!((r.translation.as_str(), r.from.as_str(), r.to.as_str(), r.provider), ("Hello", "tr", "en", "deepl"));
        translate(&http, "Merhaba", "TR", "de", "k", 99).unwrap();
        let calls = http.calls.lock().unwrap();
        assert_eq!(calls[0].method, "POST");
        assert_eq!(calls[0].url, "https://api-free.deepl.com/v2/translate");
        assert_eq!(calls[0].body, r#"{"text":["Merhaba"],"target_lang":"EN-US"}"#);
        assert_eq!(calls[0].headers[0], ("Authorization".into(), "DeepL-Auth-Key k:fx".into()));
        assert_eq!(calls[0].headers[1], ("Content-Type".into(), "application/json".into()));
        assert_eq!(calls[0].timeout, Duration::from_millis(99));
        assert_eq!(calls[1].url, "https://api.deepl.com/v2/translate");
        assert_eq!(calls[1].body, r#"{"text":["Merhaba"],"target_lang":"DE","source_lang":"TR"}"#);
    }

    #[test]
    fn hatalar() {
        let http = FakeHttp::reply(200, json!({}));
        let e = translate(&http, "x", "auto", "tr", "", 1).unwrap_err();
        assert_eq!((e.status, e.code.as_str(), http.count()), (400, "no_api_key", 0));
        assert_eq!(translate(&http, "x", "auto", "tr", "k", 1).unwrap_err().message, "DeepL boş bir çeviri döndürdü");
        for (status, code) in [(456, "quota_exceeded"), (429, "rate_limited"), (403, "invalid_api_key"), (400, "online_failed"), (500, SERVER_ERROR), (529, SERVER_ERROR)] {
            let e = translate(&FakeHttp::reply(status, json!({})), "x", "auto", "tr", "k", 1).unwrap_err();
            assert_eq!((e.status, e.code.as_str()), (502, code));
            assert_eq!(e.message, format!("DeepL isteği başarısız (HTTP {status})"));
        }
    }

    #[test]
    fn dil_kodlari() {
        let http = FakeHttp::reply(200, json!({"translations": [{"text": "x", "detected_source_language": "ZH"}]}));
        for (to, code) in [("zh", "ZH-HANS"), ("zh-Hans", "ZH-HANS"), ("zh-Hant", "ZH-HANT"), ("pt", "PT-BR"), ("pt-PT", "PT-PT"), ("de", "DE")] {
            translate(&http, "x", "auto", to, "k", 1).unwrap();
            let body: Value = serde_json::from_str(&http.calls.lock().unwrap().last().unwrap().body).unwrap();
            assert_eq!(body["target_lang"], code, "{to}");
        }
        for (from, code) in [("zh-Hans", "ZH"), ("zh-Hant", "ZH"), ("pt-BR", "PT"), ("de", "DE")] {
            assert_eq!(translate(&http, "x", from, "tr", "k", 1).unwrap().from, from);
            let body: Value = serde_json::from_str(&http.calls.lock().unwrap().last().unwrap().body).unwrap();
            assert_eq!(body["source_lang"], code, "{from}");
        }
        assert_eq!(translate(&http, "x", "auto", "tr", "k", 1).unwrap().from, "zh");
    }

    #[test]
    fn anahtar_gizliligi() {
        const KEY: &str = "gizli-1234:fx";
        let e = translate(&FakeHttp::new(|_| Err(format!("bağlantı koptu: {KEY}"))), "x", "auto", "tr", KEY, 1).unwrap_err();
        assert_eq!((e.code.as_str(), e.message.as_str()), (NETWORK_ERROR, "bağlantı koptu: ••••"));
        let http = FakeHttp::reply(200, json!({}));
        for bad in ["gizli\r\nanahtar", "gizli anahtar", "gizliğ"] {
            let e = translate(&http, "x", "auto", "tr", bad, 1).unwrap_err();
            assert_eq!((e.status, e.code.as_str(), http.count()), (502, "invalid_api_key", 0));
            assert!(!e.message.contains("gizli"));
        }
    }
}
