//! Eski Node karşılığı (git b324596): daemon/src/packs.js
//!
//! Dil paketleri = Mozilla'nın Firefox çevirisinde kullandığı Bergamot modelleri.
//! Katalog Firefox Remote Settings'ten okunur; kurulu paketler packs.json dosyasında tutulur.
//!
//! Paket klasörü yapısı (Mozilla veya özel paket fark etmez):
//!   <klasör>/pack.json   { from, to, version, files: { model, lex, vocab | srcvocab+trgvocab }, config? }
//!   <klasör>/<dosyalar>  (düz ya da .gz sıkıştırılmış)
use crate::{
    error::{AppError, Result},
    events::EventBus,
    http::HttpClient,
    jsonfile::{read_json, write_json_atomic},
};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

const RS_BASE: &str = "https://firefox.settings.services.mozilla.com/v1";
const RS_RECORDS: &str = "https://firefox.settings.services.mozilla.com/v1/buckets/main/collections/translations-models/records";
const CATALOG_TTL: Duration = Duration::from_secs(60 * 60);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// Dil kodu: "tr", "en" ya da yazı sistemi alt etiketli "zh-Hans" / "zh-Hant".
const LANG: &str = "[a-z]{2,3}(?:-[A-Z][a-z]{3})?";
const FILE_TYPES: [&str; 5] = ["model", "lex", "vocab", "srcvocab", "trgvocab"];

#[derive(Debug, Clone)]
pub struct Pack {
    pub id: String,
    pub from: String,
    pub to: String,
    pub version: String,
    pub source: String,
    pub dir: PathBuf,
    /// model, lex, vocab | srcvocab + trgvocab → dosya adı
    pub files: BTreeMap<String, String>,
    pub config: Map<String, Value>,
}
pub fn pair_id(from: &str, to: &str) -> String { format!("{from}-{to}") }

/// "en-zh-Hans" → ("en", "zh-Hans"); geçersizse `None`.
pub fn parse_pair_id(id: &str) -> Option<(String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(&format!("^({LANG})-({LANG})$")).expect("paket kimliği deseni"));
    re.captures(id).map(|c| (c[1].to_string(), c[2].to_string()))
}

fn is_lang(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!("^{LANG}$")).expect("dil kodu deseni")).is_match(s)
}

/// "2.1a1" → [2, 1, -2, 1]; ön sürümler (a/b) kararlı sürümden küçük sayılır.
fn parse_version(v: &str) -> [f64; 4] {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^([0-9]+)\.([0-9]+)(?:([ab])([0-9]*))?$").expect("sürüm deseni"));
    let Some(c) = re.captures(v) else { return [0.0, 0.0, -2.0, 0.0] };
    let num = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<f64>().ok()).unwrap_or(0.0);
    let pre = match c.get(3).map(|m| m.as_str()) {
        Some("a") => -2.0,
        Some(_) => -1.0,
        None => 0.0,
    };
    [num(1), num(2), pre, num(4)]
}

fn compare_versions(a: &str, b: &str) -> Ordering {
    parse_version(a).partial_cmp(&parse_version(b)).unwrap_or(Ordering::Equal)
}

#[derive(Debug, Clone)]
struct RemoteFile {
    name: String,
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone)]
struct Entry {
    id: String,
    from: String,
    to: String,
    version: String,
    experimental: bool,
    size: u64,
    /// (tür, dosya); katalog kayıtlarının sırasıyla.
    files: Vec<(String, RemoteFile)>,
}

fn has_all_files(has: impl Fn(&str) -> bool) -> bool {
    has("model") && has("lex") && (has("vocab") || (has("srcvocab") && has("trgvocab")))
}

/// Uzaktan gelen ad paket klasörünün dışına çıkamamalı, pack.json'u da ezmemeli.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != "pack.json" && !name.contains(['/', '\0']) && !name.contains("..")
}

