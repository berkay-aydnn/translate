//! Eski Node karşılığı (git b324596): daemon/src/history.js
use crate::{
    error::Result,
    jsonfile::{read_json, write_json_atomic},
};
use serde_json::{json, Map, Value};
use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(1500);
const BASE36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn to_base36(mut n: u128) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut buf = Vec::with_capacity(16);
    while n > 0 {
        buf.push(BASE36[(n % 36) as usize]);
        n /= 36;
    }
    buf.reverse();
    String::from_utf8(buf).unwrap()
}

fn random_base36_4() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(seq);
    let mut val = hasher.finish() % (36u64 * 36 * 36 * 36);
    let mut out = [b'0'; 4];
    for b in out.iter_mut().rev() {
        *b = BASE36[(val % 36) as usize];
        val /= 36;
    }
    String::from_utf8(out.to_vec()).unwrap()
}

fn generate_id(now: SystemTime) -> String {
    let ms = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    format!("{}{}", to_base36(ms), random_base36_4())
}

/// ISO-8601 UTC milisaniyeli zaman damgası (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
fn format_iso8601_utc(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let sec_of_day = total_secs % 86_400;
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;

    // Howard Hinnant civil_from_days (1970-01-01 = 0)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn write_items(file: &Path, items: &[Value]) {
    if let Err(err) = write_json_atomic(file, &json!({ "items": items })) {
        eprintln!("[uyarı] Geçmiş kaydedilemedi: {}", err.message);
    }
}

struct HistoryState {
    limit: usize,
    items: Vec<Value>,
    save_deadline: Option<Instant>,
    saver_running: bool,
    closing: bool,
}

struct HistoryInner {
    file: PathBuf,
    state: Mutex<HistoryState>,
    cv: Condvar,
    write_lock: Mutex<()>,
}

pub struct History {
    inner: Arc<HistoryInner>,
}

impl Drop for History {
    fn drop(&mut self) {
        let mut st = self.inner.state.lock().unwrap();
        st.closing = true;
        self.inner.cv.notify_one();
    }
}

