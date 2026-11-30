//! Karşılığı: daemon/src/translator.js
//!
//! Motor seçimi:
//!   auto    → çevrimiçi sağlayıcı (Google/DeepL); ağ yoksa ya da hata olursa yerel model
//!   online  → yalnız çevrimiçi
//!   offline → yalnız yerel model (internet hiç kullanılmaz)
use crate::{
    config::{Config, ConfigData},
    detect::detect_language,
    engine::OfflineEngine,
    error::{AppError, Result},
    events::EventBus,
    history::History,
    http::HttpClient,
    online::{deepl, google, OnlineResult},
    packs::{Pack, PackManager},
    plugins::PluginManager,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

const MAX_CHARS: usize = 20000;
const CACHE_SIZE: usize = 200;

/// Translator'ın diğer modüllerden ihtiyaç duyduğu her şey; testlerde sahtesi verilir.
trait Host: Send + Sync {
    fn config(&self) -> ConfigData;
    fn dictionary_enabled(&self) -> bool;
    fn source_languages(&self) -> Vec<String>;
    fn route(&self, from: &str, to: &str) -> Option<Vec<Pack>>;
    fn add_history(&self, entry: Value);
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
    fn dictionary_enabled(&self) -> bool {
        self.plugins.is_enabled("dictionary")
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
}

/// mode, onlineProvider, from, target, dictionary, text
type CacheKey = (String, String, String, String, bool, String);

/// Devre kesici.
#[derive(Default)]
struct Breaker {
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
}

impl Translator {
    pub fn new(config: Arc<Config>, packs: Arc<PackManager>, engine: Arc<dyn OfflineEngine>, history: Arc<History>, plugins: Arc<PluginManager>, bus: Arc<EventBus>, http: Arc<dyn HttpClient>) -> Self {
        Self::with_host(Box::new(Modules { config, packs, history, plugins }), engine, bus, http)
    }

    fn with_host(host: Box<dyn Host>, engine: Arc<dyn OfflineEngine>, bus: Arc<EventBus>, http: Arc<dyn HttpClient>) -> Self {
        Self { host, engine, bus, http, cache: Mutex::default(), breaker: Mutex::default() }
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

        let cfg = self.host.config();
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

        let dictionary = self.host.dictionary_enabled() && is_single_word(text);
        let key: CacheKey = (mode.clone(), cfg.online_provider.clone(), from.to_string(), target.to_string(), dictionary, text.to_string());
        if let Some(cached) = self.cached(&key) {
            return Ok(self.finish(cached, true, source));
        }

        let started = Instant::now();
        let mut result = None;
        let mut online_error = None;

        // Kilit yalnız bu ifade boyunca tutulur.
        let skipped = if mode == "auto" {
            let b = self.breaker.lock().unwrap();
            b.is_down().then(|| format!("Çevrimiçi servise kısa süre önce ulaşılamadı ({})", b.last_error.as_deref().unwrap_or("null")))
        } else {
            None
        };

        if skipped.is_some() {
            online_error = skipped;
        } else if mode != "offline" {
            match self.online(text, from, target, &cfg, dictionary) {
                Ok(r) => {
                    result = Some(r);
                    *self.breaker.lock().unwrap() = Breaker::default();
                }
                Err(err) => {
                    eprintln!("[çevrimiçi] başarısız, yerel modele geçiliyor: {}", err.message);
                    let mut breaker = self.breaker.lock().unwrap();
                    breaker.last_error = Some(err.message.clone());
                    if mode == "online" {
                        return Err(if err.code == google::NETWORK_ERROR {
                            AppError::new(502, "online_failed", format!("Çevrimiçi çeviri başarısız: {}", err.message))
                        } else {
                            err
                        });
                    }
                    breaker.down_until = deadline(cfg.online_retry_after_seconds);
                    online_error = Some(err.message);
                }
            }
        }

        let mut result = match result {
            Some(r) => r,
            None => {
                let mut r = self.offline(text, from, target, &cfg).map_err(|err| {
                    if online_error.is_some() && err.code == "no_pack" {
                        AppError::new(503, "unavailable", format!("İnternet yok ve uygun çevrimdışı paket kurulu değil. {}", err.message))
                    } else {
                        err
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
        // İnternet kesikken üretilen yedek çeviriyi önbelleğe almayalım; bağlantı gelince daha iyisi alınsın.
        if online_error.is_none() {
            self.remember(key, result.clone());
        }
        Ok(self.finish(result, false, source))
    }

    /// {online, lastOnlineError, offlineEngineLoaded, offlineModelsInMemory}
    pub fn status(&self) -> Value {
        let (online, last_error) = {
            let b = self.breaker.lock().unwrap();
            (!b.is_down(), b.last_error.clone())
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

    fn online(&self, text: &str, from: &str, target: &str, cfg: &ConfigData, dictionary: bool) -> Result<Map<String, Value>> {
        let use_deepl = cfg.online_provider == "deepl" && !cfg.deepl_api_key.is_empty();
        let call = |to: &str| -> Result<OnlineResult> {
            if use_deepl {
                deepl::translate(self.http.as_ref(), text, from, to, &cfg.deepl_api_key, cfg.online_timeout_ms)
            } else {
                google::translate(self.http.as_ref(), text, from, to, dictionary, cfg.online_timeout_ms)
            }
        };

        let mut r = call(target)?;
        // Metin zaten hedef dildeyse (ör. Türkçe seçildi) alternatif dile çevir.
        if from == "auto" && r.from == target && cfg.alternate_language != target {
            r = call(&cfg.alternate_language)?;
        }
        let mut out = result_map(r.translation, &r.from, &r.to, r.dictionary, r.provider);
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
        // Sözlük modu çevrimdışında yok; düz çeviri döner.
        let finished = |translation: String, provider: &str| {
            let mut out = result_map(translation, &src, to, Vec::new(), provider);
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

/// Alan sırası JS'teki sonuç nesnesiyle aynıdır.
fn result_map(translation: String, from: &str, to: &str, dictionary: Vec<Value>, provider: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("translation".into(), translation.into());
    out.insert("from".into(), from.into());
    out.insert("to".into(), to.into());
    out.insert("dictionary".into(), dictionary.into());
    out.insert("provider".into(), provider.into());
    out
}

/// Boş olmayan metin alanı; yok, null ya da metin değilse None.
fn str_field<'a>(req: &'a Value, name: &str) -> Option<&'a str> {
    req.get(name).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn deadline(seconds: u64) -> Option<Instant> {
    const YEAR: u64 = 365 * 24 * 3600;
    Instant::now().checked_add(Duration::from_secs(seconds.min(YEAR)))
}

/// String.prototype.trim ile aynı küme: Rust'tan farkı U+FEFF dahil, U+0085 hariç.
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}'))
}

/// Sözlük modu yalnız tek kelimede (tireli/kesme işaretli kelimeler dahil) devreye girer.
fn is_single_word(trimmed: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{L}\p{M}][\p{L}\p{M}'’-]{0,39}$").expect("sabit regex")).is_match(trimmed)
}

fn is_valid_source(source: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9-]{0,19}$").expect("sabit regex")).is_match(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{events::Event, online::google::tests::FakeHttp, packs::pair_id};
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
        dictionary: Arc<AtomicBool>,
        packs: Arc<Mutex<Vec<(&'static str, &'static str)>>>,
        history: Arc<Mutex<Vec<Value>>>,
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
        fn config(&self) -> ConfigData {
            self.config.lock().unwrap().clone()
        }
        fn dictionary_enabled(&self) -> bool {
            self.dictionary.load(Ordering::SeqCst)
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
            online_timeout_ms: 3500,
            online_retry_after_seconds: 30,
            offline_idle_unload_seconds: 60,
            history_limit: 100,
            popup_command: String::new(),
        };
        let host = FakeHost {
            config: Arc::new(Mutex::new(config)),
            dictionary: Arc::default(),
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

    fn google_ok(src: &str, trans: &str) -> FakeHttp {
        FakeHttp::reply(200, json!({"sentences": [{"trans": trans}], "src": src}))
    }
    fn offline_net() -> FakeHttp {
        FakeHttp::new(|_| Err("fetch failed".into()))
    }
    fn keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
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
                Ok((200, json!({"sentences": [{"trans": "Selam"}], "src": "en"}).to_string()))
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
        assert_eq!(s.t.status()["lastOnlineError"], "Google çeviri isteği başarısız (HTTP 429)");
    }

    #[test]
    fn hedef_dildeki_metin_alternatif_dile_cevrilir() {
        let s = setup(FakeHttp::new(|c| {
            let trans = if c.url.contains("tl=en") { "Hello" } else { "Merhaba" };
            Ok((200, json!({"sentences": [{"trans": trans}], "src": "tr"}).to_string()))
        }));
        let r = s.run(json!({"text": "Merhaba"}));
        assert_eq!(r["translation"], "Hello");
        assert_eq!(r["to"], "en");
        let calls = s.http.calls.lock().unwrap();
        assert!(calls[0].url.contains("tl=tr") && calls[1].url.contains("tl=en"));
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn kaynak_dil_verilmisse_alternatife_gecilmez() {
        let s = setup(google_ok("tr", "Merhaba"));
        assert_eq!(s.run(json!({"text": "Merhaba", "from": "tr"}))["to"], "tr");
        assert_eq!(s.http.count(), 1);
    }

    #[test]
    fn deepl_yalniz_anahtar_varsa_secilir() {
        let s = setup(FakeHttp::new(|c| {
            Ok((200, if c.url.contains("deepl") {
                json!({"translations": [{"text": "D", "detected_source_language": "EN"}]})
            } else {
                json!({"sentences": [{"trans": "G"}], "src": "en"})
            }
            .to_string()))
        }));
        s.set(|c| c.online_provider = "deepl".into());
        assert_eq!(s.run(json!({"text": "a"}))["provider"], "google");
        s.set(|c| c.deepl_api_key = "k:fx".into());
        assert_eq!(s.run(json!({"text": "b"}))["provider"], "deepl");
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
    fn sozluk_yalniz_eklenti_acik_ve_tek_kelimede() {
        let s = setup(google_ok("en", "x"));
        s.run(json!({"text": "bank"}));
        s.host.dictionary.store(true, Ordering::SeqCst);
        s.run(json!({"text": "bank"}));
        s.run(json!({"text": "two words"}));
        let urls: Vec<bool> = s.http.calls.lock().unwrap().iter().map(|c| c.url.contains("dt=bd")).collect();
        assert_eq!(urls, [false, true, false]);
        assert!(is_single_word("Türkiye'nin") && is_single_word("e-mail") && is_single_word(&"a".repeat(40)));
        assert!(!is_single_word("a1") && !is_single_word("-a") && !is_single_word(&"a".repeat(41)));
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
    fn ag_yok_ve_paket_yoksa_unavailable() {
        let s = setup(offline_net());
        s.engine.fail.store(true, Ordering::SeqCst);
        assert_eq!(s.fail(json!({"text": "Hello"})).code, "engine_failed");
        s.host.packs.lock().unwrap().clear();
        let e = s.fail(json!({"text": "Hello"}));
        assert_eq!((e.status, e.code.as_str()), (503, "unavailable"));
        assert_eq!(
            e.message,
            "İnternet yok ve uygun çevrimdışı paket kurulu değil. Hiç çevrimdışı dil paketi kurulu değil (ör. `translate-cli packs install en-tr`)."
        );
        assert!(s.events.try_recv().is_err());
    }
}