/// Remote Settings kayıtlarını dil çifti başına tek (en uygun) sürüme indirger.
fn build_catalog(records: &[Value], attachments_base: &str) -> std::result::Result<Vec<Entry>, String> {
    let base = url::Url::parse(attachments_base).map_err(|e| e.to_string())?;
    // `experimental` grup oluşturulurken false; kararlı olmayan tek bir kayıt onu true yapar.
    let mut groups: Vec<Entry> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for r in records {
        let text = |k: &str| r.get(k).and_then(Value::as_str);
        let Some(kind) = text("fileType").filter(|t| FILE_TYPES.contains(t)) else { continue };
        let Some(att) = r.get("attachment").filter(|a| a.is_object()) else { continue };
        let filter = text("filter_expression").unwrap_or("");
        if filter.contains("env.appinfo.OS == 'Android'") {
            continue;
        }
        let (Some(from), Some(to), Some(version)) = (text("fromLang"), text("toLang"), text("version")) else { continue };
        let name = att.get("filename").and_then(Value::as_str).filter(|s| !s.is_empty()).or_else(|| text("name"));
        let Some(name) = name.filter(|n| is_plain_name(n)) else { continue };
        let Some(location) = att.get("location").and_then(Value::as_str) else { continue };
        let file = RemoteFile {
            name: name.to_string(),
            url: base.join(location).map_err(|e| e.to_string())?.to_string(),
            sha256: att.get("hash").and_then(Value::as_str).unwrap_or("").to_string(),
            size: att.get("size").and_then(Value::as_u64).unwrap_or(0),
        };
        let id = pair_id(from, to);
        let i = *index.entry(format!("{id}@{version}")).or_insert_with(|| {
            groups.push(Entry {
                id,
                from: from.into(),
                to: to.into(),
                version: version.into(),
                experimental: false,
                size: 0,
                files: Vec::new(),
            });
            groups.len() - 1
        });
        let group = &mut groups[i];
        // Masaüstü Firefox kararlı sürümünde de gösterilen kayıtlar.
        let filter = filter.trim();
        group.experimental |= !(filter.is_empty() || filter == "env.appinfo.OS != 'Android' || env.channel != 'release'");
        match group.files.iter_mut().find(|(t, _)| t == kind) {
            Some(slot) => slot.1 = file,
            None => group.files.push((kind.to_string(), file)),
        }
    }

    let mut best: HashMap<String, Entry> = HashMap::new();
    for g in groups {
        if !has_all_files(|k| g.files.iter().any(|(t, _)| t == k)) {
            continue;
        }
        // Kararlı kayıtlar deneysel olanlardan önce gelir; sonra yüksek sürüm kazanır.
        let better = best.get(&g.id).is_none_or(|cur| {
            (!g.experimental && cur.experimental)
                || (g.experimental == cur.experimental && compare_versions(&g.version, &cur.version).is_gt())
        });
        if better {
            best.insert(g.id.clone(), g);
        }
    }

    let mut out: Vec<Entry> = best.into_values().collect();
    for e in &mut out {
        if e.files.iter().any(|(t, _)| t == "vocab") {
            e.files.retain(|(t, _)| t != "srcvocab" && t != "trgvocab");
        }
        e.size = e.files.iter().fold(0, |n, (_, f)| n.saturating_add(f.size));
    }
    // JS localeCompare gibi: büyük/küçük harf ancak eşitlik bozmada önemli ("zh-en" < "zh-Hans-en").
    out.sort_by_cached_key(|e| (e.id.to_ascii_lowercase(), std::cmp::Reverse(e.id.clone())));
    Ok(out)
}

/// JavaScript'teki "doğruluk" (truthiness) kuralı.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// JavaScript `String(v)` karşılığı (1.0 → "1").
fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_f64() => n.as_f64().unwrap_or_default().to_string(),
        other => other.to_string(),
    }
}

fn read_pack_dir(dir: &Path, source: &str) -> Result<Pack> {
    let fail = |msg: String| AppError::new(500, "error", msg);
    if !dir.is_absolute() {
        return Err(fail("Paket klasörü mutlak bir yol olmalı".into()));
    }
    let meta = read_json(&dir.join("pack.json"))?
        .filter(truthy)
        .ok_or_else(|| fail(format!("{}/pack.json bulunamadı", dir.display())))?;
    let lang = |k: &str| meta.get(k).and_then(Value::as_str).filter(|s| is_lang(s));
    let (Some(from), Some(to)) = (lang("from"), lang("to")) else {
        return Err(fail("pack.json: from/to geçerli dil kodu değil".into()));
    };
    let listed = meta.get("files");
    let file = |k: &str| listed.and_then(|f| f.get(k)).filter(|v| truthy(v));
    if !has_all_files(|k| file(k).is_some()) {
        return Err(fail("pack.json: files içinde model, lex ve vocab (ya da srcvocab+trgvocab) olmalı".into()));
    }
    let mut files = BTreeMap::new();
    for kind in FILE_TYPES {
        let Some(value) = file(kind) else { continue };
        let name = value
            .as_str()
            .filter(|n| !n.contains('/') && *n != "." && *n != "..")
            .ok_or_else(|| fail(format!("pack.json: {kind} dosya adı klasör içermemeli")))?;
        let path = dir.join(name);
        fs::metadata(&path).map_err(|e| fail(format!("{}: {e}", path.display())))?;
        files.insert(kind.to_string(), name.to_string());
    }
    Ok(Pack {
        id: pair_id(from, to),
        from: from.into(),
        to: to.into(),
        version: meta.get("version").filter(|v| truthy(v)).map_or_else(|| "custom".into(), js_string),
        source: meta.get("source").filter(|v| truthy(v)).map_or_else(|| source.into(), js_string),
        dir: dir.to_path_buf(),
        files,
        config: meta.get("config").and_then(Value::as_object).cloned().unwrap_or_default(),
    })
}

/// Zehirlenmiş kilit (başka iş parçacığında panic) daemon'u kilitlemesin.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Aynı kimlik varsa sırasını koruyarak değiştirir, yoksa sona ekler.
fn upsert(packs: &mut Vec<Pack>, pack: Pack) {
    match packs.iter_mut().find(|p| p.id == pack.id) {
        Some(slot) => *slot = pack,
        None => packs.push(pack),
    }
}

#[derive(Clone)]
struct Progress {
    id: String,
    received: u64,
    total: u64,
}
impl Progress {
    fn json(&self) -> Value {
        json!({ "id": self.id, "received": self.received, "total": self.total })
    }
}

#[derive(Default)]
struct State {
    packs: Vec<Pack>,
    progress: Vec<Progress>,
}

/// Süren bir indirme; aynı paketi isteyen diğer çağrılar sonucunu bekler.
#[derive(Default)]
struct Flight {
    result: Mutex<Option<Result<Pack>>>,
    done: Condvar,
}

