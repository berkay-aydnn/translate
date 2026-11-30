//! Eski Node karşılığı (git b324596): daemon/src/plugins.js
use crate::{
    error::{AppError, Result},
    events::EventBus,
    jsonfile::{read_json, write_json_atomic},
};
use inotify::{EventMask, Inotify, WatchMask};
use serde_json::{json, Map, Value};
use std::{
    fs, io,
    os::unix::{
        fs::MetadataExt,
        io::{AsRawFd, RawFd},
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const KNOWN_PLUGINS: &[&str] = &["dictionary", "tray", "ocr"];
const WATCH_DEBOUNCE: Duration = Duration::from_millis(200);

fn is_valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn plugin_default(name: &str) -> Option<Map<String, Value>> {
    let mut m = Map::new();
    match name {
        "dictionary" | "tray" => {
            m.insert("enabled".into(), Value::Bool(false));
            Some(m)
        }
        "ocr" => {
            m.insert("enabled".into(), Value::Bool(false));
            m.insert("languages".into(), Value::String("eng+tur".into()));
            Some(m)
        }
        _ => None,
    }
}

fn plugin_info(name: &str) -> &'static str {
    match name {
        "dictionary" => {
            "Tek kelime çevirince karşılıklarını türleriyle gösterir (İngilizce ↔ Türkçe, çevrimdışı). Kaynak: Wiktionary, CC BY-SA 4.0."
        }
        "tray" => "Sistem tepsisinde simge gösterir (KDE/StatusNotifierItem).",
        "ocr" => "Ekranın seçilen bölgesindeki yazıyı tanıyıp çevirir (tesseract gerekir).",
        _ => "",
    }
}

fn js_typeof(v: &Value) -> &'static str {
    match v {
        Value::Null | Value::Array(_) | Value::Object(_) => "object",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
    }
}

fn normalize(stored: Option<Value>) -> Map<String, Value> {
    let empty = Map::new();
    let src = match stored.as_ref() {
        Some(Value::Object(m)) => m,
        _ => &empty,
    };

    let mut out = Map::new();
    for &name in KNOWN_PLUGINS {
        let mut entry = plugin_default(name).unwrap();
        let cur = src.get(name).and_then(|v| v.as_object());
        let enabled = cur
            .and_then(|m| m.get("enabled"))
            .and_then(|v| v.as_bool())
            == Some(true);
        if let Some(m) = cur {
            for (k, v) in m {
                entry.insert(k.clone(), v.clone());
            }
        }
        entry.insert("enabled".into(), Value::Bool(enabled));
        out.insert(name.into(), Value::Object(entry));
    }

    // Başka araçların eklediği eklentileri silme.
    for (name, cfg) in src {
        if out.contains_key(name) || !is_valid_name(name) {
            continue;
        }
        if let Some(m) = cfg.as_object() {
            let mut entry = m.clone();
            let enabled = m.get("enabled").and_then(|v| v.as_bool()) == Some(true);
            entry.insert("enabled".into(), Value::Bool(enabled));
            out.insert(name.clone(), Value::Object(entry));
        }
    }

    out
}

fn build_list(data: &Map<String, Value>) -> Vec<Value> {
    data.iter()
        .map(|(name, cfg)| {
            let mut item = Map::new();
            item.insert("name".into(), Value::String(name.clone()));
            item.insert(
                "description".into(),
                Value::String(plugin_info(name).into()),
            );
            item.insert(
                "known".into(),
                Value::Bool(KNOWN_PLUGINS.contains(&name.as_str())),
            );
            if let Some(m) = cfg.as_object() {
                for (k, v) in m {
                    item.insert(k.clone(), v.clone());
                }
            }
            Value::Object(item)
        })
        .collect()
}

fn file_identity(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

struct EventFd(RawFd);

impl EventFd {
    fn new() -> io::Result<Self> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(fd))
        }
    }

    fn signal(&self) {
        let val: u64 = 1;
        unsafe {
            libc::write(
                self.0,
                (&val as *const u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            );
        }
    }
}

impl AsRawFd for EventFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

impl Drop for EventFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

struct PluginState {
    data: Map<String, Value>,
    self_write_id: Option<(u64, u64)>,
}

type ChangeCallback = Arc<dyn Fn() + Send + Sync>;

pub struct PluginManager {
    file: PathBuf,
    bus: Arc<EventBus>,
    state: Mutex<PluginState>,
    callbacks: Mutex<Vec<ChangeCallback>>,
    watching: AtomicBool,
    stop_fd: Mutex<Option<Arc<EventFd>>>,
}

impl Drop for PluginManager {
    fn drop(&mut self) {
        if let Some(fd) = self.stop_fd.lock().unwrap().take() {
            fd.signal();
        }
    }
}

