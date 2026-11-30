//! Karşılığı: daemon/src/engines/deepl.js
//!
//! DeepL API (isteğe bağlı). Ücretsiz anahtarlar ":fx" ile biter ve api-free uç noktasını kullanır.
use super::{google::network_error, OnlineResult};
use crate::{error::{AppError, Result}, http::HttpClient};
use serde_json::{json, Value};
use std::time::Duration;

pub fn translate(http: &dyn HttpClient, text: &str, from: &str, to: &str, api_key: &str, timeout_ms: u64) -> Result<OnlineResult> {
    if api_key.is_empty() {
        return Err(AppError::new(400, "no_api_key", "DeepL API anahtarı ayarlanmamış"));
    }

    let host = if api_key.ends_with(":fx") { "api-free.deepl.com" } else { "api.deepl.com" };
    let target = match to {
        "en" => "EN-US".to_string(),
        "pt" => "PT-BR".to_string(),
        "zh" => "ZH-HANS".to_string(),
        other => other.to_uppercase(),
    };
    let mut body = json!({ "text": [text], "target_lang": target });
    if !from.is_empty() && from != "auto" {
        body["source_lang"] = Value::from(from.to_uppercase());
    }

    let auth = format!("DeepL-Auth-Key {api_key}");
    let res = http
        .request(
            "POST",
            &format!("https://{host}/v2/translate"),
            &[("Authorization", &auth), ("Content-Type", "application/json")],
            Some(body.to_string().as_bytes()),
            Duration::from_millis(timeout_ms),
        )
        .map_err(network_error)?;

    if !res.ok() {
        let code = match res.status {
            456 => "quota_exceeded",
            403 => "invalid_api_key",
            _ => "online_failed",
        };
        return Err(AppError::new(502, code, format!("DeepL isteği başarısız (HTTP {})", res.status)));
    }

    let data = res.json().map_err(network_error)?;
    let first = &data["translations"][0];
    let Some(translation) = first["text"].as_str().filter(|s| !s.is_empty()) else {
        return Err(AppError::new(502, "online_failed", "DeepL boş bir çeviri döndürdü"));
    };
    let detected = first["detected_source_language"].as_str().filter(|s| !s.is_empty());

    Ok(OnlineResult {
        translation: translation.to_string(),
        from: detected.unwrap_or(from).to_lowercase(),
        to: to.to_string(),
        dictionary: Vec::new(),
        provider: "deepl",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::google::tests::FakeHttp;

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
        for (status, code) in [(456, "quota_exceeded"), (403, "invalid_api_key"), (500, "online_failed")] {
            let e = translate(&FakeHttp::reply(status, json!({})), "x", "auto", "tr", "k", 1).unwrap_err();
            assert_eq!((e.status, e.code.as_str()), (502, code));
            assert_eq!(e.message, format!("DeepL isteği başarısız (HTTP {status})"));
        }
    }
}
