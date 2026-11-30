//! Google Cloud Translation Basic (v2), kullanıcının kendi API anahtarıyla.
//!
//! <https://docs.cloud.google.com/translate/docs/reference/rest/v2/translate>
//! Anahtar URL'ye yazılmaz, `X-goog-api-key` başlığıyla gönderilir.
use super::{network_error, OnlineResult, SERVER_ERROR};
use crate::{error::{AppError, Result}, http::HttpClient};
use serde_json::{json, Value};
use std::time::Duration;

const ENDPOINT: &str = "https://translation.googleapis.com/language/translate/v2";
const ACCESS_DENIED: &str = "Erişim reddedildi: anahtarı, Cloud Translation API’sini ve faturalandırmayı kontrol edin";

pub fn translate(http: &dyn HttpClient, text: &str, from: &str, to: &str, api_key: &str, timeout_ms: u64) -> Result<OnlineResult> {
    if api_key.is_empty() {
        return Err(AppError::new(400, "no_api_key", "Google Cloud API anahtarı ayarlanmamış"));
    }
    // Başlığa yazılamayacak bir değer, HTTP kitaplığının hata metninde anahtarı açığa çıkarabilir.
    if !api_key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(AppError::new(502, "invalid_api_key", "Google Cloud API anahtarı geçersiz karakter içeriyor"));
    }

    let mut body = json!({ "q": text, "target": to_google(to), "format": "text" });
    if !from.is_empty() && from != "auto" {
        body["source"] = Value::from(to_google(from));
    }

    let redact = |message: String| network_error(message.replace(api_key, "••••"));
    let res = http
        .request(
            "POST",
            ENDPOINT,
            &[("X-goog-api-key", api_key), ("Content-Type", "application/json; charset=utf-8")],
            Some(body.to_string().as_bytes()),
            Duration::from_millis(timeout_ms),
        )
        .map_err(redact)?;

    if !res.ok() {
        let status = res.status;
        // Google'ın hata metni mesaja eklenmez: isteğin ayrıntılarını (anahtar dahil) yineleyebilir.
        let code = match status {
            429 => "rate_limited",
            400 | 403 => error_code(status, &res.json().unwrap_or_default()),
            500.. => SERVER_ERROR,
            _ => "online_failed",
        };
        let message = match code {
            "invalid_api_key" => "Google Cloud API anahtarı geçersiz".to_string(),
            "access_denied" => ACCESS_DENIED.to_string(),
            _ => format!("Google Cloud çeviri isteği başarısız (HTTP {status})"),
        };
        return Err(AppError::new(502, code, message));
    }

    let data = res.json().map_err(redact)?;
    let first = &data["data"]["translations"][0];
    let Some(translation) = first["translatedText"].as_str().filter(|s| !s.is_empty()) else {
        return Err(AppError::new(502, "online_failed", "Google Cloud boş bir çeviri döndürdü"));
    };
    let detected = first["detectedSourceLanguage"].as_str().filter(|s| !s.is_empty());

    Ok(OnlineResult {
        translation: translation.to_string(),
        from: detected.map_or(from, from_google).to_string(),
        to: to.to_string(),
        provider: "google",
    })
}

fn to_google(lang: &str) -> &str {
    match lang {
        "zh-Hans" => "zh-CN",
        "zh-Hant" => "zh-TW",
        other => other,
    }
}

fn from_google(lang: &str) -> &str {
    match lang {
        "zh-CN" => "zh-Hans",
        "zh-TW" => "zh-Hant",
        other => other,
    }
}