impl PluginManager {
    pub fn load(file: PathBuf, bus: Arc<EventBus>) -> Result<Arc<Self>> {
        let stored_opt = read_json(&file)?;
        let stored_for_cmp = stored_opt
            .clone()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let data = normalize(stored_opt);
        let data_val = Value::Object(data.clone());
        let mut self_write_id = None;
        if serde_json::to_string(&stored_for_cmp).ok() != serde_json::to_string(&data_val).ok() {
            write_json_atomic(&file, &data)?;
            self_write_id = file_identity(&file);
        }
        Ok(Arc::new(Self {
            file,
            bus,
            state: Mutex::new(PluginState {
                data,
                self_write_id,
            }),
            callbacks: Mutex::new(Vec::new()),
            watching: AtomicBool::new(false),
            stop_fd: Mutex::new(None),
        }))
    }

    /// Her değişiklikten sonra (update ya da dış dosya değişikliği) çağrılır; kilit tutulmadan.
    pub fn on_change(&self, f: Box<dyn Fn() + Send + Sync>) {
        self.callbacks.lock().unwrap().push(Arc::from(f));
    }

    /// inotify ile izler (yoklama yok), kendi iş parçacığında.
    pub fn watch(self: &Arc<Self>) {
        if self.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let dir = match self.file.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let Some(base_name) = self.file.file_name().map(|s| s.to_os_string()) else {
            eprintln!("[eklenti] plugins.json izlenemiyor: geçersiz dosya yolu");
            self.watching.store(false, Ordering::SeqCst);
            return;
        };

        let inotify = match Inotify::init() {
            Ok(i) => i,
            Err(err) => {
                eprintln!("[eklenti] plugins.json izlenemiyor: {err}");
                self.watching.store(false, Ordering::SeqCst);
                return;
            }
        };
        if let Err(err) = inotify
            .watches()
            .add(&dir, WatchMask::MOVED_TO | WatchMask::CLOSE_WRITE)
        {
            eprintln!("[eklenti] plugins.json izlenemiyor: {err}");
            self.watching.store(false, Ordering::SeqCst);
            return;
        }

        let stop_fd = match EventFd::new() {
            Ok(fd) => Arc::new(fd),
            Err(err) => {
                eprintln!("[eklenti] plugins.json izlenemiyor: {err}");
                self.watching.store(false, Ordering::SeqCst);
                return;
            }
        };
        *self.stop_fd.lock().unwrap() = Some(Arc::clone(&stop_fd));

        let weak = Arc::downgrade(self);
        let spawn = thread::Builder::new()
            .name("plugins-watch".into())
            .spawn(move || watch_loop(weak, inotify, stop_fd, base_name));
        if let Err(err) = spawn {
            eprintln!("[eklenti] plugins.json izlenemiyor: {err}");
            self.watching.store(false, Ordering::SeqCst);
        }
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        let st = self.state.lock().unwrap();
        st.data
            .get(name)
            .and_then(|v| v.get("enabled"))
            .and_then(|v| v.as_bool())
            == Some(true)
    }

    pub fn list(&self) -> Vec<Value> {
        let st = self.state.lock().unwrap();
        build_list(&st.data)
    }

    /// Kaydeder, bus'a "plugins" {plugins:[...]} yayınlar, on_change çağırır.
    pub fn update(&self, name: &str, patch: &Value) -> Result<()> {
        if !is_valid_name(name) {
            return Err(AppError::bad_request("Geçersiz eklenti adı"));
        }
        let list = {
            let mut st = self.state.lock().unwrap();
            if !st.data.contains_key(name) {
                return Err(AppError::not_found(format!("Bilinmeyen eklenti: {name}")));
            }
            let Some(patch_obj) = patch.as_object() else {
                return Err(AppError::bad_request(
                    "Eklenti ayarı bir JSON nesnesi olmalı",
                ));
            };
            if let Some(en) = patch_obj.get("enabled") {
                if !en.is_boolean() {
                    return Err(AppError::bad_request("enabled true/false olmalı"));
                }
            }
            if let Some(def) = plugin_default(name) {
                for (k, v) in patch_obj {
                    if let Some(def_val) = def.get(k) {
                        let expected = js_typeof(def_val);
                        if js_typeof(v) != expected {
                            return Err(AppError::bad_request(format!(
                                "{name}.{k} için {expected} bekleniyordu"
                            )));
                        }
                    }
                }
            }

            let mut next = st.data.clone();
            if let Some(Value::Object(entry)) = next.get_mut(name) {
                for (k, v) in patch_obj {
                    entry.insert(k.clone(), v.clone());
                }
            }
            write_json_atomic(&self.file, &next)?;
            st.self_write_id = file_identity(&self.file);
            st.data = next;
            build_list(&st.data)
        };
        self.notify(list);
        Ok(())
    }

