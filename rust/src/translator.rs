//! Eski Node karşılığı (git b324596): daemon/src/translator.js
//!
//! Motor seçimi:
//!   auto    → seçili sağlayıcının (Google Cloud/DeepL) anahtarı varsa çevrimiçi; yoksa ya da hata olursa yerel model
//!   online  → yalnız çevrimiçi (kullanıcının API anahtarı gerekir)
//!   offline → yalnız yerel model (internet hiç kullanılmaz)
use crate::{
    config::{Config, ConfigData},
    detect::detect_language,
    engine::OfflineEngine,
    error::{AppError, Result},
    events::EventBus,
    history::History,
    http::HttpClient,
    online::{self, deepl, google_cloud, OnlineResult},
    packs::{Pack, PackManager},
    plugins::PluginManager,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::{
    collections::{hash_map::RandomState, VecDeque},
    hash::BuildHasher,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

const MAX_CHARS: usize = 20000;
const CACHE_SIZE: usize = 200;

/// Translator'ın diğer modüllerden ihtiyaç duyduğu her şey; testlerde sahtesi verilir.
trait Host: Send + Sync {
    fn config(&self) -> ConfigData;
    fn source_languages(&self) -> Vec<String>;
    fn route(&self, from: &str, to: &str) -> Option<Vec<Pack>>;
    fn add_history(&self, entry: Value);
    fn dictionary_enabled(&self) -> bool;
}

struct Modules {
    config: Arc<Config>,
    packs: Arc<PackManager>,
    history: Arc<History>,
    plugins: Arc<PluginManager>,
}
impl Host for Modules {
    fn config(&self) -> ConfigData {
        self.config.get()
    }
    fn source_languages(&self) -> Vec<String> {
        self.packs.source_languages()
    }
    fn route(&self, from: &str, to: &str) -> Option<Vec<Pack>> {
        self.packs.route(from, to)
    }
    fn add_history(&self, entry: Value) {
        self.history.add(entry)
    }
    fn dictionary_enabled(&self) -> bool {
        self.plugins.is_enabled("dictionary")
    }
}

/// mode, sağlayıcı+anahtar izi, from, target, text
type CacheKey = (String, u64, String, String, String);

/// Devre kesici.
#[derive(Default)]
struct Breaker {
    /// Durumun ait olduğu sağlayıcı+anahtar izi; ayar değişince durum sıfırlanır.
    settings: u64,
    down_until: Option<Instant>,
    last_error: Option<String>,
}
impl Breaker {
    fn is_down(&self) -> bool {
        self.down_until.is_some_and(|t| Instant::now() < t)
    }
}

pub struct Translator {
    host: Box<dyn Host>,
    engine: Arc<dyn OfflineEngine>,
    bus: Arc<EventBus>,
    http: Arc<dyn HttpClient>,
    /// En eski başta.
    cache: Mutex<VecDeque<(CacheKey, Map<String, Value>)>>,
    breaker: Mutex<Breaker>,
    /// Anahtarın kendisi yerine bellekte tutulan izi üretir (süreç başına rastgele tohum).
    hasher: RandomState,
}

impl Translator {
    pub fn new(config: Arc<Config>, packs: Arc<PackManager>, engine: Arc<dyn OfflineEngine>, history: Arc<History>, plugins: Arc<PluginManager>, bus: Arc<EventBus>, http: Arc<dyn HttpClient>) -> Self {
        Self::with_host(Box::new(Modules { config, packs, history, plugins }), engine, bus, http)
    }

    fn with_host(host: Box<dyn Host>, engine: Arc<dyn OfflineEngine>, bus: Arc<EventBus>, http: Arc<dyn HttpClient>) -> Self {
        Self { host, engine, bus, http, cache: Mutex::default(), breaker: Mutex::default(), hasher: RandomState::new() }
    }

    /// Güncel ayarlar ve sağlayıcı+anahtar izi. Sağlayıcı ya da anahtar değiştiyse devre kesici sıfırlanır.
    fn settings(&self) -> (ConfigData, u64) {
        let mut breaker = self.breaker.lock().unwrap();
        // Kilit altında okunur: eski bir anlık görüntü yenisinin durumunu ezemez.
        let cfg = self.host.config();
        let settings = self.hasher.hash_one((&cfg.online_provider, api_key(&cfg)));
        if breaker.settings != settings {
            *breaker = Breaker { settings, ..Breaker::default() };
        }
        (cfg, settings)
    }

    /// req: POST /translate gövdesi. Dönüş: TranslationResult; "translation" olayı yayınlanır.
    pub fn translate(&self, req: &Value) -> Result<Value> {
        let text = js_trim(req.get("text").and_then(Value::as_str).unwrap_or(""));
        if text.is_empty() {
            return Err(AppError::new(400, "empty_text", "Çevrilecek metin boş"));
        }
        if text.encode_utf16().count() > MAX_CHARS {
            return Err(AppError::new(400, "too_long", format!("Metin çok uzun (en fazla {MAX_CHARS} karakter)")));
        }

        let (cfg, settings) = self.settings();
        let mode = match req.get("engine") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => cfg.engine.clone(),
            Some(Value::String(s)) if s.is_empty() => cfg.engine.clone(),
            Some(Value::Number(n)) if n.as_f64() == Some(0.0) => cfg.engine.clone(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        if !["auto", "online", "offline"].contains(&mode.as_str()) {
            return Err(AppError::bad_request(format!("Geçersiz motor: {mode}")));
        }
        let from = str_field(req, "from").unwrap_or("auto");
        let target = str_field(req, "to").unwrap_or(&cfg.target_language);
        let source = str_field(req, "source");

        let has_key = !api_key(&cfg).is_empty();
        if mode == "online" && !has_key {
            return Err(AppError::new(400, "no_api_key", format!("{} API anahtarı ayarlanmamış. Ayarlar bölümünden anahtarınızı girin ya da motoru Otomatik/Yerel yapın.", provider_name(&cfg))));
        }
        let key: CacheKey = (mode.clone(), settings, from.to_string(), target.to_string(), text.to_string());
        if let Some(cached) = self.cached(&key) {
            return Ok(self.finish(cached, true, source));
        }

        let started = Instant::now();
        let mut result = None;
        let mut online_error = None;
        // Anahtarsız auto, çevrimdışı mod gibidir: ağ yok, yedek sayılmaz, devre kesiciye dokunulmaz.
        let use_online = mode != "offline" && has_key;

        // Kilit yalnız bu ifade boyunca tutulur.
        let skipped = if mode == "auto" && use_online {
            let b = self.breaker.lock().unwrap();
            b.is_down().then(|| format!("Çevrimiçi servise kısa süre önce ulaşılamadı ({})", b.last_error.as_deref().unwrap_or("null")))
        } else {
            None
        };

        if skipped.is_some() {
            online_error = skipped;
        } else if use_online {
            match self.online(text, from, target, &cfg) {
                Ok(r) => {
                    result = Some(r);
                    let mut breaker = self.breaker.lock().unwrap();
                    // İstek sürerken ayar değiştiyse eski anahtarın sonucu yeni duruma yazılmaz.
                    if breaker.settings == settings {
                        *breaker = Breaker { settings, ..Breaker::default() };
                    }
                }
                Err(err) => {
                    eprintln!("[çevrimiçi] başarısız: {}", err.message);
                    let mut breaker = self.breaker.lock().unwrap();
                    let current = breaker.settings == settings;
                    if current {
                        breaker.last_error = Some(err.message.clone());
                    }
                    if mode == "online" {
                        return Err(public_error(err));
                    }
                    // Anahtar/erişim hataları beklemekle geçmez; devre kesici açılmaz.
                    if current && online::is_transient(&err.code) {
                        breaker.down_until = deadline(cfg.online_retry_after_seconds);
                    }
                    online_error = Some(err.message);
                }
            }
        }

        let mut result = match result {
            Some(r) => r,
            None => {
                let mut r = self.offline(text, from, target, &cfg).map_err(|err| {
                    match &online_error {
                        Some(reason) if err.code == "no_pack" => AppError::new(503, "unavailable", format!("Uygun çevrimdışı paket kurulu değil. {} Çevrimiçi çeviri de yapılamadı: {reason}", err.message)),
                        _ => err,
                    }
                })?;
                if let Some(reason) = &online_error {
                    r.insert("fallbackReason".into(), reason.as_str().into());
                }
                r
            }
        };

        result.insert("text".into(), text.into());
        result.insert("ms".into(), (started.elapsed().as_millis() as u64).into());
        // Çevrimiçi hata yüzünden üretilen yedek çeviriyi önbelleğe almayalım; sorun geçince daha iyisi alınsın.
        if online_error.is_none() {
            self.remember(key, result.clone());
        }
        Ok(self.finish(result, false, source))
    }

    /// {online, lastOnlineError, offlineEngineLoaded, offlineModelsInMemory}
    pub fn status(&self) -> Value {
        let (cfg, _) = self.settings();
        let (online, last_error) = {
            let b = self.breaker.lock().unwrap();
            (cfg.engine != "offline" && !api_key(&cfg).is_empty() && !b.is_down(), b.last_error.clone())
        };
        json!({
            "online": online,
            "lastOnlineError": last_error,
            "offlineEngineLoaded": self.engine.is_loaded(),
            "offlineModelsInMemory": self.engine.loaded_models(),
        })
    }

    /// Bulunan kayıt en yeni sıraya taşınır.
    fn cached(&self, key: &CacheKey) -> Option<Map<String, Value>> {
        let mut cache = self.cache.lock().unwrap();
        let index = cache.iter().position(|(k, _)| k == key)?;
        let entry = cache.remove(index)?;
        let value = entry.1.clone();
        cache.push_back(entry);
        Some(value)
    }

    fn remember(&self, key: CacheKey, value: Map<String, Value>) {
        let mut cache = self.cache.lock().unwrap();
        // Aynı anahtar eşzamanlı bir istekle eklenmiş olabilir.
        cache.retain(|(k, _)| *k != key);
        cache.push_back((key, value));
        if cache.len() > CACHE_SIZE {
            cache.pop_front();
        }
    }

    /// `source`: isteğin nereden geldiği (selection | ocr | manual | cli …); olaya ve geçmişe yansır.
    fn finish(&self, mut out: Map<String, Value>, cached: bool, source: Option<&str>) -> Value {
        out.insert("cached".into(), cached.into());
        if self.host.dictionary_enabled() {
            let field = |k: &str| out.get(k).and_then(Value::as_str).unwrap_or_default();
            let found = crate::dictionary::lookup(field("text"), field("from"), field("to"));
            out.insert("dictionary".into(), found);
        }
        if let Some(source) = source.filter(|s| is_valid_source(s)) {
            out.insert("source".into(), source.into());
        }
        let mut entry = Map::new();
        for field in ["text", "translation", "from", "to", "engine", "source"] {
            if let Some(v) = out.get(field) {
                entry.insert(field.into(), v.clone());
            }
        }
        self.host.add_history(Value::Object(entry));
        let out = Value::Object(out);
        self.bus.emit("translation", out.clone());
        out
    }

    /// Yalnız seçili sağlayıcının anahtarı doluyken çağrılır.
    fn online(&self, text: &str, from: &str, target: &str, cfg: &ConfigData) -> Result<Map<String, Value>> {
        let call = |to: &str| -> Result<OnlineResult> {
            let translate = if cfg.online_provider == "deepl" { deepl::translate } else { google_cloud::translate };
            translate(self.http.as_ref(), text, from, to, api_key(cfg), cfg.online_timeout_ms)
        };

        let mut r = call(target)?;
        // Metin zaten hedef dildeyse (ör. Türkçe seçildi) alternatif dile çevir.
        if from == "auto" && same_detected(&r.from, target) && cfg.alternate_language != target {
            r = call(&cfg.alternate_language)?;
        }
        let mut out = result_map(r.translation, &r.from, &r.to, r.provider);
        out.insert("engine".into(), "online".into());
        Ok(out)
    }

    fn offline(&self, text: &str, from: &str, target: &str, cfg: &ConfigData) -> Result<Map<String, Value>> {
        let sources = self.host.source_languages();
        if sources.is_empty() {
            return Err(AppError::new(503, "no_pack", "Hiç çevrimdışı dil paketi kurulu değil (ör. `translate-cli packs install en-tr`)."));
        }
        let src = if from == "auto" {
            let mut candidates: Vec<String> = Vec::new();
            for lang in sources.into_iter().chain([target.to_string(), cfg.alternate_language.clone()]) {
                if !candidates.contains(&lang) {
                    candidates.push(lang);
                }
            }
            detect_language(text, &candidates)
        } else {
            from.to_string()
        };
        let to = if src == target { cfg.alternate_language.as_str() } else { target };
        let finished = |translation: String, provider: &str| {
            let mut out = result_map(translation, &src, to, provider);
            out.insert("engine".into(), "offline".into());
            out
        };
        if src == to {
            return Ok(finished(text.to_string(), "none"));
        }

        let route = self
            .host
            .route(&src, to)
            .ok_or_else(|| AppError::new(503, "no_pack", format!("{src} → {to} için çevrimdışı paket yok.")))?;
        let mut out = finished(self.engine.translate(&route, text)?, "bergamot");
        if route.len() > 1 {
            out.insert("pivot".into(), "en".into());
        }
        Ok(out)
    }
}

/// DeepL Çince'yi yalnız "zh" bildirir; hedef zh-Hans/zh-Hant ise de aynı dil sayılır.
fn same_detected(detected: &str, target: &str) -> bool {
    detected == target || (detected == "zh" && target.starts_with("zh-"))
}

/// Alan sırası JS'teki sonuç nesnesiyle aynıdır.
fn result_map(translation: String, from: &str, to: &str, provider: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("translation".into(), translation.into());
    out.insert("from".into(), from.into());
    out.insert("to".into(), to.into());
    // Sözlük eklentisi açıksa `finish` doldurur; önbelleğe girmez.
    out.insert("dictionary".into(), Value::Array(Vec::new()));
    out.insert("provider".into(), provider.into());
    out
}

/// Boş olmayan metin alanı; yok, null ya da metin değilse None.
fn str_field<'a>(req: &'a Value, name: &str) -> Option<&'a str> {
    req.get(name).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Seçili sağlayıcının API anahtarı (yoksa boş).
fn api_key(cfg: &ConfigData) -> &str {
    if cfg.online_provider == "deepl" {
        &cfg.deepl_api_key
    } else {
        &cfg.google_api_key
    }
}

fn provider_name(cfg: &ConfigData) -> &'static str {
    if cfg.online_provider == "deepl" {
        "DeepL"
    } else {
        "Google Cloud"
    }
}

/// `online` modunda istemciye giden hata: iç kodlar `online_failed` olur.
fn public_error(err: AppError) -> AppError {
    match err.code.as_str() {
        online::NETWORK_ERROR => AppError::new(502, "online_failed", format!("Çevrimiçi çeviri başarısız: {}", err.message)),
        online::SERVER_ERROR => AppError::new(502, "online_failed", err.message),
        _ => err,
    }
}

fn deadline(seconds: u64) -> Option<Instant> {
    const YEAR: u64 = 365 * 24 * 3600;
    Instant::now().checked_add(Duration::from_secs(seconds.min(YEAR)))
}

/// String.prototype.trim ile aynı küme: Rust'tan farkı U+FEFF dahil, U+0085 hariç.
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}'))
}