/// İndirmeyi yürüten çağrının bekçisi: panic olsa bile bekleyenleri uyandırır.
struct Leader<'a> {
    manager: &'a PackManager,
    id: &'a str,
    flight: Arc<Flight>,
}
impl Drop for Leader<'_> {
    fn drop(&mut self) {
        lock(&self.manager.state).progress.retain(|p| p.id != self.id);
        lock(&self.manager.installing).remove(self.id);
        lock(&self.flight.result).get_or_insert_with(|| {
            Err(AppError::new(500, "error", format!("{} indirilemedi: beklenmeyen hata", self.id)))
        });
        self.flight.done.notify_all();
    }
}

/// Başarıda klasör yeniden adlandırılmış olur; diğer her durumda yarım indirme silinir.
struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `rm -rf`: yoksa sorun değil; sembolik bağlantının hedefine dokunmaz.
fn remove_path(path: &Path) -> io::Result<()> {
    let result = match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub struct PackManager {
    packs_file: PathBuf,
    packs_dir: PathBuf,
    bus: Arc<EventBus>,
    http: Arc<dyn HttpClient>,
    /// Ağ işlemleri sırasında ve olay yayınlanırken tutulmaz.
    state: Mutex<State>,
    installing: Mutex<HashMap<String, Arc<Flight>>>,
    catalog: Mutex<Option<(Arc<Vec<Entry>>, Instant)>>,
}
impl PackManager {
    pub fn load(packs_file: PathBuf, packs_dir: PathBuf, bus: Arc<EventBus>, http: Arc<dyn HttpClient>) -> Result<Arc<Self>> {
        let stored = read_json(&packs_file)?.unwrap_or(Value::Null);
        let mut packs = Vec::new();
        for p in stored.get("packs").and_then(Value::as_array).into_iter().flatten() {
            let dir = p.get("dir").and_then(Value::as_str).unwrap_or("");
            let source = p.get("source").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("custom");
            match read_pack_dir(Path::new(dir), source) {
                Ok(pack) => upsert(&mut packs, pack),
                Err(e) => {
                    let name = p.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(dir);
                    eprintln!("[uyarı] Paket yüklenemedi ({name}): {e}");
                }
            }
        }
        let manager = Self {
            packs_file,
            packs_dir,
            bus,
            http,
            state: Mutex::new(State { packs, progress: Vec::new() }),
            installing: Mutex::default(),
            catalog: Mutex::default(),
        };
        {
            let mut state = lock(&manager.state);
            manager.scan_drop_ins(&mut state.packs);
            manager.save(&state.packs)?;
        }
        Ok(Arc::new(manager))
    }

    /// packs_dir altına elle bırakılmış, packs.json'da olmayan paket klasörlerini bulur.
    fn scan_drop_ins(&self, packs: &mut Vec<Pack>) {
        let Ok(entries) = fs::read_dir(&self.packs_dir) else { return };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| e.file_name().to_str().is_some_and(|n| !n.starts_with('.')))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for dir in dirs {
            if packs.iter().any(|p| p.dir == dir) {
                continue;
            }
            // pack.json olmayan klasörler yok sayılır.
            let Ok(pack) = read_pack_dir(&dir, "custom") else { continue };
            if !packs.iter().any(|p| p.id == pack.id) {
                println!("[paket] Özel paket bulundu: {} ({})", pack.id, dir.display());
                packs.push(pack);
            }
        }
    }

    /// Çağıran durum kilidini tutar; böylece eski bir anlık görüntü yenisinin üstüne yazılamaz.
    fn save(&self, packs: &[Pack]) -> Result<()> {
        let list: Vec<Value> = packs
            .iter()
            .map(|p| {
                json!({ "id": p.id, "from": p.from, "to": p.to, "version": p.version, "source": p.source,
                        "dir": p.dir.to_string_lossy() })
            })
            .collect();
        write_json_atomic(&self.packs_file, &json!({ "packs": list }))
    }

    pub fn list(&self) -> Vec<Pack> {
        lock(&self.state).packs.clone()
    }

    pub fn get(&self, from: &str, to: &str) -> Option<Pack> {
        let id = pair_id(from, to);
        lock(&self.state).packs.iter().find(|p| p.id == id).cloned()
    }

    pub fn source_languages(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for p in &lock(&self.state).packs {
            if !out.contains(&p.from) {
                out.push(p.from.clone());
            }
        }
        out
    }

    /// Doğrudan ya da İngilizce üzerinden yol; from == to ise boş vektör.
    pub fn route(&self, from: &str, to: &str) -> Option<Vec<Pack>> {
        if from == to {
            return Some(Vec::new());
        }
        if let Some(direct) = self.get(from, to) {
            return Some(vec![direct]);
        }
        if from != "en" && to != "en" {
            return Some(vec![self.get(from, "en")?, self.get("en", to)?]);
        }
        None
    }

    /// GET /packs/catalog öğeleri (files alanı olmadan, installed ile).
    pub fn catalog_view(&self, refresh: bool) -> Result<Vec<Value>> {
        let catalog = self.catalog(refresh)?;
        Ok(catalog
            .iter()
            .map(|c| {
                json!({ "id": c.id, "from": c.from, "to": c.to, "version": c.version,
                        "experimental": c.experimental, "size": c.size,
                        "installed": self.get(&c.from, &c.to).is_some() })
            })
            .collect())
    }

    fn catalog(&self, refresh: bool) -> Result<Arc<Vec<Entry>>> {
        if !refresh {
            if let Some((c, at)) = lock(&self.catalog).as_ref() {
                if at.elapsed() < CATALOG_TTL {
                    return Ok(c.clone());
                }
            }
        }
        match self.fetch_catalog() {
            Ok(entries) => {
                let entries = Arc::new(entries);
                *lock(&self.catalog) = Some((entries.clone(), Instant::now()));
                Ok(entries)
            }
            // Yenileme başarısızsa eldeki eski katalog kullanılır.
            Err(e) => lock(&self.catalog).as_ref().map(|(c, _)| c.clone()).ok_or_else(|| {
                AppError::new(502, "catalog_failed", format!("Paket kataloğu alınamadı (internet gerekli): {e}"))
            }),
        }
    }

    fn fetch_catalog(&self) -> std::result::Result<Vec<Entry>, String> {
        let get = |url: &str| {
            let res = self.http.request("GET", url, &[], None, CATALOG_TIMEOUT)?;
            if !res.ok() {
                return Err(format!("HTTP {}", res.status));
            }
            res.json()
        };
        let server = get(&format!("{RS_BASE}/"))?;
        let records = get(RS_RECORDS)?;
        let base = server["capabilities"]["attachments"]["base_url"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Ek dosya adresi alınamadı")?;
        build_catalog(records["data"].as_array().map_or(&[], Vec::as_slice), base)
    }

    pub fn status(&self) -> Value {
        let state = lock(&self.state);
        let installed: Vec<Value> = state
            .packs
            .iter()
            .map(|p| json!({ "id": p.id, "from": p.from, "to": p.to, "version": p.version, "source": p.source }))
            .collect();
        let installing: Vec<Value> = state.progress.iter().map(Progress::json).collect();
        json!({ "installed": installed, "installing": installing })
    }

    /// Aynı id için eşzamanlı çağrılar tek indirmeyi paylaşır. "pack-progress" ve "packs" yayınlar.
    pub fn install(&self, from: &str, to: &str) -> Result<Pack> {
        if !is_lang(from) || !is_lang(to) {
            return Err(AppError::bad_request("Geçersiz dil kodu"));
        }
        let id = pair_id(from, to);
        let (flight, leading) = {
            let mut installing = lock(&self.installing);
            match installing.get(&id) {
                Some(f) => (f.clone(), false),
                None => {
                    let f = Arc::new(Flight::default());
                    installing.insert(id.clone(), f.clone());
                    (f, true)
                }
            }
        };
        if !leading {
            let mut result = lock(&flight.result);
            loop {
                if let Some(r) = result.as_ref() {
                    return r.clone();
                }
                result = flight.done.wait(result).unwrap_or_else(|e| e.into_inner());
            }
        }
        let leader = Leader { manager: self, id: &id, flight };
        let result = self.install_now(&id);
        *lock(&leader.flight.result) = Some(result.clone());
        result
    }

    fn install_now(&self, id: &str) -> Result<Pack> {
        let catalog = self.catalog(false)?;
        let entry = catalog
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| AppError::new(404, "pack_not_found", format!("Katalogda {id} paketi yok")))?;

        let dir = self.packs_dir.join(id);
        let tmp = self.packs_dir.join(format!(".{id}.partial"));
        remove_path(&tmp)?;
        fs::create_dir_all(&tmp)?;
        let partial = Partial(tmp);

        let mut progress = Progress { id: id.into(), received: 0, total: entry.size };
        lock(&self.state).progress.push(progress.clone());
        self.bus.emit("pack-progress", progress.json());

        let failed = |e: String| AppError::new(502, "download_failed", format!("{id} indirilemedi: {e}"));
        self.download_all(entry, &partial.0, &mut progress).map_err(failed)?;

        let pack = {
            let mut state = lock(&self.state);
            remove_path(&dir)
                .and_then(|()| fs::rename(&partial.0, &dir))
                .map_err(|e| failed(e.to_string()))?;
            let pack = read_pack_dir(&dir, "mozilla")?;
            upsert(&mut state.packs, pack.clone());
            self.save(&state.packs)?;
            // "packs" olayında biten indirme artık "installing" altında görünmesin.
            state.progress.retain(|p| p.id != id);
            pack
        };
        self.bus.emit("packs", self.status());
        Ok(pack)
    }

    fn download_all(&self, entry: &Entry, tmp: &Path, progress: &mut Progress) -> std::result::Result<(), String> {
        let mut last = (Instant::now(), progress.received);
        let result = entry.files.iter().try_for_each(|(_, file)| {
            self.download(file, &tmp.join(&file.name), |n| {
                progress.received += n;
                if let Some(p) = lock(&self.state).progress.iter_mut().find(|p| p.id == progress.id) {
                    p.received = progress.received;
                }
                if last.0.elapsed() >= PROGRESS_INTERVAL {
                    last = (Instant::now(), progress.received);
                    self.bus.emit("pack-progress", progress.json());
                }
            })
        });
        // Son durum hız sınırına takılmadan (hata olsa da) yayınlanır.
        if progress.received != last.1 {
            self.bus.emit("pack-progress", progress.json());
        }
        result?;

        let files: Map<String, Value> = entry.files.iter().map(|(t, f)| (t.clone(), f.name.clone().into())).collect();
        write_json_atomic(
            &tmp.join("pack.json"),
            &json!({ "from": entry.from, "to": entry.to, "version": entry.version, "source": "mozilla", "files": files }),
        )
        .map_err(|e| e.message)
    }

    /// Akışla diske yazar ve sha256 doğrular.
    fn download(&self, file: &RemoteFile, dest: &Path, mut on_chunk: impl FnMut(u64)) -> std::result::Result<(), String> {
        let mut res = self.http.request("GET", &file.url, &[], None, DOWNLOAD_TIMEOUT)?;
        if !res.ok() {
            return Err(format!("HTTP {} ({})", res.status, file.name));
        }
        let mut out = fs::File::create(dest).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match res.body.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            };
            hash.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            on_chunk(n as u64);
        }
        let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if !file.sha256.is_empty() && digest != file.sha256 {
            return Err(format!("{} doğrulanamadı (sha256 uyuşmuyor)", file.name));
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<Value> {
        {
            let mut state = lock(&self.state);
            let i = state
                .packs
                .iter()
                .position(|p| p.id == id)
                .ok_or_else(|| AppError::new(404, "pack_not_found", format!("{id} paketi kurulu değil")))?;
            let pack = state.packs.remove(i);
            // Yalnızca kendi paket klasörümüzdekileri sileriz; başka yerdeki özel paketlerin yalnızca kaydı kaldırılır.
            if let Some(target) = self.owned_dir(&pack.dir) {
                remove_path(&target)?;
            }
            self.save(&state.packs)?;
        }
        self.bus.emit("packs", self.status());
        Ok(json!({ "id": id, "removed": true }))
    }

    /// `dir` gerçekten packs_dir'in altındaysa (".." ve ara sembolik bağlantılar çözülerek) silinecek yolu verir.
    fn owned_dir(&self, dir: &Path) -> Option<PathBuf> {
        let base = fs::canonicalize(&self.packs_dir).ok()?;
        // Son bileşen çözülmez: bağlantıysa hedefi değil kendisi silinir. ".." ile biten yolda file_name yoktur.
        let target = fs::canonicalize(dir.parent()?).ok()?.join(dir.file_name()?);
        (target != base && target.starts_with(&base)).then_some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Response;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc,
    };

    fn rec(from: &str, to: &str, kind: &str, version: &str, filter: &str) -> Value {
        json!({ "fromLang": from, "toLang": to, "fileType": kind, "version": version, "name": format!("{kind}.{from}{to}"),
                "filter_expression": filter,
                "attachment": { "filename": format!("{kind}.{from}{to}.bin"), "location": format!("x/{kind}-{version}.bin"),
                                "hash": "h", "size": 10 } })
    }
    fn full_set(from: &str, to: &str, version: &str, filter: &str) -> Vec<Value> {
        ["model", "lex", "vocab"].iter().map(|t| rec(from, to, t, version, filter)).collect()
    }

    #[test]
    fn surum_karsilastirma() {
        assert!(compare_versions("2.0", "1.9").is_gt());
        assert!(compare_versions("2.0a1", "2.0").is_lt());
        assert!(compare_versions("2.0a1", "2.0b1").is_lt());
        assert!(compare_versions("2.1a1", "2.0").is_gt());
        assert!(compare_versions("1.0", "1.0").is_eq());
        assert!(compare_versions("bozuk", "0.0a").is_eq());
    }

    #[test]
    fn katalog_secimi() {
        let records: Vec<Value> = [
            full_set("en", "tr", "1.0", ""),
            full_set("en", "tr", "2.0", "env.channel == 'default' || env.channel == 'nightly'"),
            vec![rec("en", "tr", "model", "3.0", "")],
            full_set("de", "en", "1.0", ""),
            full_set("de", "en", "2.1", "env.appinfo.OS != 'Android' || env.channel != 'release'"),
            full_set("fr", "en", "1.0", "env.appinfo.OS == 'Android' "),
        ]
        .concat();
        let cat = build_catalog(&records, "https://cdn.example/").unwrap();
        let ids: Vec<String> = cat.iter().map(|c| format!("{}@{}", c.id, c.version)).collect();
        assert_eq!(ids, ["de-en@2.1", "en-tr@1.0"]);
        assert_eq!(cat[1].files[0].1.url, "https://cdn.example/x/model-1.0.bin");
        assert!(!cat[1].experimental);
        assert_eq!(cat[1].size, 30);
    }

    #[test]
    fn katalog_sozlukler_siralama_ve_kotu_adlar() {
        let mut records: Vec<Value> = ["model", "lex", "srcvocab", "trgvocab"].iter().map(|t| rec("en", "ja", t, "2.3", "")).collect();
        records.extend(full_set("zh-Hans", "en", "1.0", ""));
        records.extend(full_set("zh", "en", "1.0", ""));
        for bad in ["../kacis", "a/b", "..", "x..y", "pack.json"] {
            let mut set = full_set("de", "en", "1.0", "");
            set[0]["attachment"]["filename"] = bad.into();
            let cat = build_catalog(&set, "https://cdn.example/").unwrap();
            assert!(cat.is_empty(), "{bad} reddedilmeli");
        }
        let cat = build_catalog(&records, "https://cdn.example/").unwrap();
        assert_eq!(cat.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["en-ja", "zh-en", "zh-Hans-en"]);
        assert_eq!(cat[0].files.len(), 4);
    }

    #[test]
    fn paket_kimligi() {
        let pair = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(parse_pair_id("en-tr"), pair("en", "tr"));
        assert_eq!(parse_pair_id("en-zh-Hans"), pair("en", "zh-Hans"));
        assert_eq!(parse_pair_id("zh-Hant-en"), pair("zh-Hant", "en"));
        assert_eq!(parse_pair_id("en"), None);
        assert_eq!(parse_pair_id("../etc"), None);
        assert_eq!(parse_pair_id("en-tr\n"), None);
    }

    #[derive(Default)]
    struct Fake {
        records: Mutex<Vec<Value>>,
        files: Mutex<HashMap<String, Vec<u8>>>,
        offline: AtomicBool,
        panic_on_file: AtomicBool,
        catalog_calls: AtomicUsize,
        file_calls: AtomicUsize,
        /// Doluysa ilk dosya isteği bir sinyal gelene kadar bekler.
        gate: Mutex<Option<mpsc::Receiver<()>>>,
    }
    /// Gövdeyi tek bayt tek bayt verir (çok sayıda parça).
    struct Trickle(io::Cursor<Vec<u8>>);
    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }
    impl HttpClient for Fake {
        fn request(&self, _m: &str, url: &str, _h: &[(&str, &str)], _b: Option<&[u8]>, _t: Duration) -> std::result::Result<Response, String> {
            if self.offline.load(SeqCst) {
                return Err("ağ yok".into());
            }
            let ok = |body: Vec<u8>| Ok(Response { status: 200, body: Box::new(Trickle(io::Cursor::new(body))) });
            if url == format!("{RS_BASE}/") {
                self.catalog_calls.fetch_add(1, SeqCst);
                return ok(json!({ "capabilities": { "attachments": { "base_url": "https://cdn.example/" } } }).to_string().into_bytes());
            }
            if url == RS_RECORDS {
                return ok(json!({ "data": *lock(&self.records) }).to_string().into_bytes());
            }
            self.file_calls.fetch_add(1, SeqCst);
            if let Some(gate) = lock(&self.gate).take() {
                let _ = gate.recv_timeout(Duration::from_secs(10));
            }
            assert!(!self.panic_on_file.load(SeqCst), "sahte panic");
            match lock(&self.files).get(url) {
                Some(b) => ok(b.clone()),
                None => Ok(Response { status: 404, body: Box::new(io::empty()) }),
            }
        }
    }
    /// İndirilebilir bir en-de paketi sunan sahte sunucu.
    fn fake() -> Arc<Fake> {
        let fake = Fake::default();
        for kind in ["model", "lex", "vocab"] {
            let body = kind.repeat(1000).into_bytes();
            let mut r = rec("en", "de", kind, "1.0", "");
            r["attachment"]["hash"] = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect::<String>().into();
            r["attachment"]["size"] = body.len().into();
            lock(&fake.records).push(r);
            lock(&fake.files).insert(format!("https://cdn.example/x/{kind}-1.0.bin"), body);
        }
        Arc::new(fake)
    }

    struct Env {
        tmp: tempfile::TempDir,
        bus: Arc<EventBus>,
    }
    impl Env {
        fn new() -> Self {
            Self { tmp: tempfile::tempdir().unwrap(), bus: Arc::default() }
        }
        fn packs_dir(&self) -> PathBuf {
            self.tmp.path().join("data/packs")
        }
        fn packs_file(&self) -> PathBuf {
            self.tmp.path().join("config/packs.json")
        }
        fn load(&self, http: Arc<Fake>) -> Arc<PackManager> {
            PackManager::load(self.packs_file(), self.packs_dir(), self.bus.clone(), http).unwrap()
        }
        fn write_pack(&self, dir: &Path, from: &str, to: &str) {
            fs::create_dir_all(dir).unwrap();
            for f in ["m.bin", "l.bin", "v.spm"] {
                fs::write(dir.join(f), "x").unwrap();
            }
            let meta = json!({ "from": from, "to": to, "files": { "model": "m.bin", "lex": "l.bin", "vocab": "v.spm" } });
            fs::write(dir.join("pack.json"), meta.to_string()).unwrap();
        }
        fn register(&self, dirs: &[&Path]) {
            let list: Vec<Value> = dirs.iter().map(|d| json!({ "dir": d })).collect();
            write_json_atomic(&self.packs_file(), &json!({ "packs": list })).unwrap();
        }
    }

    #[test]
    fn yukleme_sira_bicim_ve_pivot() {
        let env = Env::new();
        let outside = env.tmp.path().join("ozel");
        env.write_pack(&outside, "de", "en");
        env.write_pack(&env.packs_dir().join("b"), "en", "tr");
        env.write_pack(&env.packs_dir().join("a"), "en", "fr");
        env.write_pack(&env.packs_dir().join(".gizli"), "en", "es");
        fs::create_dir_all(env.packs_dir().join("bos")).unwrap();
        env.register(&[&outside, &env.tmp.path().join("yok")]);
        let m = env.load(fake());
        assert_eq!(m.list().iter().map(|p| p.id.clone()).collect::<Vec<_>>(), ["de-en", "en-fr", "en-tr"]);
        assert_eq!(
            m.status().to_string(),
            concat!(
                r#"{"installed":[{"id":"de-en","from":"de","to":"en","version":"custom","source":"custom"},"#,
                r#"{"id":"en-fr","from":"en","to":"fr","version":"custom","source":"custom"},"#,
                r#"{"id":"en-tr","from":"en","to":"tr","version":"custom","source":"custom"}],"installing":[]}"#
            )
        );
        let saved = fs::read_to_string(env.packs_file()).unwrap();
        let expected = format!(
            "{{\n  \"packs\": [\n    {{\n      \"id\": \"de-en\",\n      \"from\": \"de\",\n      \"to\": \"en\",\n      \"version\": \"custom\",\n      \"source\": \"custom\",\n      \"dir\": \"{}\"\n    }},",
            outside.display()
        );
        assert!(saved.starts_with(&expected), "{saved}");
        assert!(saved.ends_with("}\n"));
        let route: Vec<String> = m.route("de", "tr").unwrap().into_iter().map(|p| p.id).collect();
        assert_eq!(route, ["de-en", "en-tr"]);
        assert!(m.route("tr", "de").is_none());
        assert!(m.route("tr", "tr").unwrap().is_empty());
        assert_eq!(m.source_languages(), ["de", "en"]);
    }

    #[test]
    fn pack_json_dogrulama() {
        let env = Env::new();
        let dir = env.tmp.path().join("p");
        env.write_pack(&dir, "en", "tr");
        let check = |meta: Value| {
            fs::write(dir.join("pack.json"), meta.to_string()).unwrap();
            read_pack_dir(&dir, "custom")
        };
        let files = json!({ "model": "m.bin", "lex": "l.bin", "vocab": "v.spm" });
        assert!(check(json!({ "from": "EN", "to": "tr", "files": files })).unwrap_err().message.contains("dil kodu"));
        assert!(check(json!({ "from": "en", "to": "tr", "files": { "model": "m.bin" } })).unwrap_err().message.contains("olmalı"));
        for bad in ["../p/m.bin", "..", "."] {
            let e = check(json!({ "from": "en", "to": "tr", "files": { "model": bad, "lex": "l.bin", "vocab": "v.spm" } })).unwrap_err();
            assert_eq!(e.message, "pack.json: model dosya adı klasör içermemeli");
        }
        assert!(check(json!({ "from": "en", "to": "tr", "files": { "model": "yok", "lex": "l.bin", "vocab": "v.spm" } })).is_err());
        let p = check(json!({ "from": "en", "to": "zh-Hans", "version": 2.0, "files": files, "config": { "a": 1 } })).unwrap();
        assert_eq!((p.id.as_str(), p.version.as_str(), p.config.len()), ("en-zh-Hans", "2", 1));
        assert!(read_pack_dir(Path::new("goreli"), "custom").unwrap_err().message.contains("mutlak"));
    }

    #[test]
    fn kurulum_ve_olaylar() {
        let env = Env::new();
        let http = fake();
        let m = env.load(http.clone());
        assert_eq!(m.catalog_view(false).unwrap()[0].to_string(),
            r#"{"id":"en-de","from":"en","to":"de","version":"1.0","experimental":false,"size":13000,"installed":false}"#);
        let rx = env.bus.subscribe();
        let started = Instant::now();
        let pack = m.install("en", "de").unwrap();
        let elapsed = started.elapsed();
        assert_eq!((pack.id.as_str(), pack.source.as_str()), ("en-de", "mozilla"));
        assert_eq!(fs::read(pack.dir.join("model.ende.bin")).unwrap().len(), 5000);
        assert!(!env.packs_dir().join(".en-de.partial").exists());
        assert!(fs::read_to_string(pack.dir.join("pack.json")).unwrap().contains("\"source\": \"mozilla\""));
        let events: Vec<_> = rx.try_iter().collect();
        let progress: Vec<&Value> = events.iter().filter(|e| e.0 == "pack-progress").map(|e| &e.1).collect();
        assert_eq!(progress.first().unwrap().to_string(), r#"{"id":"en-de","received":0,"total":13000}"#);
        assert_eq!(progress.last().unwrap()["received"], 13000);
        assert!(progress.len() as u128 <= elapsed.as_millis() / 100 + 2);
        let last = events.last().unwrap();
        assert_eq!(last.0, "packs");
        assert_eq!(last.1["installing"], json!([]));
        assert_eq!(m.catalog_view(false).unwrap()[0]["installed"], true);
        assert_eq!(env.load(http).list().len(), 1);
    }

    #[test]
    fn katalog_onbellegi() {
        let env = Env::new();
        let http = fake();
        let m = env.load(http.clone());
        http.offline.store(true, SeqCst);
        let e = m.catalog_view(false).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (502, "catalog_failed"));
        assert_eq!(e.message, "Paket kataloğu alınamadı (internet gerekli): ağ yok");
        http.offline.store(false, SeqCst);
        m.catalog_view(false).unwrap();
        m.catalog_view(false).unwrap();
        assert_eq!(http.catalog_calls.load(SeqCst), 1);
        m.catalog_view(true).unwrap();
        assert_eq!(http.catalog_calls.load(SeqCst), 2);
        // Süresi dolmuş katalog, yenileme başarısızsa kullanılmaya devam eder.
        if let Some(old) = Instant::now().checked_sub(CATALOG_TTL) {
            lock(&m.catalog).as_mut().unwrap().1 = old;
            m.catalog_view(false).unwrap();
            assert_eq!(http.catalog_calls.load(SeqCst), 3);
        }
        http.offline.store(true, SeqCst);
        assert_eq!(m.catalog_view(true).unwrap().len(), 1);
    }

    #[test]
    fn kurulum_hatalari_yarim_klasor_birakmaz() {
        let env = Env::new();
        let http = fake();
        let m = env.load(http.clone());
        assert_eq!(m.install("../x", "de").unwrap_err().message, "Geçersiz dil kodu");
        let e = m.install("en", "fr").unwrap_err();
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (404, "pack_not_found", "Katalogda en-fr paketi yok"));
        lock(&http.files).insert("https://cdn.example/x/lex-1.0.bin".into(), b"bozuk".to_vec());
        let e = m.install("en", "de").unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (502, "download_failed"));
        assert_eq!(e.message, "en-de indirilemedi: lex.ende.bin doğrulanamadı (sha256 uyuşmuyor)");
        lock(&http.files).clear();
        assert_eq!(m.install("en", "de").unwrap_err().message, "en-de indirilemedi: HTTP 404 (model.ende.bin)");
        assert_eq!(fs::read_dir(env.packs_dir()).unwrap().count(), 0);
        assert_eq!(m.status(), json!({ "installed": [], "installing": [] }));
    }

    /// İki eşzamanlı kurulum: ilki ağda bekletilirken ikincisi aynı indirmeye katılır.
    fn concurrent(env: &Env, http: &Arc<Fake>) -> Vec<std::thread::Result<Result<Pack>>> {
        let m = env.load(http.clone());
        let (open, gate) = mpsc::channel();
        *lock(&http.gate) = Some(gate);
        let results = std::thread::scope(|s| {
            let first = s.spawn(|| m.install("en", "de"));
            while http.file_calls.load(SeqCst) == 0 {
                std::thread::yield_now();
            }
            // İndirme sürerken paket kilidi serbest.
            assert_eq!(m.status()["installing"][0]["id"], "en-de");
            let second = s.spawn(|| m.install("en", "de"));
            // İkinci çağrı uçuşa katılınca Arc sayısı artar: harita + yürüten + bekleyen.
            while lock(&m.installing).get("en-de").map_or(0, Arc::strong_count) < 3 {
                std::thread::yield_now();
            }
            open.send(()).unwrap();
            vec![first.join(), second.join()]
        });
        assert!(lock(&m.installing).is_empty());
        assert_eq!(m.status()["installing"], json!([]));
        assert!(!env.packs_dir().join(".en-de.partial").exists());
        results
    }

    #[test]
    fn eszamanli_kurulum_tek_indirme() {
        let (env, http) = (Env::new(), fake());
        for r in concurrent(&env, &http) {
            assert_eq!(r.unwrap().unwrap().id, "en-de");
        }
        assert_eq!(http.file_calls.load(SeqCst), 3);
    }

    #[test]
    fn eszamanli_kurulumda_hata_paylasilir() {
        let (env, http) = (Env::new(), fake());
        lock(&http.files).clear();
        for r in concurrent(&env, &http) {
            assert_eq!(r.unwrap().unwrap_err().code, "download_failed");
        }
        assert_eq!(http.file_calls.load(SeqCst), 1);
    }

    #[test]
    fn panic_bekleyenleri_asili_birakmaz() {
        let (env, http) = (Env::new(), fake());
        http.panic_on_file.store(true, SeqCst);
        let mut results = concurrent(&env, &http);
        assert_eq!(results.pop().unwrap().unwrap().unwrap_err().status, 500);
        assert!(results.pop().unwrap().is_err());
    }

    #[test]
    fn silme_yalniz_packs_dir_altinda() {
        let env = Env::new();
        let root = env.packs_dir();
        let inside = root.join("icerde");
        let outside = env.tmp.path().join("disarida");
        let escape = env.tmp.path().join("kacis");
        let via_link = env.tmp.path().join("baglanti-hedefi");
        env.write_pack(&inside, "en", "tr");
        env.write_pack(&outside, "de", "en");
        env.write_pack(&escape, "fr", "en");
        env.write_pack(&via_link.join("alt"), "es", "en");
        std::os::unix::fs::symlink(&via_link, root.join("link")).unwrap();
        // packs_dir'in kendisi de paket gibi kaydedilmiş olsun.
        env.write_pack(&root, "it", "en");
        env.register(&[&inside, &outside, &root.join("../../kacis"), &root.join("link/alt"), &root, &root.join("icerde/..")]);
        let m = env.load(fake());
        let rx = env.bus.subscribe();
        for id in ["de-en", "fr-en", "es-en", "it-en"] {
            assert_eq!(m.remove(id).unwrap(), json!({ "id": id, "removed": true }));
        }
        assert!(outside.exists() && escape.exists() && via_link.join("alt/pack.json").exists());
        assert!(inside.join("pack.json").exists() && root.join("pack.json").exists());
        assert_eq!(m.remove("en-tr").unwrap()["removed"], true);
        assert!(!inside.exists() && root.exists());
        assert_eq!(rx.try_iter().filter(|e| e.0 == "packs").count(), 5);
        let e = m.remove("en-tr").unwrap_err();
        assert_eq!((e.status, e.code.as_str(), e.message.as_str()), (404, "pack_not_found", "en-tr paketi kurulu değil"));
    }
}