    fn matches_self_write_inode(&self) -> bool {
        let st = self.state.lock().unwrap();
        match (st.self_write_id, file_identity(&self.file)) {
            (Some(saved), Some(current)) => saved == current,
            _ => false,
        }
    }

    fn reload(&self) {
        let stored = match read_json(&self.file) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("[eklenti] plugins.json okunamadı: {}", err.message);
                return;
            }
        };
        let next = normalize(stored);
        let list_if_changed = {
            let mut st = self.state.lock().unwrap();
            let before = serde_json::to_string(&st.data).unwrap_or_default();
            let after = serde_json::to_string(&next).unwrap_or_default();
            if after == before {
                None
            } else {
                st.data = next;
                Some(build_list(&st.data))
            }
        };
        if let Some(list) = list_if_changed {
            println!("[eklenti] plugins.json dışarıdan değişti, uygulanıyor");
            self.notify(list);
        }
    }

    fn notify(&self, list: Vec<Value>) {
        self.bus.emit("plugins", json!({ "plugins": list }));
        let cbs = self.callbacks.lock().unwrap().clone();
        for cb in cbs {
            cb();
        }
    }
}

fn watch_loop(
    weak: std::sync::Weak<PluginManager>,
    mut inotify: Inotify,
    stop_fd: Arc<EventFd>,
    base_name: std::ffi::OsString,
) {
    let mut buf = [0u8; 4096];
    let mut pending_reload: Option<Instant> = None;

    loop {
        let timeout_ms: libc::c_int = match pending_reload {
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    0
                } else {
                    (deadline - now)
                        .as_millis()
                        .clamp(1, i32::MAX as u128) as libc::c_int
                }
            }
            None => -1,
        };

        let mut fds = [
            libc::pollfd {
                fd: inotify.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stop_fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

        if (fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            break;
        }

        let Some(pm) = weak.upgrade() else {
            break;
        };

        if (fds[0].revents & libc::POLLIN) != 0 {
            match inotify.read_events(&mut buf) {
                Ok(events) => {
                    let mut matched = false;
                    for ev in events {
                        if ev.name.map(|n| n == base_name.as_os_str()).unwrap_or(false) {
                            let is_self_rename = ev.mask.contains(EventMask::MOVED_TO)
                                && !ev.mask.contains(EventMask::CLOSE_WRITE)
                                && pm.matches_self_write_inode();
                            if !is_self_rename {
                                matched = true;
                            }
                        }
                    }
                    if matched {
                        pending_reload = Some(Instant::now() + WATCH_DEBOUNCE);
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }

        if let Some(deadline) = pending_reload {
            if Instant::now() >= deadline {
                pending_reload = None;
                pm.reload();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tempfile::tempdir;

    fn make_bus() -> Arc<EventBus> {
        Arc::new(EventBus::default())
    }

    #[test]
    fn load_creates_defaults_disabled_when_missing() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("plugins.json");
        let pm = PluginManager::load(file.clone(), make_bus()).unwrap();

        let summary: Vec<(String, bool)> = pm
            .list()
            .into_iter()
            .map(|p| {
                (
                    p["name"].as_str().unwrap().to_string(),
                    p["enabled"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("dictionary".into(), false),
                ("tray".into(), false),
                ("ocr".into(), false),
            ]
        );

        let disk: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(disk["ocr"]["languages"], "eng+tur");
    }

    #[test]
    fn unknown_plugins_and_extra_fields_preserved_enabled_strict_bool() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("plugins.json");
        fs::write(
            &file,
            serde_json::to_string(&json!({
                "ocr": { "enabled": true, "languages": "eng", "engine": "tesseract" },
                "tray": { "enabled": "yes" },
                "custom": { "enabled": true, "x": 1 },
                "INVALID_NAME": { "enabled": true }
            }))
            .unwrap(),
        )
        .unwrap();

        let pm = PluginManager::load(file, make_bus()).unwrap();
        assert!(pm.is_enabled("ocr"));
        assert!(!pm.is_enabled("tray"));
        assert!(pm.is_enabled("custom"));
        assert!(!pm.is_enabled("INVALID_NAME"));

        let list = pm.list();
        assert_eq!(list.len(), 4);
        let ocr = list.iter().find(|p| p["name"] == "ocr").unwrap();
        assert_eq!(ocr["engine"], "tesseract");
        assert_eq!(ocr["languages"], "eng");
        assert_eq!(ocr["known"], true);

        let custom = list.iter().find(|p| p["name"] == "custom").unwrap();
        assert_eq!(custom["x"], 1);
        assert_eq!(custom["known"], false);
        assert_eq!(custom["description"], "");
    }

    #[test]
    fn update_validates_types_writes_disk_and_notifies_without_deadlock() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("plugins.json");
        let bus = make_bus();
        let rx = bus.subscribe();
        let pm = PluginManager::load(file.clone(), bus).unwrap();

        let cb_hits = Arc::new(AtomicUsize::new(0));
        let pm_cb = Arc::clone(&pm);
        let hits_cb = Arc::clone(&cb_hits);
        pm.on_change(Box::new(move || {
            // Kilit tutulmadığını doğrula: callback içinden list/is_enabled çağrılabilmeli
            assert!(pm_cb.is_enabled("dictionary"));
            assert_eq!(pm_cb.list().len(), 3);
            hits_cb.fetch_add(1, Ordering::SeqCst);
        }));

        pm.update("dictionary", &json!({ "enabled": true })).unwrap();
        let disk: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(disk["dictionary"]["enabled"], true);
        assert_eq!(cb_hits.load(Ordering::SeqCst), 1);

        let (ev_name, ev_data) = rx.try_recv().unwrap();
        assert_eq!(ev_name, "plugins");
        assert_eq!(ev_data["plugins"][0]["enabled"], true);

        let err = pm.update("dictionary", &json!({ "enabled": 1 })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "bad_request");
        assert_eq!(err.message, "enabled true/false olmalı");

        let err = pm.update("ocr", &json!({ "languages": 5 })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "bad_request");
        assert_eq!(err.message, "ocr.languages için string bekleniyordu");

        let err = pm.update("yok", &json!({ "enabled": true })).unwrap_err();
        assert_eq!(err.status, 404);
        assert_eq!(err.code, "not_found");
        assert_eq!(err.message, "Bilinmeyen eklenti: yok");

        let err = pm.update("BAD!", &json!({ "enabled": true })).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "bad_request");
        assert_eq!(err.message, "Geçersiz eklenti adı");

        let err = pm.update("ocr", &json!([1, 2])).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "bad_request");
        assert_eq!(err.message, "Eklenti ayarı bir JSON nesnesi olmalı");
    }

    #[test]
    fn watch_detects_external_close_write_and_atomic_rename_without_self_loop() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("plugins.json");
        let bus = make_bus();
        let rx = bus.subscribe();
        let pm = PluginManager::load(file.clone(), bus).unwrap();

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        let pm_cb = Arc::clone(&pm);
        pm.on_change(Box::new(move || {
            let _ = pm_cb.list();
            hits_cb.fetch_add(1, Ordering::SeqCst);
        }));

        pm.watch();
        // İkinci çağrı etkisiz olmalı
        pm.watch();

        // 1) Kendi yazmamız: yalnızca 1 kez bildirim, inotify döngüsü olmamalı
        pm.update("dictionary", &json!({ "enabled": true })).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = rx.recv_timeout(Duration::from_millis(100)).unwrap();
        thread::sleep(Duration::from_millis(350));
        assert_eq!(hits.load(Ordering::SeqCst), 1, "kendi yazmamız ek olay tetiklememeli");
        assert!(rx.try_recv().is_err());

        // 2) Dışarıdan doğrudan yazma (CLOSE_WRITE) + 200ms debounce
        fs::write(
            &file,
            r#"{"dictionary":{"enabled":true},"tray":{"enabled":true},"ocr":{"enabled":false,"languages":"eng+tur"}}"#,
        )
        .unwrap();
        let (ev_name, ev_data) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("CLOSE_WRITE algılanmalı");
        assert_eq!(ev_name, "plugins");
        assert!(pm.is_enabled("tray"));
        assert_eq!(ev_data["plugins"][1]["enabled"], true);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // 3) Dışarıdan atomic rename (MOVED_TO) + hızlı ardışık yazma 200ms debounce ile tek olay üretmeli
        let tmp = dir.path().join("external.tmp");
        fs::write(
            &tmp,
            r#"{"dictionary":{"enabled":true},"tray":{"enabled":true},"ocr":{"enabled":true,"languages":"eng"}}"#,
        )
        .unwrap();
        fs::rename(&tmp, &file).unwrap();
        thread::sleep(Duration::from_millis(40));
        fs::write(
            &tmp,
            r#"{"dictionary":{"enabled":true},"tray":{"enabled":true},"ocr":{"enabled":true,"languages":"tur"}}"#,
        )
        .unwrap();
        fs::rename(&tmp, &file).unwrap();

        let (ev_name, ev_data) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("MOVED_TO algılanmalı");
        assert_eq!(ev_name, "plugins");
        assert!(pm.is_enabled("ocr"));
        assert_eq!(ev_data["plugins"][2]["languages"], "tur");
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        // Aynı içerikle dışarıdan yeniden yazma ek olay üretmemeli
        fs::write(
            &file,
            r#"{"dictionary":{"enabled":true},"tray":{"enabled":true},"ocr":{"enabled":true,"languages":"tur"}}"#,
        )
        .unwrap();
        thread::sleep(Duration::from_millis(350));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert!(rx.try_recv().is_err());
    }
}