impl History {
    pub fn load(file: PathBuf, limit: usize) -> Result<Arc<Self>> {
        let items = match read_json(&file)? {
            Some(Value::Object(mut obj)) => match obj.remove("items") {
                Some(Value::Array(arr)) => arr.into_iter().take(limit).collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        Ok(Arc::new(Self {
            inner: Arc::new(HistoryInner {
                file,
                state: Mutex::new(HistoryState {
                    limit,
                    items,
                    save_deadline: None,
                    saver_running: false,
                    closing: false,
                }),
                cv: Condvar::new(),
                write_lock: Mutex::new(()),
            }),
        }))
    }

    pub fn set_limit(&self, limit: usize) {
        let mut st = self.inner.state.lock().unwrap();
        st.limit = limit;
        if st.items.len() > limit {
            st.items.truncate(limit);
            self.schedule_save_locked(st);
        }
    }

    /// entry: {text, translation, from, to, engine, source?}; id ve time eklenir. Kayıt 1,5 sn debounce edilir.
    pub fn add(self: &Arc<Self>, entry: Value) {
        let mut st = self.inner.state.lock().unwrap();
        if st.limit == 0 {
            return;
        }
        let now = SystemTime::now();
        let mut map = Map::new();
        map.insert("id".into(), Value::String(generate_id(now)));
        map.insert("time".into(), Value::String(format_iso8601_utc(now)));
        if let Value::Object(entries) = entry {
            for (k, v) in entries {
                map.insert(k, v);
            }
        }
        let item = Value::Object(map);

        // Aynı metin art arda çevrilirse tekrar eklemeyelim.
        let same_as_top = st
            .items
            .first()
            .map(|top| top.get("text") == item.get("text") && top.get("to") == item.get("to"))
            .unwrap_or(false);
        if same_as_top {
            st.items[0] = item;
        } else {
            st.items.insert(0, item);
        }
        let limit = st.limit;
        if st.items.len() > limit {
            st.items.truncate(limit);
        }
        self.schedule_save_locked(st);
    }

    pub fn list(&self) -> Vec<Value> {
        self.inner.state.lock().unwrap().items.clone()
    }

    pub fn clear(&self) {
        let mut st = self.inner.state.lock().unwrap();
        st.items.clear();
        self.schedule_save_locked(st);
    }

    pub fn flush(&self) {
        let _w = self.inner.write_lock.lock().unwrap();
        let items = {
            let mut st = self.inner.state.lock().unwrap();
            st.save_deadline = None;
            self.inner.cv.notify_one();
            st.items.clone()
        };
        write_items(&self.inner.file, &items);
    }

    fn schedule_save_locked(&self, mut st: std::sync::MutexGuard<'_, HistoryState>) {
        st.save_deadline = Some(Instant::now() + SAVE_DEBOUNCE);
        if st.saver_running {
            self.inner.cv.notify_one();
            return;
        }
        st.saver_running = true;
        drop(st);
        let inner = Arc::clone(&self.inner);
        let spawned = thread::Builder::new()
            .name("history-save".into())
            .spawn(move || saver_loop(inner));
        if let Err(err) = spawned {
            // Sonraki kayıt yeniden dener; yoksa geçmiş kapanışa kadar hiç yazılmazdı.
            eprintln!("[uyarı] Geçmiş kaydedicisi açılamadı: {err}");
            self.inner.state.lock().unwrap().saver_running = false;
        }
    }
}

fn saver_loop(inner: Arc<HistoryInner>) {
    loop {
        {
            let mut st = inner.state.lock().unwrap();
            if st.closing {
                st.saver_running = false;
                return;
            }
            let Some(deadline) = st.save_deadline else {
                st.saver_running = false;
                return;
            };
            let now = Instant::now();
            if now < deadline {
                let (guard, _) = inner.cv.wait_timeout(st, deadline - now).unwrap();
                drop(guard);
                continue;
            }
        }

        let _w = inner.write_lock.lock().unwrap();
        let items = {
            let mut st = inner.state.lock().unwrap();
            if st.closing {
                st.saver_running = false;
                return;
            }
            match st.save_deadline {
                Some(deadline) if Instant::now() >= deadline => {
                    st.save_deadline = None;
                    Some(st.items.clone())
                }
                Some(_) => None,
                None => {
                    st.saver_running = false;
                    return;
                }
            }
        };
        if let Some(items) = items {
            write_items(&inner.file, &items);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn iso8601_utc_formatting_matches_known_timestamps() {
        assert_eq!(format_iso8601_utc(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        // 2000-02-29T12:34:56.789Z -> 951827696.789s
        let t_leap_2000 = UNIX_EPOCH + Duration::from_millis(951_827_696_789);
        assert_eq!(format_iso8601_utc(t_leap_2000), "2000-02-29T12:34:56.789Z");
        // 2024-02-29T23:59:59.005Z -> 1709251199.005s
        let t_leap_2024 = UNIX_EPOCH + Duration::from_millis(1_709_251_199_005);
        assert_eq!(format_iso8601_utc(t_leap_2024), "2024-02-29T23:59:59.005Z");
        // 2100-03-01T00:00:00.000Z (2100 is not a leap year) -> 4107542400s
        let t_2100 = UNIX_EPOCH + Duration::from_secs(4_107_542_400);
        assert_eq!(format_iso8601_utc(t_2100), "2100-03-01T00:00:00.000Z");
    }

    #[test]
    fn base36_and_id_format() {
        assert_eq!(to_base36(0), "0");
        assert_eq!(to_base36(35), "z");
        assert_eq!(to_base36(36), "10");
        assert_eq!(to_base36(1_700_000_000_000), "loyw3v28");
        assert_eq!(
            u128::from_str_radix(&to_base36(1_700_000_000_000), 36).unwrap(),
            1_700_000_000_000
        );

        let id1 = generate_id(SystemTime::now());
        let id2 = generate_id(SystemTime::now());
        assert!(id1.len() >= 10);
        assert!(id1.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        assert_ne!(id1, id2);
    }

    #[test]
    fn add_dedup_limit_and_flush() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("history.json");
        let h = History::load(file.clone(), 3).unwrap();
        assert!(h.list().is_empty());

        h.add(json!({ "text": "hello", "translation": "merhaba", "from": "en", "to": "tr", "engine": "online" }));
        let first_id = h.list()[0]["id"].as_str().unwrap().to_string();

        // Same text + to at top replaces the top entry
        h.add(json!({ "text": "hello", "translation": "selam", "from": "en", "to": "tr", "engine": "offline" }));
        assert_eq!(h.list().len(), 1);
        assert_eq!(h.list()[0]["translation"], "selam");
        assert_ne!(h.list()[0]["id"].as_str().unwrap(), first_id);

        // Key order: id, time, text, translation, from, to, engine
        let items = h.list();
        let keys: Vec<&str> = items[0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, vec!["id", "time", "text", "translation", "from", "to", "engine"]);

        // Same text with different `to` does not replace
        h.add(json!({ "text": "hello", "translation": "hallo", "from": "en", "to": "de", "engine": "online" }));
        h.add(json!({ "text": "world", "translation": "dünya", "from": "en", "to": "tr", "engine": "online" }));
        h.add(json!({ "text": "fourth", "translation": "dördüncü", "from": "en", "to": "tr", "engine": "online" }));
        assert_eq!(h.list().len(), 3);
        assert_eq!(h.list()[0]["text"], "fourth");
        assert_eq!(h.list()[2]["text"], "hello");
        assert_eq!(h.list()[2]["to"], "de");

        h.flush();
        let disk: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(disk["items"].as_array().unwrap().len(), 3);

        // Reload respects limit
        let h2 = History::load(file.clone(), 2).unwrap();
        assert_eq!(h2.list().len(), 2);
        assert_eq!(h2.list()[0]["text"], "fourth");
    }

    #[test]
    fn limit_zero_disables_history_and_set_limit_truncates() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("history.json");
        let h = History::load(file.clone(), 0).unwrap();
        h.add(json!({ "text": "hello", "translation": "merhaba", "from": "en", "to": "tr", "engine": "online" }));
        assert!(h.list().is_empty());

        h.set_limit(5);
        h.add(json!({ "text": "a", "translation": "a", "from": "en", "to": "tr", "engine": "online" }));
        h.add(json!({ "text": "b", "translation": "b", "from": "en", "to": "tr", "engine": "online" }));
        h.add(json!({ "text": "c", "translation": "c", "from": "en", "to": "tr", "engine": "online" }));
        assert_eq!(h.list().len(), 3);

        h.set_limit(1);
        assert_eq!(h.list().len(), 1);
        assert_eq!(h.list()[0]["text"], "c");

        h.clear();
        assert!(h.list().is_empty());
        h.flush();
        let disk: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(disk["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn debounced_save_writes_after_1500ms() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("history.json");
        let h = History::load(file.clone(), 10).unwrap();

        h.add(json!({ "text": "one", "translation": "bir", "from": "en", "to": "tr", "engine": "online" }));
        thread::sleep(Duration::from_millis(300));
        assert!(!file.exists(), "1,5 sn dolmadan diske yazılmamalı");

        // Second add pushes the deadline forward
        h.add(json!({ "text": "two", "translation": "iki", "from": "en", "to": "tr", "engine": "online" }));
        thread::sleep(Duration::from_millis(1700));
        assert!(file.exists(), "debounce sonrası diske yazılmalı");
        let disk: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(disk["items"].as_array().unwrap().len(), 2);
        assert_eq!(disk["items"][0]["text"], "two");
    }
}
