//! Eski Node karşılığı (git b324596): daemon/src/config.js
use crate::{
    error::{AppError, Result},
    events::EventBus,
    jsonfile::read_json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::{
    fs, io,
    io::Write as _,
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

pub const DEFAULT_PORT: u16 = 47321;
/// config.json API anahtarı taşır: yalnız sahibi okuyup yazabilir.
const FILE_MODE: u32 = 0o600;

const ENGINES: &[&str] = &["auto", "online", "offline"];
const ONLINE_PROVIDERS: &[&str] = &["google", "deepl"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigData {
    pub port: u16,
    pub target_language: String,
    pub alternate_language: String,
    pub engine: String,
    pub online_provider: String,
    pub deepl_api_key: String,
    pub google_api_key: String,
    pub online_timeout_ms: u64,
    pub online_retry_after_seconds: u64,
    pub offline_idle_unload_seconds: u64,
    pub history_limit: usize,
    pub popup_command: String,
}

fn default_config_data() -> ConfigData {
    ConfigData {
        port: DEFAULT_PORT,
        target_language: "tr".into(),
        alternate_language: "en".into(),
        engine: "auto".into(),
        online_provider: "google".into(),
        deepl_api_key: String::new(),
        google_api_key: String::new(),
        online_timeout_ms: 3500,
        online_retry_after_seconds: 30,
        offline_idle_unload_seconds: 60,
        history_limit: 100,
        popup_command: String::new(),
    }
}

fn config_error(message: impl Into<String>) -> AppError {
    AppError::new(400, "error", message)
}

/// `/^[a-z]{2,3}(-[A-Za-z]{2,4})?$/`
fn is_valid_lang(s: &str) -> bool {
    let mut parts = s.split('-');
    let Some(base) = parts.next() else {
        return false;
    };
    if !(2..=3).contains(&base.len()) || !base.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(sub) => {
            parts.next().is_none()
                && (2..=4).contains(&sub.len())
                && sub.bytes().all(|b| b.is_ascii_alphabetic())
        }
    }
}

fn parse_non_negative_number(key: &str, num: &Number) -> Result<f64> {
    let val = num
        .as_f64()
        .ok_or_else(|| config_error(format!("{key} negatif olmayan bir sayı olmalı")))?;
    if !val.is_finite() || val < 0.0 {
        return Err(config_error(format!("{key} negatif olmayan bir sayı olmalı")));
    }
    Ok(val)
}

fn parse_non_negative_u64(key: &str, num: &Number) -> Result<u64> {
    if let Some(u) = num.as_u64() {
        return Ok(u);
    }
    let val = parse_non_negative_number(key, num)?;
    Ok(val.floor() as u64)
}

fn parse_non_negative_usize(key: &str, num: &Number) -> Result<usize> {
    if let Some(u) = num.as_u64() {
        return Ok(usize::try_from(u).unwrap_or(usize::MAX));
    }
    let val = parse_non_negative_number(key, num)?;
    Ok(val.floor() as usize)
}

fn parse_port(num: &Number) -> Result<u16> {
    if let Some(u) = num.as_u64() {
        if (1024..=65535).contains(&u) {
            return Ok(u as u16);
        }
        return Err(config_error("port 1024-65535 arasında bir tam sayı olmalı"));
    }
    let val = parse_non_negative_number("port", num)?;
    if val.fract() != 0.0 || !(1024.0..=65535.0).contains(&val) {
        return Err(config_error("port 1024-65535 arasında bir tam sayı olmalı"));
    }
    Ok(val as u16)
}

#[derive(Debug, Default)]
struct CleanPatch {
    port: Option<u16>,
    target_language: Option<String>,
    alternate_language: Option<String>,
    engine: Option<String>,
    online_provider: Option<String>,
    deepl_api_key: Option<String>,
    google_api_key: Option<String>,
    online_timeout_ms: Option<u64>,
    online_retry_after_seconds: Option<u64>,
    offline_idle_unload_seconds: Option<u64>,
    history_limit: Option<usize>,
    popup_command: Option<String>,
}

impl CleanPatch {
    fn apply_to(self, data: &mut ConfigData) {
        if let Some(v) = self.port {
            data.port = v;
        }
        if let Some(v) = self.target_language {
            data.target_language = v;
        }
        if let Some(v) = self.alternate_language {
            data.alternate_language = v;
        }
        if let Some(v) = self.engine {
            data.engine = v;
        }
        if let Some(v) = self.online_provider {
            data.online_provider = v;
        }
        if let Some(v) = self.deepl_api_key {
            data.deepl_api_key = v;
        }
        if let Some(v) = self.google_api_key {
            data.google_api_key = v;
        }
        if let Some(v) = self.online_timeout_ms {
            data.online_timeout_ms = v;
        }
        if let Some(v) = self.online_retry_after_seconds {
            data.online_retry_after_seconds = v;
        }
        if let Some(v) = self.offline_idle_unload_seconds {
            data.offline_idle_unload_seconds = v;
        }
        if let Some(v) = self.history_limit {
            data.history_limit = v;
        }
        if let Some(v) = self.popup_command {
            data.popup_command = v;
        }
    }
}

fn validate_entry(clean: &mut CleanPatch, key: &str, value: &Value) -> Result<()> {
    match key {
        "port" => {
            let num = value
                .as_number()
                .ok_or_else(|| config_error("port için number bekleniyordu"))?;
            clean.port = Some(parse_port(num)?);
        }
        "targetLanguage" => {
            let s = value
                .as_str()
                .ok_or_else(|| config_error("targetLanguage için string bekleniyordu"))?;
            if !is_valid_lang(s) {
                return Err(config_error(format!(
                    "targetLanguage geçerli bir dil kodu değil: {s}"
                )));
            }
            clean.target_language = Some(s.trim().to_string());
        }
        "alternateLanguage" => {
            let s = value
                .as_str()
                .ok_or_else(|| config_error("alternateLanguage için string bekleniyordu"))?;
            if !is_valid_lang(s) {
                return Err(config_error(format!(
                    "alternateLanguage geçerli bir dil kodu değil: {s}"
                )));
            }
            clean.alternate_language = Some(s.trim().to_string());
        }
        "engine" => {
            let s = value
                .as_str()
                .ok_or_else(|| config_error("engine için string bekleniyordu"))?;
            if !ENGINES.contains(&s) {
                return Err(config_error(format!(
                    "engine şunlardan biri olmalı: {}",
                    ENGINES.join(", ")
                )));
            }
            clean.engine = Some(s.trim().to_string());
        }
        "onlineProvider" => {
            let s = value
                .as_str()
                .ok_or_else(|| config_error("onlineProvider için string bekleniyordu"))?;
            if !ONLINE_PROVIDERS.contains(&s) {
                return Err(config_error(format!(
                    "onlineProvider şunlardan biri olmalı: {}",
                    ONLINE_PROVIDERS.join(", ")
                )));
            }
            clean.online_provider = Some(s.trim().to_string());
        }
        "deeplApiKey" => {
            let s = value
                .as_str()
                .ok_or_else(|| config_error("deeplApiKey için string bekleniyordu"))?;
            clean.deepl_api_key = Some(s.trim().to_string());
        }
        "googleApiKey" => {
            let s = value
                .as_str()
                .ok_or_else(|| config_error("googleApiKey için string bekleniyordu"))?;
            clean.google_api_key = Some(s.trim().to_string());
        }
        "onlineTimeoutMs" => {
            let num = value
                .as_number()
                .ok_or_else(|| config_error("onlineTimeoutMs için number bekleniyordu"))?;
            clean.online_timeout_ms = Some(parse_non_negative_u64("onlineTimeoutMs", num)?);
        }
        "onlineRetryAfterSeconds" => {
            let num = value
                .as_number()
                .ok_or_else(|| config_error("onlineRetryAfterSeconds için number bekleniyordu"))?;
            clean.online_retry_after_seconds =
                Some(parse_non_negative_u64("onlineRetryAfterSeconds", num)?);
        }
        "offlineIdleUnloadSeconds" => {
            let num = value.as_number().ok_or_else(|| {
                config_error("offlineIdleUnloadSeconds için number bekleniyordu")
            })?;
            clean.offline_idle_unload_seconds =
                Some(parse_non_negative_u64("offlineIdleUnloadSeconds", num)?);
        }
        "historyLimit" => {
            let num = value
                .as_number()
                .ok_or_else(|| config_error("historyLimit için number bekleniyordu"))?;
            clean.history_limit = Some(parse_non_negative_usize("historyLimit", num)?);
        }
        "popupCommand" => {
            let s = value
                .as_str()
                .ok_or_else(|| config_error("popupCommand için string bekleniyordu"))?;
            clean.popup_command = Some(s.trim().to_string());
        }
        _ => return Err(config_error(format!("Bilinmeyen ayar: {key}"))),
    }
    Ok(())
}

fn validate_patch(patch: &Value) -> Result<CleanPatch> {
    let Some(obj) = patch.as_object() else {
        return Err(config_error("Ayar güncellemesi bir JSON nesnesi olmalı"));
    };
    let mut clean = CleanPatch::default();
    for (key, value) in obj {
        validate_entry(&mut clean, key, value)?;
    }
    Ok(clean)
}

fn mask_api_key(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = key.chars().collect();
    let start = chars.len().saturating_sub(4);
    let tail: String = chars[start..].iter().collect();
    format!("••••{tail}")
}

fn build_public_view(cfg: &ConfigData) -> Value {
    let mut map = match serde_json::to_value(cfg) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    for (field, flag, key) in [
        ("deeplApiKey", "hasDeeplApiKey", &cfg.deepl_api_key),
        ("googleApiKey", "hasGoogleApiKey", &cfg.google_api_key),
    ] {
        map.insert(field.into(), Value::String(mask_api_key(key)));
        map.insert(flag.into(), Value::Bool(!key.is_empty()));
    }
    Value::Object(map)
}

/// `jsonfile::write_json_atomic` ile aynı biçim; geçici dosya baştan 0600 açılır, anahtar hiçbir an
/// başkalarınca okunamaz.
fn write_private_json(file: &Path, data: &ConfigData) -> Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(data).map_err(io::Error::from)?;
    let tmp = format!("{}.{}.{}.tmp", file.display(), std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    // Önceki bir çalışmadan kalan dosyanın izinleri devralınmasın.
    let _ = fs::remove_file(&tmp);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(&tmp)
        .and_then(|mut f| {
            // umask sahibin iznini kısmış olabilir.
            f.set_permissions(fs::Permissions::from_mode(FILE_MODE))?;
            f.write_all((text + "\n").as_bytes())
        })
        .and_then(|()| fs::rename(&tmp, file));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// Eski sürümlerin (ya da elle düzenlemenin) bıraktığı geniş izinleri daraltır. Okumadan önce çağrılır ki
/// bozuk dosyanın yedeği de dar izinli kalsın.
fn restrict_permissions(file: &Path) {
    match fs::set_permissions(file, fs::Permissions::from_mode(FILE_MODE)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            eprintln!("[uyarı] config.json izinleri daraltılamadı: {err}");
        }
        _ => {}
    }
}

pub struct Config {
    pub file: PathBuf,
    pub data: Mutex<ConfigData>,
    pub bus: Arc<EventBus>,
}

impl Config {
    pub fn load(file: PathBuf, bus: Arc<EventBus>) -> Result<Self> {
        let mut data = default_config_data();
        restrict_permissions(&file);
        match read_json(&file)? {
            None | Some(Value::Null) => {
                write_private_json(&file, &data)?;
            }
            Some(Value::Object(obj)) => {
                // Elle düzenlenmiş dosyadaki hatalı alanlar tüm ayarları bozmasın: alan alan doğrula.
                for (key, value) in &obj {
                    let mut single = CleanPatch::default();
                    match validate_entry(&mut single, key, value) {
                        Ok(()) => single.apply_to(&mut data),
                        Err(err) => {
                            eprintln!(
                                "[uyarı] config.json: {} (varsayılan kullanılıyor)",
                                err.message
                            );
                        }
                    }
                }
            }
            Some(_) => {
                eprintln!(
                    "[uyarı] config.json: Ayar güncellemesi bir JSON nesnesi olmalı (varsayılan kullanılıyor)"
                );
            }
        }
        Ok(Self {
            file,
            data: Mutex::new(data),
            bus,
        })
    }

    pub fn get(&self) -> ConfigData {
        self.data.lock().unwrap().clone()
    }

    pub fn public_view(&self) -> Value {
        let cfg = self.get();
        build_public_view(&cfg)
    }

    /// Doğrular, kaydeder ve bus'a "config" olayını (public_view) yayınlar.
    pub fn update(&self, patch: &Value) -> Result<ConfigData> {
        let mut clean = validate_patch(patch)?;
        // UI maskelenmiş anahtarı geri gönderirse gerçek anahtarı ezmeyelim.
        for key in [&mut clean.deepl_api_key, &mut clean.google_api_key] {
            if key.as_deref().is_some_and(|k| k.starts_with("••••")) {
                *key = None;
            }
        }
        let (next, view) = {
            let mut guard = self.data.lock().unwrap();
            let mut next = guard.clone();
            clean.apply_to(&mut next);
            write_private_json(&self.file, &next)?;
            let view = build_public_view(&next);
            *guard = next.clone();
            (next, view)
        };
        self.bus.emit("config", view);
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    fn make_bus() -> Arc<EventBus> {
        Arc::new(EventBus::default())
    }

    #[test]
    fn load_creates_default_file_when_missing() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.json");
        let cfg = Config::load(file.clone(), make_bus()).unwrap();
        let d = cfg.get();
        assert_eq!(d.port, DEFAULT_PORT);
        assert_eq!(d.target_language, "tr");
        assert_eq!(d.alternate_language, "en");
        assert_eq!(d.engine, "auto");
        assert_eq!(d.online_provider, "google");
        assert_eq!(d.deepl_api_key, "");
        assert_eq!(d.google_api_key, "");
        assert_eq!(d.online_timeout_ms, 3500);
        assert_eq!(d.online_retry_after_seconds, 30);
        assert_eq!(d.offline_idle_unload_seconds, 60);
        assert_eq!(d.history_limit, 100);
        assert_eq!(d.popup_command, "");
        assert!(file.exists());
    }

    #[test]
    fn validate_patch_accepts_valid_and_rejects_invalid_with_js_errors() {
        let ok = validate_patch(&json!({ "targetLanguage": "de", "engine": "offline" }));
        assert!(ok.is_ok());

        let err = validate_patch(&json!(["bad"])).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "Ayar güncellemesi bir JSON nesnesi olmalı");

        let err = validate_patch(&json!({ "engine": "fast" })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "engine şunlardan biri olmalı: auto, online, offline");

        let err = validate_patch(&json!({ "unknown": 1 })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "Bilinmeyen ayar: unknown");

        let err = validate_patch(&json!({ "port": 80 })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "port 1024-65535 arasında bir tam sayı olmalı");

        let err = validate_patch(&json!({ "port": 47321.5 })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "port 1024-65535 arasında bir tam sayı olmalı");

        let err = validate_patch(&json!({ "targetLanguage": "Türkçe" })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "targetLanguage geçerli bir dil kodu değil: Türkçe");

        let err = validate_patch(&json!({ "historyLimit": "5" })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "historyLimit için number bekleniyordu");

        let err = validate_patch(&json!({ "onlineTimeoutMs": -1 })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(err.message, "onlineTimeoutMs negatif olmayan bir sayı olmalı");
    }

    #[test]
    fn float_numbers_floor_except_port() {
        let dir = tempdir().unwrap();
        let cfg = Config::load(dir.path().join("config.json"), make_bus()).unwrap();
        let updated = cfg
            .update(&json!({
                "port": 12345.0,
                "onlineTimeoutMs": 1500.9,
                "onlineRetryAfterSeconds": 12.7,
                "offlineIdleUnloadSeconds": 0.8,
                "historyLimit": 42.99
            }))
            .unwrap();
        assert_eq!(updated.port, 12345);
        assert_eq!(updated.online_timeout_ms, 1500);
        assert_eq!(updated.online_retry_after_seconds, 12);
        assert_eq!(updated.offline_idle_unload_seconds, 0);
        assert_eq!(updated.history_limit, 42);
    }

    #[test]
    fn broken_fields_in_file_skip_field_by_field_and_masked_key_preserved() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.json");
        fs::write(
            &file,
            serde_json::to_string(&json!({
                "engine": "nope",
                "targetLanguage": "de",
                "deeplApiKey": "secret-1234:fx",
                "extraUnknown": true
            }))
            .unwrap(),
        )
        .unwrap();

        let bus = make_bus();
        let rx = bus.subscribe();
        let cfg = Config::load(file.clone(), bus).unwrap();
        assert_eq!(cfg.get().engine, "auto");
        assert_eq!(cfg.get().target_language, "de");
        assert_eq!(cfg.public_view()["deeplApiKey"], "••••4:fx");
        assert_eq!(cfg.public_view()["hasDeeplApiKey"], true);

        let masked = cfg.public_view()["deeplApiKey"].clone();
        cfg.update(&json!({ "deeplApiKey": masked })).unwrap();
        assert_eq!(cfg.get().deepl_api_key, "secret-1234:fx");

        let (ev_name, ev_data) = rx.try_recv().unwrap();
        assert_eq!(ev_name, "config");
        assert_eq!(ev_data["deeplApiKey"], "••••4:fx");
        assert_eq!(ev_data["hasDeeplApiKey"], true);
    }

    #[test]
    fn public_view_key_order_and_utf8_masking() {
        let dir = tempdir().unwrap();
        let cfg = Config::load(dir.path().join("config.json"), make_bus()).unwrap();
        cfg.update(&json!({ "deeplApiKey": "ğüşiöç" })).unwrap();
        let view = cfg.public_view();
        assert_eq!(view["deeplApiKey"], "••••şiöç");
        assert_eq!(view["hasDeeplApiKey"], true);

        let keys: Vec<&str> = view
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "port",
                "targetLanguage",
                "alternateLanguage",
                "engine",
                "onlineProvider",
                "deeplApiKey",
                "googleApiKey",
                "onlineTimeoutMs",
                "onlineRetryAfterSeconds",
                "offlineIdleUnloadSeconds",
                "historyLimit",
                "popupCommand",
                "hasDeeplApiKey",
                "hasGoogleApiKey",
            ]
        );

        // Short key (< 4 chars) and clearing key
        cfg.update(&json!({ "deeplApiKey": "öç" })).unwrap();
        assert_eq!(cfg.public_view()["deeplApiKey"], "••••öç");
        cfg.update(&json!({ "deeplApiKey": "" })).unwrap();
        assert_eq!(cfg.public_view()["deeplApiKey"], "");
        assert_eq!(cfg.public_view()["hasDeeplApiKey"], false);
    }

    fn mode(file: &Path) -> u32 {
        fs::metadata(file).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn google_key_masked_and_masked_value_ignored() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.json");
        let cfg = Config::load(file.clone(), make_bus()).unwrap();
        assert_eq!(cfg.public_view()["googleApiKey"], "");
        assert_eq!(cfg.public_view()["hasGoogleApiKey"], false);
        cfg.update(&json!({ "googleApiKey": "  AIza-gizli-wxyz " })).unwrap();
        assert_eq!(cfg.public_view()["googleApiKey"], "••••wxyz");
        assert_eq!(cfg.public_view()["hasGoogleApiKey"], true);
        assert_eq!(cfg.public_view()["hasDeeplApiKey"], false);
        cfg.update(&json!({ "googleApiKey": "••••wxyz" })).unwrap();
        assert_eq!(cfg.get().google_api_key, "AIza-gizli-wxyz");
        assert_eq!(Config::load(file, make_bus()).unwrap().get().google_api_key, "AIza-gizli-wxyz");
        let err = cfg.update(&json!({ "googleApiKey": 1 })).unwrap_err();
        assert_eq!(err.message, "googleApiKey için string bekleniyordu");
        cfg.update(&json!({ "googleApiKey": "" })).unwrap();
        assert_eq!(cfg.public_view()["hasGoogleApiKey"], false);
    }

    #[test]
    fn config_file_stays_private() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.json");
        let cfg = Config::load(file.clone(), make_bus()).unwrap();
        assert_eq!(mode(&file), 0o600);
        cfg.update(&json!({ "googleApiKey": "k" })).unwrap();
        assert_eq!(mode(&file), 0o600);

        // Eski sürümün 0644 yazdığı dosya (googleApiKey alanı yok) açılışta daraltılır.
        fs::write(&file, r#"{"deeplApiKey":"eski:fx","engine":"offline"}"#).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let cfg = Config::load(file.clone(), make_bus()).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!((cfg.get().deepl_api_key.as_str(), cfg.get().google_api_key.as_str(), cfg.get().engine.as_str()), ("eski:fx", "", "offline"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "geçici dosya kalmamalı");

        // Bozuk dosyanın yedeği de dar izinli kalır.
        fs::write(&file, "{bozuk").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        Config::load(file, make_bus()).unwrap();
        for entry in fs::read_dir(dir.path()).unwrap() {
            assert_eq!(mode(&entry.unwrap().path()), 0o600);
        }
    }

    #[test]
    fn lang_codes_with_script_subtag_valid() {
        assert!(is_valid_lang("tr"));
        assert!(is_valid_lang("zh-Hans"));
        assert!(is_valid_lang("pt-BR"));
        assert!(is_valid_lang("fil"));
        assert!(!is_valid_lang("TR"));
        assert!(!is_valid_lang("a"));
        assert!(!is_valid_lang("tr-"));
        assert!(!is_valid_lang(" tr "));
    }

    #[test]
    fn invalid_update_is_atomic_and_emits_no_event() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.json");
        let bus = make_bus();
        let rx = bus.subscribe();
        let cfg = Config::load(file, bus).unwrap();

        let err = cfg
            .update(&json!({ "targetLanguage": "de", "engine": "invalid" }))
            .unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "error");
        assert_eq!(cfg.get().target_language, "tr");
        assert!(rx.try_recv().is_err());
    }
}
