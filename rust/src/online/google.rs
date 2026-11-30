//! Karşılığı: daemon/src/engines/google.js
//!
//! Google Translate'in anahtarsız (resmi olmayan, "gtx" istemcisi) uç noktası.
use super::OnlineResult;
use crate::{error::{AppError, Result}, http::HttpClient};
use serde_json::{Map, Value};
use std::time::Duration;
use url::form_urlencoded::Serializer;

const ENDPOINT: &str = "https://translate.googleapis.com/translate_a/single";

/// JS'te AppError olmayan hataların (ağ, bozuk yanıt) iç kodu. Translator bunu istemciye göstermeden
/// `online_failed` olarak sarar.
pub(crate) const NETWORK_ERROR: &str = "network_error";

pub(crate) fn network_error(message: String) -> AppError {
    let message = if message.is_empty() { "Bilinmeyen ağ hatası".to_string() } else { message };
    AppError::new(502, NETWORK_ERROR, message)
}

pub fn translate(http: &dyn HttpClient, text: &str, from: &str, to: &str, dictionary: bool, timeout_ms: u64) -> Result<OnlineResult> {
    let mut params = Serializer::new(String::new());
    params
        .append_pair("client", "gtx")
        .append_pair("sl", from)
        .append_pair("tl", to)
        .append_pair("dt", "t") // çeviri
        .append_pair("dj", "1"); // nesne biçiminde JSON
    // Sözlük eklentisi açıksa: kelime türleri ve her karşılığın geri çevirileri (eş anlamlılar).
    if dictionary {
        params.append_pair("dt", "bd");
    }
    let url = format!("{ENDPOINT}?{}", params.finish());
    let body = Serializer::new(String::new()).append_pair("q", text).finish();

    let res = http
        .request(
            "POST",
            &url,
            &[("Content-Type", "application/x-www-form-urlencoded;charset=UTF-8")],
            Some(body.as_bytes()),
            Duration::from_millis(timeout_ms),
        )
        .map_err(network_error)?;

    if !res.ok() {
        let code = if res.status == 429 { "rate_limited" } else { "online_failed" };
        return Err(AppError::new(502, code, format!("Google çeviri isteği başarısız (HTTP {})", res.status)));
    }

    let data = res.json().map_err(network_error)?;
    let translation: String = array(&data["sentences"]).iter().filter_map(|s| s["trans"].as_str()).collect();
    if translation.is_empty() {
        return Err(AppError::new(502, "online_failed", "Google boş bir çeviri döndürdü"));
    }

    let dict = if dictionary { array(&data["dict"]).iter().filter_map(dict_entry).collect() } else { Vec::new() };

    Ok(OnlineResult {
        translation,
        from: data["src"].as_str().filter(|s| !s.is_empty()).unwrap_or(from).to_string(),
        to: to.to_string(),
        dictionary: dict,
        provider: "google",
    })
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// {pos, terms:[{word, synonyms, score}]}; karşılığı olmayan tür atlanır.
fn dict_entry(d: &Value) -> Option<Value> {
    let terms: Vec<Value> = array(&d["entry"])
        .iter()
        .take(8)
        .map(|e| {
            let mut term = Map::new();
            if let Some(word) = e.get("word") {
                term.insert("word".into(), word.clone());
            }
            let synonyms: Vec<Value> = array(&e["reverse_translation"]).iter().take(5).cloned().collect();
            term.insert("synonyms".into(), synonyms.into());
            term.insert("score".into(), if e["score"].is_number() { e["score"].clone() } else { Value::Null });
            Value::Object(term)
        })
        .collect();
    if terms.is_empty() {
        return None;
    }
    let mut entry = Map::new();
    entry.insert("pos".into(), d["pos"].as_str().unwrap_or("").into());
    entry.insert("terms".into(), terms.into());
    Some(Value::Object(entry))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::http::Response;
    use serde_json::json;
    use std::sync::Mutex;

    #[derive(Debug, Clone)]
    pub(crate) struct Call {
        pub method: String,
        pub url: String,
        pub headers: Vec<(String, String)>,
        pub body: String,
        pub timeout: Duration,
    }
    type Handler = Box<dyn Fn(&Call) -> std::result::Result<(u16, String), String> + Send + Sync>;

    /// Gerçek ağa çıkmayan sahte istemci.
    pub(crate) struct FakeHttp {
        pub calls: Mutex<Vec<Call>>,
        handler: Handler,
    }
    impl FakeHttp {
        pub fn new(handler: impl Fn(&Call) -> std::result::Result<(u16, String), String> + Send + Sync + 'static) -> Self {
            Self { calls: Mutex::new(Vec::new()), handler: Box::new(handler) }
        }
        pub fn reply(status: u16, body: Value) -> Self {
            let body = body.to_string();
            Self::new(move |_| Ok((status, body.clone())))
        }
        pub fn count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }
    impl HttpClient for FakeHttp {
        fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>, timeout: Duration) -> std::result::Result<Response, String> {
            let call = Call {
                method: method.into(),
                url: url.into(),
                headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                body: String::from_utf8(body.unwrap_or_default().to_vec()).unwrap(),
                timeout,
            };
            self.calls.lock().unwrap().push(call.clone());
            let (status, body) = (self.handler)(&call)?;
            Ok(Response { status, body: Box::new(std::io::Cursor::new(body.into_bytes())) })
        }
    }

    #[test]
    fn istek_bicimi() {
        let http = FakeHttp::reply(200, json!({"sentences": [{"trans": "Merhaba "}, {"translit": "x"}, {"trans": "dünya"}], "src": "en"}));
        let r = translate(&http, "a b&c=ç", "auto", "tr", false, 1234).unwrap();
        assert_eq!((r.translation.as_str(), r.from.as_str(), r.to.as_str(), r.provider), ("Merhaba dünya", "en", "tr", "google"));
        assert!(r.dictionary.is_empty());
        let c = http.calls.lock().unwrap()[0].clone();
        assert_eq!(c.method, "POST");
        assert_eq!(c.url, format!("{ENDPOINT}?client=gtx&sl=auto&tl=tr&dt=t&dj=1"));
        assert_eq!(c.body, "q=a+b%26c%3D%C3%A7");
        assert_eq!(c.headers, [("Content-Type".to_string(), "application/x-www-form-urlencoded;charset=UTF-8".to_string())]);
        assert_eq!(c.timeout, Duration::from_millis(1234));
    }

    #[test]
    fn sozluk_bicimi() {
        let entries: Vec<Value> = (0..10).map(|i| json!({"word": format!("w{i}"), "reverse_translation": ["1","2","3","4","5","6"], "score": 0.5})).collect();
        let http = FakeHttp::reply(200, json!({"sentences": [{"trans": "banka"}], "dict": [
            {"pos": "noun", "entry": entries},
            {"pos": "verb", "entry": []},
            {"entry": [{"word": "kıyı"}]}
        ]}));
        let r = translate(&http, "bank", "en", "tr", true, 10).unwrap();
        assert_eq!(r.from, "en");
        assert!(http.calls.lock().unwrap()[0].url.ends_with("&dj=1&dt=bd"));
        assert_eq!(r.dictionary.len(), 2);
        assert_eq!(r.dictionary[0]["terms"].as_array().unwrap().len(), 8);
        assert_eq!(r.dictionary[0]["terms"][0].to_string(), r#"{"word":"w0","synonyms":["1","2","3","4","5"],"score":0.5}"#);
        assert_eq!(r.dictionary[1].to_string(), r#"{"pos":"","terms":[{"word":"kıyı","synonyms":[],"score":null}]}"#);
    }

    #[test]
    fn hatalar() {
        let err = |http: FakeHttp| translate(&http, "x", "auto", "tr", false, 10).unwrap_err();
        let e = err(FakeHttp::reply(429, json!({})));
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (502, "rate_limited", "Google çeviri isteği başarısız (HTTP 429)"));
        assert_eq!(err(FakeHttp::reply(500, json!({}))).code, "online_failed");
        let e = err(FakeHttp::reply(200, json!({"sentences": []})));
        assert_eq!(e.message, "Google boş bir çeviri döndürdü");
        assert_eq!(err(FakeHttp::new(|_| Ok((200, "<html>".into())))).code, NETWORK_ERROR);
        let e = err(FakeHttp::new(|_| Err(String::new())));
        assert_eq!((e.code.as_str(), e.message.as_str()), (NETWORK_ERROR, "Bilinmeyen ağ hatası"));
    }
}