fn is_valid_source(source: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9-]{0,19}$").expect("sabit regex")).is_match(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{events::Event, online::fake::FakeHttp, packs::pair_id};
    use std::{
        collections::BTreeMap,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
    };

    #[derive(Clone)]
    struct FakeHost {
        config: Arc<Mutex<ConfigData>>,
        packs: Arc<Mutex<Vec<(&'static str, &'static str)>>>,
        history: Arc<Mutex<Vec<Value>>>,
        dictionary: Arc<AtomicBool>,
    }
    fn pack(from: &str, to: &str) -> Pack {
        Pack {
            id: pair_id(from, to),
            from: from.into(),
            to: to.into(),
            version: "1.0".into(),
            source: "custom".into(),
            dir: Default::default(),
            files: BTreeMap::new(),
            config: Map::new(),
        }
    }
    impl Host for FakeHost {
        fn dictionary_enabled(&self) -> bool {
            self.dictionary.load(Ordering::SeqCst)
        }
        fn config(&self) -> ConfigData {
            self.config.lock().unwrap().clone()
        }
        fn source_languages(&self) -> Vec<String> {
            self.packs.lock().unwrap().iter().map(|p| p.0.to_string()).collect()
        }
        fn route(&self, from: &str, to: &str) -> Option<Vec<Pack>> {
            let packs = self.packs.lock().unwrap();
            let get = |a: &str, b: &str| packs.iter().find(|p| p.0 == a && p.1 == b).map(|p| pack(p.0, p.1));
            match get(from, to) {
                Some(p) => Some(vec![p]),
                None => Some(vec![get(from, "en")?, get("en", to)?]),
            }
        }
        fn add_history(&self, entry: Value) {
            self.history.lock().unwrap().push(entry);
        }
    }

    #[derive(Default)]
    struct FakeEngine {
        routes: Mutex<Vec<Vec<String>>>,
        fail: AtomicBool,
    }
    impl OfflineEngine for FakeEngine {
        fn translate(&self, route: &[Pack], text: &str) -> Result<String> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(AppError::new(500, "engine_failed", "motor çöktü"));
            }
            self.routes.lock().unwrap().push(route.iter().map(|p| p.id.clone()).collect());
            Ok(format!("[offline] {text}"))
        }
        fn is_loaded(&self) -> bool {
            false
        }
        fn loaded_models(&self) -> Vec<String> {
            Vec::new()
        }
    }

    struct Setup {
        t: Translator,
        host: FakeHost,
        engine: Arc<FakeEngine>,
        http: Arc<FakeHttp>,
        events: mpsc::Receiver<Event>,
    }
    impl Setup {
        fn run(&self, req: Value) -> Value {
            self.t.translate(&req).unwrap()
        }
        fn fail(&self, req: Value) -> AppError {
            self.t.translate(&req).unwrap_err()
        }
        fn set(&self, f: impl FnOnce(&mut ConfigData)) {
            f(&mut self.host.config.lock().unwrap())
        }
    }

    fn setup(http: FakeHttp) -> Setup {
        let config = ConfigData {
            port: 0,
            target_language: "tr".into(),
            alternate_language: "en".into(),
            engine: "auto".into(),
            online_provider: "google".into(),
            deepl_api_key: String::new(),
            google_api_key: "g-anahtar".into(),
            online_timeout_ms: 3500,
            online_retry_after_seconds: 30,
            offline_idle_unload_seconds: 60,
            history_limit: 100,
            popup_command: String::new(),
        };
        let host = FakeHost {
            dictionary: Arc::default(),
            config: Arc::new(Mutex::new(config)),
            packs: Arc::new(Mutex::new(vec![("en", "tr")])),
            history: Arc::default(),
        };
        let engine = Arc::new(FakeEngine::default());
        let http = Arc::new(http);
        let bus = Arc::new(EventBus::default());
        let events = bus.subscribe();
        let t = Translator::with_host(Box::new(host.clone()), engine.clone(), bus, http.clone());
        Setup { t, host, engine, http, events }
    }

    fn google_body(src: &str, trans: &str) -> String {
        json!({"data": {"translations": [{"translatedText": trans, "detectedSourceLanguage": src}]}}).to_string()
    }
    fn google_ok(src: &str, trans: &str) -> FakeHttp {
        let body = google_body(src, trans);
        FakeHttp::new(move |_| Ok((200, body.clone())))
    }
    fn offline_net() -> FakeHttp {
        FakeHttp::new(|_| Err("fetch failed".into()))
    }
    fn keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    #[test]
    fn dictionary_follows_the_plugin_even_for_cached_results() {
        let s = setup(FakeHttp::reply(200, json!({})));
        s.set(|c| c.engine = "offline".into());
        let ask = || s.run(json!({ "text": "book", "from": "en", "to": "tr" }));
        assert_eq!(ask()["dictionary"], json!([]));
        s.host.dictionary.store(true, Ordering::SeqCst);
        let r = ask();
        assert_eq!((&r["cached"], &r["dictionary"][0]["terms"][0]["word"]), (&json!(true), &json!("kitap")));
        s.host.dictionary.store(false, Ordering::SeqCst);
        assert_eq!(ask()["dictionary"], json!([]));
    }

    #[test]
    fn cevrimici_basariliysa_yerel_motor_kullanilmaz() {
        let s = setup(google_ok("en", "Merhaba dünya"));
        let r = s.run(json!({"text": "  Hello world \n", "from": null, "to": null, "engine": null, "source": "manual"}));
        assert_eq!(r["translation"], "Merhaba dünya");
        assert_eq!(r["text"], "Hello world");
        assert_eq!(r["engine"], "online");
        assert_eq!(keys(&r), ["translation", "from", "to", "dictionary", "provider", "engine", "text", "ms", "cached", "source"]);
        assert!(s.engine.routes.lock().unwrap().is_empty());
        assert_eq!(s.events.try_recv().unwrap(), ("translation".to_string(), r));
        assert_eq!(
            s.host.history.lock().unwrap()[0].to_string(),
            r#"{"text":"Hello world","translation":"Merhaba dünya","from":"en","to":"tr","engine":"online","source":"manual"}"#
        );
    }

    #[test]
    fn girdi_dogrulamasi() {
        let s = setup(google_ok("en", "x"));
        for req in [json!({}), json!({"text": " \u{feff} "}), json!({"text": 5}), json!("metin")] {
            let e = s.fail(req);
            assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (400, "empty_text", "Çevrilecek metin boş"));
        }
        // UTF-16 birimi: emoji iki sayılır.
        s.run(json!({"text": "😀".repeat(10000)}));
        let e = s.fail(json!({"text": format!("{}a", "😀".repeat(10000))}));
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (400, "too_long", "Metin çok uzun (en fazla 20000 karakter)"));
        let e = s.fail(json!({"text": "a", "engine": "fast"}));
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (400, "bad_request", "Geçersiz motor: fast"));
        assert_eq!(s.http.count(), 1);
    }

    #[test]
    fn gecersiz_source_yansimaz() {
        let s = setup(google_ok("en", "x"));
        for source in [json!("Manual"), json!("a b"), json!("a".repeat(21)), json!(3), json!("")] {
            let r = s.run(json!({"text": "a", "source": source}));
            assert!(r.get("source").is_none());
        }
        assert!(s.host.history.lock().unwrap().iter().all(|e| e.get("source").is_none()));
    }

    #[test]
    fn ag_hatasinda_yerele_duser_ve_devre_kesici_calisir() {
        let s = setup(offline_net());
        let r = s.run(json!({"text": "Hello world"}));
        assert_eq!(r["engine"], "offline");
        assert_eq!(r["translation"], "[offline] Hello world");
        assert_eq!(r["fallbackReason"], "fetch failed");
        assert_eq!(keys(&r), ["translation", "from", "to", "dictionary", "provider", "engine", "fallbackReason", "text", "ms", "cached"]);
        assert_eq!(r["dictionary"], json!([]));
        let r = s.run(json!({"text": "Second text"}));
        assert_eq!(r["fallbackReason"], "Çevrimiçi servise kısa süre önce ulaşılamadı (fetch failed)");
        assert_eq!(s.http.count(), 1, "devre kesici ikinci istekte ağı denememeli");
        assert_eq!(*s.engine.routes.lock().unwrap(), [["en-tr"], ["en-tr"]]);
        assert_eq!(
            s.t.status().to_string(),
            r#"{"online":false,"lastOnlineError":"fetch failed","offlineEngineLoaded":false,"offlineModelsInMemory":[]}"#
        );
        // Yedek sonuç önbelleğe alınmaz.
        assert_eq!(s.run(json!({"text": "Hello world"}))["cached"], false);
        // online modu devre kesiciyi dinlemez.
        let e = s.fail(json!({"text": "Hello", "engine": "online"}));
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (502, "online_failed", "Çevrimiçi çeviri başarısız: fetch failed"));
        assert_eq!(s.http.count(), 2);
    }

    #[test]
    fn devre_kesici_suresi_dolunca_yeniden_denenir() {
        let first = AtomicBool::new(true);
        let s = setup(FakeHttp::new(move |_| {
            if first.swap(false, Ordering::SeqCst) {
                Err("fetch failed".into())
            } else {
                Ok((200, google_body("en", "Selam")))
            }
        }));
        s.set(|c| c.online_retry_after_seconds = 0);
        assert_eq!(s.run(json!({"text": "Hi"}))["engine"], "offline");
        assert_eq!(s.run(json!({"text": "Hi"}))["engine"], "online");
        assert_eq!(s.t.status()["online"], true);
        assert_eq!(s.t.status()["lastOnlineError"], Value::Null);
    }

    #[test]
    fn online_modda_uygulama_hatasi_aynen_doner() {
        let s = setup(FakeHttp::reply(429, json!({})));
        let e = s.fail(json!({"text": "Hello", "engine": "online"}));
        assert_eq!((e.status, e.code.as_str()), (502, "rate_limited"));
        // online modundaki hata devre kesiciyi açmaz ama son hata kaydedilir.
        assert_eq!(s.t.status()["online"], true);
        assert_eq!(s.t.status()["lastOnlineError"], "Google Cloud çeviri isteği başarısız (HTTP 429)");
    }

    #[test]
    fn hedef_dildeki_metin_alternatif_dile_cevrilir() {
        let s = setup(FakeHttp::new(|c| {
            let trans = if c.body.contains(r#""target":"en""#) { "Hello" } else { "Merhaba" };
            Ok((200, google_body("tr", trans)))
        }));
        let r = s.run(json!({"text": "Merhaba"}));
        assert_eq!(r["translation"], "Hello");
        assert_eq!(r["to"], "en");
        let calls = s.http.calls.lock().unwrap();
        assert!(calls[0].body.contains(r#""target":"tr""#) && calls[1].body.contains(r#""target":"en""#));
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn kaynak_dil_verilmisse_alternatife_gecilmez() {
        let s = setup(google_ok("tr", "Merhaba"));
        assert_eq!(s.run(json!({"text": "Merhaba", "from": "tr"}))["to"], "tr");
        assert_eq!(s.http.count(), 1);
    }

    fn both_providers() -> FakeHttp {
        FakeHttp::new(|c| {
            Ok((200, if c.url.contains("deepl") {
                json!({"translations": [{"text": "D", "detected_source_language": "EN"}]}).to_string()
            } else {
                google_body("en", "G")
            }))
        })
    }

    #[test]
    fn anahtarsiz_auto_dogrudan_cevrimdisi() {
        let s = setup(both_providers());
        // Öteki sağlayıcının anahtarı kullanılmaz.
        s.set(|c| {
            c.google_api_key.clear();
            c.deepl_api_key = "k:fx".into();
        });
        let r = s.run(json!({"text": "Hello"}));
        assert_eq!((r["engine"].clone(), r.get("fallbackReason")), (json!("offline"), None));
        assert_eq!(s.run(json!({"text": "Hello"}))["cached"], true);
        assert_eq!(s.t.status()["online"], false);
        assert_eq!(s.t.status()["lastOnlineError"], Value::Null);
        s.host.packs.lock().unwrap().clear();
        let e = s.fail(json!({"text": "Other"}));
        assert_eq!((e.status, e.code.as_str()), (503, "no_pack"));
        assert!(!e.message.contains("İnternet"));
        assert_eq!(s.http.count(), 0);
    }

    #[test]
    fn anahtarsiz_online_modu_ayara_yonlendirir() {
        let s = setup(both_providers());
        s.set(|c| c.google_api_key.clear());
        for (provider, name) in [("google", "Google Cloud"), ("deepl", "DeepL")] {
            s.set(|c| c.online_provider = provider.into());
            let e = s.fail(json!({"text": "Hello", "engine": "online"}));
            assert_eq!((e.status, e.code.as_str()), (400, "no_api_key"));
            assert_eq!(e.message, format!("{name} API anahtarı ayarlanmamış. Ayarlar bölümünden anahtarınızı girin ya da motoru Otomatik/Yerel yapın."));
        }
        assert_eq!(s.http.count(), 0);
        assert!(s.events.try_recv().is_err());
    }

    #[test]
    fn saglayici_ve_anahtar_degisimi_onbellege_aninda_yansir() {
        let s = setup(both_providers());
        s.set(|c| c.google_api_key.clear());
        assert_eq!(s.run(json!({"text": "a"}))["engine"], "offline");
        s.set(|c| c.google_api_key = "g".into());
        assert_eq!(s.run(json!({"text": "a"}))["provider"], "google");
        assert_eq!(s.t.status()["online"], true);
        s.set(|c| {
            c.online_provider = "deepl".into();
            c.deepl_api_key = "k:fx".into();
        });
        let r = s.run(json!({"text": "a"}));
        assert_eq!((r["provider"].clone(), r["cached"].clone()), (json!("deepl"), json!(false)));
        s.set(|c| c.deepl_api_key = "k2:fx".into());
        assert_eq!(s.run(json!({"text": "a"}))["cached"], false);
        s.set(|c| c.deepl_api_key.clear());
        assert_eq!(s.run(json!({"text": "a"}))["engine"], "offline");
        s.set(|c| c.engine = "offline".into());
        s.set(|c| c.deepl_api_key = "k:fx".into());
        assert_eq!(s.t.status()["online"], false, "çevrimdışı motorda çevrimiçi sayılmaz");
        assert_eq!(s.http.count(), 3);
    }

    #[test]
    fn saglayici_ve_anahtar_degisimi_devre_kesiciyi_sifirlar() {
        let s = setup(offline_net());
        for change in [
            (|c: &mut ConfigData| c.google_api_key = "yeni".into()) as fn(&mut ConfigData),
            |c| {
                c.online_provider = "deepl".into();
                c.deepl_api_key = "k".into();
            },
        ] {
            s.run(json!({"text": "a"}));
            assert_eq!(s.t.status()["online"], false);
            s.set(change);
            assert_eq!(s.t.status()["online"], true);
            assert_eq!(s.t.status()["lastOnlineError"], Value::Null);
        }
        let calls = s.http.count();
        assert_eq!(s.run(json!({"text": "a"}))["fallbackReason"], "fetch failed");
        assert_eq!(s.http.count(), calls + 1);
    }

    #[test]
    fn istek_surerken_degisen_anahtar_eski_hatayi_almaz() {
        let (started_tx, started) = mpsc::channel();
        let (release, release_rx) = mpsc::channel::<()>();
        let gate = Mutex::new((started_tx, release_rx));
        let s = setup(FakeHttp::new(move |_| {
            let gate = gate.lock().unwrap();
            gate.0.send(()).unwrap();
            gate.1.recv().unwrap();
            Err("fetch failed".into())
        }));
        std::thread::scope(|scope| {
            let request = scope.spawn(|| s.t.translate(&json!({"text": "a"})).unwrap());
            started.recv().unwrap();
            s.host.config.lock().unwrap().google_api_key = "yeni".into();
            assert_eq!(s.t.status()["online"], true);
            release.send(()).unwrap();
            request.join().unwrap();
        });
        assert_eq!(s.t.status()["online"], true);
        assert_eq!(s.t.status()["lastOnlineError"], Value::Null);
    }

    #[test]
    fn devre_kesici_yalniz_gecici_hatalarda_acilir() {
        for (status, opens) in [(429, true), (500, true), (503, true), (403, false), (400, false), (404, false)] {
            let s = setup(FakeHttp::reply(status, json!({})));
            let r = s.run(json!({"text": "a"}));
            assert_eq!(r["engine"], "offline");
            assert!(r["fallbackReason"].is_string(), "{status}");
            assert_eq!(s.t.status()["online"], !opens, "{status}");
            assert_eq!(s.run(json!({"text": "a"}))["cached"], false);
            assert_eq!(s.http.count(), if opens { 1 } else { 2 }, "{status}");
        }
        for (status, body, opens) in [(400, json!({"error": {"errors": [{"reason": "keyInvalid"}]}}), false), (403, json!({"error": {"errors": [{"reason": "dailyLimitExceeded"}]}}), true)] {
            let s = setup(FakeHttp::reply(status, body));
            s.run(json!({"text": "a"}));
            assert_eq!(s.t.status()["online"], !opens);
        }
        // DeepL geçersiz anahtar
        let s = setup(FakeHttp::reply(403, json!({})));
        s.set(|c| {
            c.online_provider = "deepl".into();
            c.deepl_api_key = "k".into();
        });
        assert_eq!(s.run(json!({"text": "a"}))["fallbackReason"], "DeepL isteği başarısız (HTTP 403)");
        assert_eq!(s.t.status()["online"], true);
        let e = s.fail(json!({"text": "a", "engine": "online"}));
        assert_eq!((e.status, e.code.as_str()), (502, "invalid_api_key"));
    }

    #[test]
    fn online_modda_sunucu_hatasi_online_failed_olur() {
        let s = setup(FakeHttp::reply(503, json!({})));
        let e = s.fail(json!({"text": "a", "engine": "online"}));
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (502, "online_failed", "Google Cloud çeviri isteği başarısız (HTTP 503)"));
    }

    #[test]
    fn onbellek_lru() {
        let s = setup(google_ok("en", "x"));
        let first = s.run(json!({"text": "t0", "source": "cli"}));
        for i in 1..CACHE_SIZE {
            s.run(json!({"text": format!("t{i}")}));
        }
        let hit = s.run(json!({"text": "t0", "source": "ocr"}));
        assert_eq!((hit["cached"].clone(), hit["source"].clone(), hit["ms"].clone()), (json!(true), json!("ocr"), first["ms"].clone()));
        assert!(s.run(json!({"text": "t0"})).get("source").is_none());
        assert_eq!(s.http.count(), CACHE_SIZE);
        assert_eq!(s.host.history.lock().unwrap().len(), CACHE_SIZE + 2);
        s.run(json!({"text": "yeni"})); // en eski (t1) atılır
        assert_eq!(s.run(json!({"text": "t0"}))["cached"], true);
        assert_eq!(s.run(json!({"text": "t1"}))["cached"], false);
        // Hedef ve motor anahtarın parçasıdır.
        assert_eq!(s.run(json!({"text": "t0", "to": "de"}))["cached"], false);
        assert_eq!(s.run(json!({"text": "t0", "engine": "online"}))["cached"], false);
    }

    #[test]
    fn cevrimdisi_mod() {
        let s = setup(offline_net());
        s.set(|c| c.engine = "offline".into());
        let e = s.fail(json!({"text": "Merhaba dünya, nasılsın?"}));
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (503, "no_pack", "tr → en için çevrimdışı paket yok."));

        let r = s.run(json!({"text": "Hello"}));
        assert_eq!(keys(&r), ["translation", "from", "to", "dictionary", "provider", "engine", "text", "ms", "cached"]);
        assert_eq!(r["provider"], "bergamot");
        assert_eq!(s.run(json!({"text": "Hello"}))["cached"], true);

        // Kaynak ve hedef (alternatif) aynıysa metin olduğu gibi döner.
        let r = s.run(json!({"text": "Hello", "from": "en", "to": "en"}));
        assert_eq!((r["provider"].clone(), r["translation"].clone()), (json!("none"), json!("Hello")));

        s.host.packs.lock().unwrap().push(("de", "en"));
        let r = s.run(json!({"text": "Hallo", "from": "de"}));
        assert_eq!(r["pivot"], "en");
        assert_eq!(keys(&r), ["translation", "from", "to", "dictionary", "provider", "engine", "pivot", "text", "ms", "cached"]);

        s.host.packs.lock().unwrap().clear();
        let e = s.fail(json!({"text": "Other"}));
        assert_eq!(e.message, "Hiç çevrimdışı dil paketi kurulu değil (ör. `translate-cli packs install en-tr`).");
        assert_eq!(s.http.count(), 0);
    }

    #[test]
    fn ag_hatasi_ve_paket_yoksa_unavailable() {
        let s = setup(offline_net());
        s.engine.fail.store(true, Ordering::SeqCst);
        assert_eq!(s.fail(json!({"text": "Hello"})).code, "engine_failed");
        s.host.packs.lock().unwrap().clear();
        let e = s.fail(json!({"text": "Hello"}));
        assert_eq!((e.status, e.code.as_str()), (503, "unavailable"));
        assert_eq!(
            e.message,
            "Uygun çevrimdışı paket kurulu değil. Hiç çevrimdışı dil paketi kurulu değil (ör. `translate-cli packs install en-tr`). Çevrimiçi çeviri de yapılamadı: Çevrimiçi servise kısa süre önce ulaşılamadı (fetch failed)"
        );
        assert!(s.events.try_recv().is_err());
    }

    #[test]
    fn deepl_cince_hedefle_eslesir() {
        assert!(same_detected("zh", "zh-Hans") && same_detected("tr", "tr"));
        assert!(!same_detected("zh-Hans", "zh-Hant") && !same_detected("en", "zh-Hans"));
    }
}