/// 400/403 gövdesindeki `error.details[].reason` (yeni biçim) ve `error.errors[].reason` (v2 biçimi).
fn error_code(status: u16, body: &Value) -> &'static str {
    let reasons: Vec<String> = ["details", "errors"]
        .iter()
        .filter_map(|field| body["error"][*field].as_array())
        .flatten()
        .filter_map(|item| item["reason"].as_str())
        .map(str::to_ascii_lowercase)
        .collect();
    // dailyLimitExceeded, userRateLimitExceeded, RATE_LIMIT_EXCEEDED, quotaExceeded …
    // "dailyLimitExceededUnreg" kota değil, kimliksiz (anahtarsız) istek demektir.
    let quota = |r: &String| (r.contains("limit") || r.contains("quota")) && !r.ends_with("unreg");
    let invalid = |r: &String| ["api_key_invalid", "api_key_expired", "keyinvalid", "keyexpired"].contains(&r.as_str());
    // API_KEY_*_BLOCKED, SERVICE_DISABLED, accessNotConfigured, BILLING_DISABLED …: anahtar tanınıyor, erişim yok.
    let access = |r: &String| {
        r.starts_with("api_key_") || ["service_disabled", "accessnotconfigured", "billing_disabled", "forbidden"].contains(&r.as_str())
    };
    if reasons.iter().any(quota) {
        "quota_exceeded"
    } else if reasons.iter().any(invalid) {
        "invalid_api_key"
    } else if status == 403 || reasons.iter().any(access) {
        // Nedeni tanınmayan 403 de erişim sorunudur; tanınmayan 400 (ör. desteklenmeyen dil) değildir.
        "access_denied"
    } else {
        "online_failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::{fake::FakeHttp, NETWORK_ERROR};

    const KEY: &str = "AIza-gizli-1234";

    fn ok(item: Value) -> FakeHttp {
        FakeHttp::reply(200, json!({"data": {"translations": [item]}}))
    }

    #[test]
    fn istek_bicimi() {
        let http = ok(json!({"translatedText": "Tom's \"book\"", "detectedSourceLanguage": "tr"}));
        let r = translate(&http, "a&b", "auto", "en", KEY, 99).unwrap();
        assert_eq!((r.translation.as_str(), r.from.as_str(), r.to.as_str(), r.provider), ("Tom's \"book\"", "tr", "en", "google"));
        let c = http.calls.lock().unwrap()[0].clone();
        assert_eq!((c.method.as_str(), c.url.as_str()), ("POST", ENDPOINT));
        assert_eq!(c.headers[0], ("X-goog-api-key".into(), KEY.into()));
        assert_eq!(c.headers[1], ("Content-Type".into(), "application/json; charset=utf-8".into()));
        assert_eq!(serde_json::from_str::<Value>(&c.body).unwrap(), json!({"q": "a&b", "target": "en", "format": "text"}));
        assert!(!c.body.contains(KEY));
        assert_eq!(c.timeout, Duration::from_millis(99));
    }

    #[test]
    fn dil_kodlari() {
        // Kaynak verilince yanıtta detectedSourceLanguage olmaz: istenen kod korunur.
        let http = ok(json!({"translatedText": "x"}));
        let r = translate(&http, "x", "zh-Hant", "zh-Hans", KEY, 1).unwrap();
        assert_eq!((r.from.as_str(), r.to.as_str()), ("zh-Hant", "zh-Hans"));
        let body: Value = serde_json::from_str(&http.calls.lock().unwrap()[0].body).unwrap();
        assert_eq!((body["source"].as_str(), body["target"].as_str()), (Some("zh-TW"), Some("zh-CN")));
        for (google, ours) in [("zh-CN", "zh-Hans"), ("zh-TW", "zh-Hant"), ("de", "de")] {
            let http = ok(json!({"translatedText": "x", "detectedSourceLanguage": google}));
            assert_eq!(translate(&http, "x", "auto", "tr", KEY, 1).unwrap().from, ours);
        }
        assert_eq!(translate(&ok(json!({"translatedText": "x"})), "x", "auto", "tr", KEY, 1).unwrap().from, "auto");
    }

    #[test]
    fn hata_kodlari() {
        let details = |r: &str| json!({"error": {"details": [{"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": r}]}});
        let errors = |r: &str| json!({"error": {"errors": [{"reason": r}]}});
        let both = json!({"error": {"errors": [{"reason": "badRequest"}], "details": [{"reason": "API_KEY_INVALID"}]}});
        let cases = [
            (400, both, "invalid_api_key"),
            (400, errors("keyInvalid"), "invalid_api_key"),
            (400, errors("keyExpired"), "invalid_api_key"),
            (400, errors("invalid"), "online_failed"),
            (400, json!({}), "online_failed"),
            (403, details("SERVICE_DISABLED"), "access_denied"),
            (403, details("API_KEY_SERVICE_BLOCKED"), "access_denied"),
            (403, errors("dailyLimitExceededUnreg"), "access_denied"),
            (403, json!({}), "access_denied"),
            (403, details("BILLING_DISABLED"), "access_denied"),
            (403, errors("keyInvalid"), "invalid_api_key"),
            (400, details("BILLING_DISABLED"), "access_denied"),
            (403, errors("dailyLimitExceeded"), "quota_exceeded"),
            (403, errors("userRateLimitExceeded"), "quota_exceeded"),
            (403, details("RATE_LIMIT_EXCEEDED"), "quota_exceeded"),
            (429, json!({}), "rate_limited"),
            (500, json!({}), SERVER_ERROR),
        ];
        for (status, body, code) in cases {
            let e = translate(&FakeHttp::reply(status, body.clone()), "x", "auto", "tr", KEY, 1).unwrap_err();
            assert_eq!((e.status, e.code.as_str()), (502, code), "{status} {body}");
            let message = match code {
                "invalid_api_key" => "Google Cloud API anahtarı geçersiz".to_string(),
                "access_denied" => ACCESS_DENIED.to_string(),
                _ => format!("Google Cloud çeviri isteği başarısız (HTTP {status})"),
            };
            assert_eq!(e.message, message);
        }
        let e = translate(&FakeHttp::new(|_| Ok((403, "<html>".into()))), "x", "auto", "tr", KEY, 1).unwrap_err();
        assert_eq!(e.code, "access_denied");
    }

    #[test]
    fn bos_anahtar_ve_bos_ceviri() {
        let http = ok(json!({"translatedText": ""}));
        let e = translate(&http, "x", "auto", "tr", "", 1).unwrap_err();
        assert_eq!((e.status, e.code.as_str(), http.count()), (400, "no_api_key", 0));
        let e = translate(&http, "x", "auto", "tr", KEY, 1).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (502, "online_failed"));
        assert_eq!(translate(&FakeHttp::reply(200, json!({})), "x", "auto", "tr", KEY, 1).unwrap_err().code, "online_failed");
    }

    #[test]
    fn ag_hatasi_ve_anahtar_gizliligi() {
        let e = translate(&FakeHttp::new(|_| Err(format!("bağlantı koptu: {KEY}"))), "x", "auto", "tr", KEY, 1).unwrap_err();
        assert_eq!((e.code.as_str(), e.message.as_str()), (NETWORK_ERROR, "bağlantı koptu: ••••"));
        let e = translate(&FakeHttp::new(|_| Ok((200, "<html>".into()))), "x", "auto", "tr", KEY, 1).unwrap_err();
        assert_eq!(e.code, NETWORK_ERROR);
        let echo = json!({"error": {"message": KEY, "errors": [{"reason": "keyInvalid", "message": KEY}]}});
        let e = translate(&FakeHttp::reply(400, echo), "x", "auto", "tr", KEY, 1).unwrap_err();
        assert!(!format!("{e:?}").contains(KEY));
        let http = ok(json!({"translatedText": "x"}));
        let e = translate(&http, "x", "auto", "tr", "gizli\r\nanahtar", 1).unwrap_err();
        assert_eq!((e.code.as_str(), http.count()), ("invalid_api_key", 0));
        assert!(!e.message.contains("gizli"));
    }
}
