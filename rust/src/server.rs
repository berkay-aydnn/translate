//! Eski Node karşılığı (git b324596): daemon/src/server.js — iş parçacığı başına bağlantı, httparse, SSE.
//!
//! Yalnızca 127.0.0.1'de dinleyen JSON HTTP API + Server-Sent Events. Tarayıcıdaki web sayfalarının bu API'yi
//! kullanamaması için Origin başlığı olan istekler ve beklenmeyen Host başlıkları reddedilir (DNS rebinding / CSRF).
//!
//! HTTP katmanı (ayrıştırma, rota, hata, SSE) uygulamadan bağımsızdır: eşleşen istek bir `Handler`'a verilir.
use crate::{config::Config, engine::Engine, events::{Event, EventBus}, history::History, ocr::OcrBridge, packs::PackManager, plugin_host::PluginHost, plugins::PluginManager, paths::Paths, shortcuts::Shortcuts, translator::Translator};
use crate::error::{AppError, Result};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    os::fd::{AsRawFd, RawFd},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;

pub struct App {
    pub paths: Paths,
    pub port: u16,
    pub config: Arc<Config>,
    pub packs: Arc<PackManager>,
    pub engine: Arc<Engine>,
    pub history: Arc<History>,
    pub plugins: Arc<PluginManager>,
    pub plugin_host: Arc<PluginHost>,
    pub ocr: OcrBridge,
    pub shortcuts: Shortcuts,
    pub translator: Translator,
    pub bus: Arc<EventBus>,
    pub shutdown: Box<dyn Fn(&str) + Send + Sync>,
}

const API_VERSION: u32 = 1;
const MAX_BODY: usize = 1024 * 1024;
const MAX_HEAD: usize = 16 * 1024;
const MAX_HEADERS: usize = 100;
const CONN_STACK: usize = 1024 * 1024;

/// Kapanış başladığında yeni bağlantılar kabul edilmez (JS: `server.close()`).
static CLOSING: AtomicBool = AtomicBool::new(false);

pub(crate) fn stop_accepting() {
    CLOSING.store(true, Ordering::SeqCst);
}

/// Sürecin başlangıç anı; `uptimeSeconds` bundan hesaplanır.
pub(crate) fn started() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

pub fn serve(listener: TcpListener, app: Arc<App>) {
    started();
    // İlk istekten önce abone ol: hiçbir olay kaçmasın.
    let events = app.bus.subscribe();
    let port = app.port;
    let server = Server::new(port, Arc::new(move |call| dispatch(&app, call)), Limits::default());
    server.forward(events);
    server.run(listener);
}

// ───────────────────────────── Rotalar ─────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum Route {
    Health,
    Status,
    ConfigGet,
    ConfigPatch,
    Translate,
    TranslateSelection,
    OcrTranslate,
    Selection,
    Clipboard,
    HistoryGet,
    HistoryDelete,
    Packs,
    Catalog,
    PackInstall,
    PackRemove(String),
    Plugins,
    PluginPatch(String),
    Shortcuts,
    ShortcutCheck,
    ShortcutPatch(String),
    OcrLanguages,
    Shutdown,
}

/// Eşleşen istek. `body`: POST/PATCH için ayrıştırılmış JSON (boş gövde `{}`), diğerlerinde `null`.
#[derive(Debug)]
struct Call {
    route: Route,
    body: Value,
    /// `?refresh=1`
    refresh: bool,
    client: Client,
}

/// İsteği yapan bağlantı; işleyici çalıştığı sürece açıktır.
#[derive(Debug)]
struct Client(RawFd);

impl Client {
    /// İstemci bağlantıyı kapattı mı? Engellemez, veri tüketmez.
    fn gone(&self) -> bool {
        let mut byte = 0u8;
        // SAFETY: tek baytlık geçerli tampon; bağlantı işleyici bitene kadar kapatılmaz.
        let n = unsafe { libc::recv(self.0, std::ptr::from_mut(&mut byte).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        match n {
            0 => true,
            n if n > 0 => false,
            _ => !matches!(io::Error::last_os_error().kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted),
        }
    }
}

type Handler = Arc<dyn Fn(Call) -> Result<Value> + Send + Sync>;

/// `^/v1/packs/([A-Za-z-]{5,20})$`
fn pack_param(path: &str) -> Option<&str> {
    let id = path.strip_prefix("/v1/packs/")?;
    ((5..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')).then_some(id)
}

/// `^/v1/plugins/([a-z][a-z0-9-]{0,31})$`
fn plugin_param(path: &str) -> Option<&str> {
    let name = path.strip_prefix("/v1/plugins/")?;
    let ok = name.len() <= 32
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then_some(name)
}

/// Yolun desteklediği (yöntem, rota) çiftleri; boşsa uç nokta yoktur.
fn path_routes(path: &str) -> Vec<(&'static str, Route)> {
    let mut found = match path {
        "/v1/health" => vec![("GET", Route::Health)],
        "/v1/status" => vec![("GET", Route::Status)],
        "/v1/config" => vec![("GET", Route::ConfigGet), ("PATCH", Route::ConfigPatch)],
        "/v1/translate" => vec![("POST", Route::Translate)],
        "/v1/translate-selection" => vec![("POST", Route::TranslateSelection)],
        "/v1/ocr-translate" => vec![("POST", Route::OcrTranslate)],
        "/v1/selection" => vec![("GET", Route::Selection)],
        "/v1/clipboard" => vec![("POST", Route::Clipboard)],
        "/v1/history" => vec![("GET", Route::HistoryGet), ("DELETE", Route::HistoryDelete)],
        "/v1/packs" => vec![("GET", Route::Packs), ("POST", Route::PackInstall)],
        "/v1/packs/catalog" => vec![("GET", Route::Catalog)],
        "/v1/plugins" => vec![("GET", Route::Plugins)],
        "/v1/shortcuts" => vec![("GET", Route::Shortcuts)],
        "/v1/shortcuts/check" => vec![("POST", Route::ShortcutCheck)],
        "/v1/ocr/languages" => vec![("GET", Route::OcrLanguages)],
        "/v1/shutdown" => vec![("POST", Route::Shutdown)],
        _ => Vec::new(),
    };
    // JS'teki regex "catalog" gibi adlarla da eşleşir; aynen korunur.
    if let Some(id) = pack_param(path) {
        found.push(("DELETE", Route::PackRemove(id.into())));
    }
    if let Some(name) = plugin_param(path) {
        found.push(("PATCH", Route::PluginPatch(name.into())));
    }
    if let Some(id) = path.strip_prefix("/v1/shortcuts/").filter(|id| ["popup", "ocr"].contains(id)) {
        found.push(("PATCH", Route::ShortcutPatch(id.into())));
    }
    found
}

fn find_route(method: &str, path: &str) -> Result<Route> {
    let routes = path_routes(path);
    if routes.is_empty() {
        return Err(AppError::not_found("Bilinmeyen uç nokta"));
    }
    routes
        .into_iter()
        .find(|(m, _)| *m == method)
        .map(|(_, r)| r)
        .ok_or_else(|| AppError::new(405, "method_not_allowed", "Bu yöntem desteklenmiyor"))
}

// ───────────────────────────── Uygulama ─────────────────────────────

fn health() -> Value {
    json!({ "ok": true, "name": "translate-daemon", "version": crate::VERSION, "api": API_VERSION, "pid": std::process::id() })
}

/// /proc/self/statm ikinci alanı (sayfa) → MB (10^6 bayt).
fn rss_mb() -> u64 {
    let pages: u64 = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0);
    // SAFETY: sysconf yan etkisizdir.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
    (pages * page + 500_000) / 1_000_000
}

fn status(app: &App) -> Result<Value> {
    let mut out = Map::new();
    out.insert("version".into(), crate::VERSION.into());
    out.insert("pid".into(), std::process::id().into());
    out.insert("uptimeSeconds".into(), ((started().elapsed().as_millis() as u64 + 500) / 1000).into());
    out.insert("memoryMB".into(), rss_mb().into());
    out.insert("engine".into(), app.config.get().engine.into());
    if let Value::Object(t) = app.translator.status() {
        out.extend(t);
    }
    out.insert("packs".into(), app.packs.list().into_iter().map(|p| Value::from(p.id)).collect());
    let plugins: Map<String, Value> = app
        .plugins
        .list()
        .iter()
        .filter_map(|p| Some((p.get("name")?.as_str()?.to_string(), p.get("enabled")?.clone())))
        .collect();
    out.insert("plugins".into(), plugins.into());
    out.insert("pluginProcesses".into(), app.plugin_host.status());
    out.insert("paths".into(), serde_json::to_value(&app.paths).map_err(|e| AppError::new(500, "error", e.to_string()))?);
    Ok(out.into())
}

fn plugins_view(app: &App) -> Value {
    json!({ "plugins": app.plugins.list(), "processes": app.plugin_host.status() })
}

/// `{ source: 'selection', ...body, text }`
fn selection_request(body: Value, text: String) -> Value {
    let mut req = Map::new();
    req.insert("source".into(), "selection".into());
    if let Value::Object(body) = body {
        req.extend(body);
    }
    req.insert("text".into(), text.into());
    req.into()
}

fn dispatch(app: &Arc<App>, call: Call) -> Result<Value> {
    let body = call.body;
    Ok(match call.route {
        Route::Health => health(),
        Route::Status => status(app)?,
        Route::ConfigGet => app.config.public_view(),
        Route::ConfigPatch => {
            app.config.update(&body)?;
            app.config.public_view()
        }
        Route::Translate => app.translator.translate(&body)?,
        Route::TranslateSelection => {
            let text = crate::platform::read_selection()?;
            if text.is_empty() {
                return Err(AppError::new(400, "no_selection", "Seçili metin bulunamadı. Önce bir metin seçin."));
            }
            app.translator.translate(&selection_request(body, text))?
        }
        Route::OcrTranslate => app.ocr.translate(&body, &|| call.client.gone())?,
        Route::Selection => json!({ "text": crate::platform::read_selection()? }),
        Route::Clipboard => {
            let text = body.get("text").and_then(Value::as_str).ok_or_else(|| AppError::bad_request("text alanı gerekli"))?;
            json!({ "ok": crate::platform::copy_to_clipboard(text) })
        }
        Route::HistoryGet => json!({ "items": app.history.list() }),
        Route::HistoryDelete => {
            app.history.clear();
            app.bus.emit("history", json!({ "items": [] }));
            json!({ "ok": true })
        }
        Route::Packs => app.packs.status(),
        Route::Catalog => json!({ "packs": app.packs.catalog_view(call.refresh)? }),
        Route::PackInstall => {
            let field = |name| body.get(name).and_then(Value::as_str);
            let (Some(from), Some(to)) = (field("from"), field("to")) else {
                return Err(AppError::bad_request("from ve to alanları gerekli"));
            };
            let pack = app.packs.install(from, to)?;
            app.engine.forget(&pack.id);
            json!({ "id": pack.id, "version": pack.version })
        }
        Route::PackRemove(id) => {
            let removed = app.packs.remove(&id)?;
            // Sonra: araya giren bir çeviri silinen modeli belleğe geri getiremesin.
            app.engine.forget(&id);
            removed
        }
        Route::Plugins => plugins_view(app),
        Route::PluginPatch(name) => {
            app.plugins.update(&name, &body)?;
            plugins_view(app)
        }
        Route::Shortcuts => app.shortcuts.view(),
        Route::ShortcutCheck => app.shortcuts.check(&body)?,
        Route::ShortcutPatch(id) => app.shortcuts.update(&id, &body)?,
        Route::OcrLanguages => crate::ocr::languages(&app.plugins),
        Route::Shutdown => {
            let app = app.clone();
            // Yanıt gittikten sonra kapan.
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                (app.shutdown)("api");
            });
            json!({ "ok": true })
        }
    })
}

// ───────────────────────────── SSE yayını ─────────────────────────────

enum Msg {
    Data(Arc<str>),
    /// İstemci bağlantıyı kapattı.
    Closed,
}

#[derive(Default)]
struct Hub {
    clients: Mutex<HashMap<u64, mpsc::SyncSender<Msg>>>,
    next: AtomicU64,
}

impl Hub {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, mpsc::SyncSender<Msg>>> {
        self.clients.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Sınır doluysa `None`.
    fn add(&self, tx: mpsc::SyncSender<Msg>, max: usize) -> Option<u64> {
        let mut clients = self.lock();
        if clients.len() >= max {
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        clients.insert(id, tx);
        Some(id)
    }
    fn remove(&self, id: u64) {
        self.lock().remove(&id);
    }
    /// Engellemez: kuyruğu dolu istemci bu olayı kaçırır.
    fn broadcast(&self, name: &str, data: &Value) {
        let payload: Arc<str> = format!("event: {name}\ndata: {data}\n\n").into();
        self.lock()
            .retain(|_, tx| !matches!(tx.try_send(Msg::Data(payload.clone())), Err(mpsc::TrySendError::Disconnected(_))));
    }
}

// ───────────────────────────── HTTP katmanı ─────────────────────────────

#[derive(Clone, Copy)]
struct Limits {
    /// İstekler arasında (ve bağlantının ilk baytına kadar) boş bekleme.
    idle: Duration,
    /// İlk bayttan başlıkların sonuna kadar toplam süre.
    head: Duration,
    /// Gövdenin tamamı için toplam süre.
    body: Duration,
    /// Tek bir yanıtın / olayın yazılması.
    write: Duration,
    ping: Duration,
    max_connections: usize,
    /// Uzun ömürlü olay akışları bütün bağlantıları doldurup istekleri kilitlemesin.
    max_streams: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(30),
            head: Duration::from_secs(10),
            body: Duration::from_secs(30),
            write: Duration::from_secs(10),
            ping: Duration::from_secs(25),
            max_connections: 64,
            max_streams: 32,
        }
    }
}

struct Server {
    port: u16,
    handler: Handler,
    limits: Limits,
    hub: Arc<Hub>,
    active: AtomicUsize,
}

/// Bağlantı yuvası; iş parçacığı nasıl biterse bitsin geri verilir.
struct Slot(Arc<Server>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Server {
    fn new(port: u16, handler: Handler, limits: Limits) -> Arc<Self> {
        Arc::new(Self { port, handler, limits, hub: Arc::default(), active: AtomicUsize::new(0) })
    }

    /// Bus olaylarını SSE istemcilerine dağıtır.
    fn forward(&self, events: mpsc::Receiver<Event>) {
        let hub = self.hub.clone();
        let spawned = thread::Builder::new().name("sse-hub".into()).stack_size(CONN_STACK).spawn(move || {
            for (name, data) in events {
                hub.broadcast(&name, &data);
            }
        });
        if let Err(e) = spawned {
            eprintln!("[sunucu] olay iş parçacığı açılamadı: {e}");
        }
    }

    fn run(self: Arc<Self>, listener: TcpListener) {
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    // EMFILE gibi geçici hatalarda döngü işlemciyi yakmasın.
                    eprintln!("[sunucu] bağlantı kabul edilemedi: {e}");
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            if CLOSING.load(Ordering::SeqCst) {
                continue;
            }
            if self.active.fetch_add(1, Ordering::SeqCst) >= self.limits.max_connections {
                self.active.fetch_sub(1, Ordering::SeqCst);
                reject_busy(stream);
                continue;
            }
            let slot = Slot(self.clone());
            let spawned = thread::Builder::new().name("http".into()).stack_size(CONN_STACK).spawn(move || {
                let server = slot.0.clone();
                Conn { stream, buf: Vec::new() }.serve(&server);
                drop(slot);
            });
            if let Err(e) = spawned {
                eprintln!("[sunucu] iş parçacığı açılamadı: {e}");
            }
        }
    }

    fn host_allowed(&self, host: &str) -> bool {
        ["127.0.0.1", "localhost", "[::1]"].iter().any(|name| host == format!("{name}:{}", self.port))
    }
}

fn error_body(err: &AppError) -> Value {
    json!({ "error": { "code": err.code, "message": err.message } })
}

fn response_bytes(status: u16, body: &Value, keep: bool, head_only: bool) -> Vec<u8> {
    let body = body.to_string();
    let mut out = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: {}\r\n\r\n",
        reason(status),
        body.len(),
        if keep { "keep-alive" } else { "close" },
    )
    .into_bytes();
    if !head_only {
        out.extend_from_slice(body.as_bytes());
    }
    out
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Payload Too Large",
        417 => "Expectation Failed",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    }
}

fn busy() -> AppError {
    AppError::new(503, "busy", "Sunucu meşgul; birazdan yeniden deneyin")
}

/// Kabul iş parçacığında çalışır; bu yüzden bekleme süreleri çok kısadır.
fn reject_busy(mut stream: TcpStream) {
    let short = Some(Duration::from_millis(100));
    let _ = stream.set_write_timeout(short);
    let _ = stream.set_read_timeout(short);
    let _ = stream.write_all(&response_bytes(503, &error_body(&busy()), false, false));
    let _ = stream.shutdown(Shutdown::Write);
    // Okunmamış veriyle kapatmak RST üretir ve yanıt kaybolabilir.
    let _ = stream.read(&mut [0; 4096]);
}

struct Head {
    method: String,
    target: String,
    version: u8,
    /// Adlar küçük harfli.
    headers: Vec<(String, String)>,
}

impl Head {
    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers.iter().filter(move |(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn keep_alive(&self) -> bool {
        let has = |token: &str| self.all("connection").flat_map(|v| v.split(',')).any(|t| t.trim().eq_ignore_ascii_case(token));
        !has("close") && (self.version >= 1 || has("keep-alive"))
    }

    fn framing(&self) -> Result<Framing> {
        let te: Vec<&str> = self.all("transfer-encoding").collect();
        let cl: Vec<&str> = self.all("content-length").collect();
        let bad = || AppError::bad_request("Geçersiz istek: gövde uzunluğu belirsiz");
        if !te.is_empty() {
            if !cl.is_empty() || self.version == 0 || te.len() != 1 || !te[0].eq_ignore_ascii_case("chunked") {
                return Err(bad());
            }
            return Ok(Framing::Chunked);
        }
        match cl.as_slice() {
            [] => Ok(Framing::Empty),
            [v] if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => Ok(match v.parse::<u64>() {
                Ok(0) => Framing::Empty,
                // u64'e sığmayan değer de "çok büyük"tür.
                n => Framing::Length(n.unwrap_or(u64::MAX)),
            }),
            _ => Err(bad()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Framing {
    Empty,
    Length(u64),
    Chunked,
}

fn too_large() -> AppError {
    AppError::new(413, "too_large", "İstek gövdesi çok büyük")
}

/// İstek okunurken oluşan sorun.
enum Fail {
    /// Yanıtlanacak bir şey yok (istemci gitti ya da boşta süresi doldu).
    Gone,
    /// Hata yanıtı gönderilip bağlantı kapatılır.
    Reply(AppError),
}

impl From<AppError> for Fail {
    fn from(e: AppError) -> Self {
        Fail::Reply(e)
    }
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::TimedOut {
            Fail::Reply(AppError::new(408, "timeout", "İstek zaman aşımına uğradı"))
        } else {
            Fail::Gone
        }
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

fn timed_out(e: io::Error) -> io::Error {
    if e.kind() == io::ErrorKind::WouldBlock {
        io::ErrorKind::TimedOut.into()
    } else {
        e
    }
}

/// Toplam süre sınırıyla yazar: damla damla okuyan istemci iş parçacığını tutamaz.
fn write_deadline(stream: &mut TcpStream, mut data: &[u8], limit: Duration) -> io::Result<()> {
    let deadline = Instant::now() + limit;
    while !data.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        match stream.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(timed_out(e)),
        }
    }
    Ok(())
}

struct Conn {
    stream: TcpStream,
    /// Okunmuş ama henüz tüketilmemiş baytlar (pipelining).
    buf: Vec<u8>,
}

impl Conn {
    fn serve(mut self, server: &Server) {
        let _ = self.stream.set_nodelay(true);
        loop {
            match self.request(server) {
                Ok(true) => {}
                Ok(false) => return,
                Err(Fail::Gone) => return,
                Err(Fail::Reply(err)) => {
                    let _ = self.reply(server, err.status, &error_body(&err), false, false);
                    return;
                }
            }
        }
    }

    /// Tek istek işler. `Ok(true)`: bağlantı açık kalır.
    fn request(&mut self, server: &Server) -> std::result::Result<bool, Fail> {
        let head = self.read_head(&server.limits)?;
        let framing = head.framing()?;
        let head_only = head.method == "HEAD";
        let keep = head.keep_alive();
        // Gövde okunmadan reddedilen istekte bağlantı yeniden kullanılamaz.
        let keep_unread = keep && framing == Framing::Empty;

        let hosts: Vec<&str> = head.all("host").collect();
        if hosts.len() > 1 {
            return Err(AppError::bad_request("Geçersiz istek: birden çok Host başlığı").into());
        }
        if head.all("origin").next().is_some() || !hosts.first().is_some_and(|h| server.host_allowed(h)) {
            let err = AppError::new(403, "forbidden", "Yalnızca yerel istemciler kabul edilir");
            return self.reply(server, 403, &error_body(&err), keep_unread, head_only);
        }
        // Tarayıcı `no-cors` GET'e Origin koymaz ama Sec-Fetch-Site koyar; web sayfaları buradan da giremesin.
        if head.all("sec-fetch-site").any(|v| v != "none" && v != "same-origin") {
            let err = AppError::new(403, "forbidden", "Yalnızca yerel istemciler kabul edilir");
            return self.reply(server, 403, &error_body(&err), keep_unread, head_only);
        }
        let url = Url::parse(&format!("http://{}/", hosts[0]))
            .and_then(|base| base.join(&head.target))
            .map_err(|_| AppError::bad_request("Geçersiz istek adresi"))?;

        if head.method == "GET" && url.path() == "/v1/events" {
            self.events(server, head.version);
            return Ok(false);
        }

        let route = match find_route(&head.method, url.path()) {
            Ok(r) => r,
            Err(err) => return self.reply(server, err.status, &error_body(&err), keep_unread, head_only),
        };

        if matches!(framing, Framing::Length(n) if n > MAX_BODY as u64) {
            return Err(too_large().into());
        }
        if head.version >= 1 {
            if let Some(expect) = head.all("expect").next() {
                if !expect.eq_ignore_ascii_case("100-continue") {
                    return Err(AppError::new(417, "expectation_failed", "Desteklenmeyen Expect başlığı").into());
                }
                if framing != Framing::Empty && self.buf.is_empty() {
                    write_deadline(&mut self.stream, b"HTTP/1.1 100 Continue\r\n\r\n", server.limits.write)?;
                }
            }
        }
        let raw = self.read_body(framing, Instant::now() + server.limits.body)?;

        let result = if matches!(head.method.as_str(), "POST" | "PATCH" | "PUT") {
            if raw.is_empty() {
                Ok(Value::Object(Map::new()))
            } else {
                serde_json::from_str(&String::from_utf8_lossy(&raw)).map_err(|_| AppError::bad_request("Geçersiz JSON"))
            }
        } else {
            Ok(Value::Null)
        };
        let result = result.and_then(|body| {
            let refresh = url.query_pairs().find(|(k, _)| k == "refresh").is_some_and(|(_, v)| v == "1");
            let call = Call { route, body, refresh, client: Client(self.stream.as_raw_fd()) };
            catch_unwind(AssertUnwindSafe(|| (server.handler)(call)))
                .unwrap_or_else(|_| Err(AppError::new(500, "error", "Beklenmeyen bir iç hata oluştu")))
        });
        match result {
            Ok(value) => self.reply(server, 200, &value, keep, head_only),
            Err(err) => {
                let status = if (400..600).contains(&err.status) { err.status } else { 500 };
                if status >= 500 && err.code == "error" {
                    eprintln!("[sunucu] {} {}: {}", head.method, url.path(), err.message);
                }
                self.reply(server, status, &error_body(&err), keep, head_only)
            }
        }
    }

    /// Yanıtı yazar; bağlantı kapanacaksa kalan veriyi boşaltır. Dönüş: `keep`.
    fn reply(&mut self, server: &Server, status: u16, body: &Value, keep: bool, head_only: bool) -> std::result::Result<bool, Fail> {
        write_deadline(&mut self.stream, &response_bytes(status, body, keep, head_only), server.limits.write).map_err(|_| Fail::Gone)?;
        if !keep {
            self.linger();
        }
        Ok(keep)
    }

    /// Okunmamış veriyle kapatmak RST üretir ve istemci yanıtı göremeyebilir; sınırlı süre/boyutta boşalt.
    fn linger(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Write);
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut left = 4 * MAX_BODY;
        let mut chunk = [0; 4096];
        while let Ok(wait) = remaining(deadline) {
            if self.stream.set_read_timeout(Some(wait)).is_err() {
                break;
            }
            match self.stream.read(&mut chunk) {
                Ok(n) if n > 0 && n < left => left -= n,
                _ => break,
            }
        }
    }

    /// Tampona en az bir bayt ekler; 0 = EOF.
    fn fill(&mut self, deadline: Instant) -> io::Result<usize> {
        let mut chunk = [0; 4096];
        loop {
            self.stream.set_read_timeout(Some(remaining(deadline)?))?;
            match self.stream.read(&mut chunk) {
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(timed_out(e)),
            }
        }
    }

    fn read_head(&mut self, limits: &Limits) -> std::result::Result<Head, Fail> {
        if self.buf.is_empty() {
            match self.fill(Instant::now() + limits.idle) {
                Ok(n) if n > 0 => {}
                _ => return Err(Fail::Gone),
            }
        }
        let deadline = Instant::now() + limits.head;
        let headers_too_large = || AppError::new(431, "headers_too_large", "İstek başlıkları çok büyük");
        loop {
            let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
            let mut req = httparse::Request::new(&mut headers);
            match req.parse(&self.buf) {
                Ok(httparse::Status::Complete(len)) => {
                    if len > MAX_HEAD {
                        return Err(headers_too_large().into());
                    }
                    let head = Head {
                        method: req.method.unwrap_or_default().into(),
                        target: req.path.unwrap_or_default().into(),
                        version: req.version.unwrap_or(0),
                        headers: req
                            .headers
                            .iter()
                            .map(|h| (h.name.to_ascii_lowercase(), String::from_utf8_lossy(h.value).trim_matches([' ', '\t']).to_string()))
                            .collect(),
                    };
                    self.buf.drain(..len);
                    return Ok(head);
                }
                Ok(httparse::Status::Partial) if self.buf.len() >= MAX_HEAD => return Err(headers_too_large().into()),
                Ok(httparse::Status::Partial) => {}
                Err(httparse::Error::TooManyHeaders) => return Err(headers_too_large().into()),
                Err(_) => return Err(AppError::bad_request("Geçersiz HTTP isteği").into()),
            }
            if self.fill(deadline)? == 0 {
                return Err(Fail::Gone);
            }
        }
    }

    /// Tam `n` baytı `out`'a taşır.
    fn take(&mut self, mut n: usize, out: &mut Vec<u8>, deadline: Instant) -> std::result::Result<(), Fail> {
        loop {
            let have = n.min(self.buf.len());
            out.extend(self.buf.drain(..have));
            n -= have;
            if n == 0 {
                return Ok(());
            }
            if self.fill(deadline)? == 0 {
                return Err(Fail::Gone);
            }
        }
    }

    /// CRLF ile biten bir satırı (sonu hariç) döndürür.
    fn line(&mut self, deadline: Instant) -> std::result::Result<Vec<u8>, Fail> {
        loop {
            if let Some(end) = self.buf.windows(2).position(|w| w == b"\r\n") {
                let mut line: Vec<u8> = self.buf.drain(..end + 2).collect();
                line.truncate(end);
                return Ok(line);
            }
            if self.buf.len() > MAX_HEAD {
                return Err(bad_chunk().into());
            }
            if self.fill(deadline)? == 0 {
                return Err(Fail::Gone);
            }
        }
    }

    fn read_body(&mut self, framing: Framing, deadline: Instant) -> std::result::Result<Vec<u8>, Fail> {
        let mut body = Vec::new();
        match framing {
            Framing::Empty => {}
            Framing::Length(n) => self.take(n as usize, &mut body, deadline)?,
            Framing::Chunked => loop {
                let mut line = self.line(deadline)?;
                if !line.first().is_some_and(u8::is_ascii_hexdigit) {
                    return Err(bad_chunk().into());
                }
                line.extend_from_slice(b"\r\n");
                let size = match httparse::parse_chunk_size(&line) {
                    Ok(httparse::Status::Complete((used, size))) if used == line.len() => size,
                    _ => return Err(bad_chunk().into()),
                };
                if size == 0 {
                    // Fragman başlıkları atılır.
                    let mut trailers = 0;
                    loop {
                        let t = self.line(deadline)?;
                        if t.is_empty() {
                            break;
                        }
                        trailers += t.len();
                        if trailers > MAX_HEAD {
                            return Err(AppError::new(431, "headers_too_large", "İstek başlıkları çok büyük").into());
                        }
                    }
                    break;
                }
                if size > (MAX_BODY - body.len()) as u64 {
                    return Err(too_large().into());
                }
                self.take(size as usize, &mut body, deadline)?;
                if !self.line(deadline)?.is_empty() {
                    return Err(bad_chunk().into());
                }
            },
        }
        Ok(body)
    }

    /// SSE: hello, olaylar, periyodik ping. İstemci kopunca (yazma hatası ya da okuma EOF) döner.
    fn events(&mut self, server: &Server, version: u8) {
        let chunked = version >= 1;
        let frame = |text: &str| -> Vec<u8> {
            if chunked {
                format!("{:x}\r\n{text}\r\n", text.len()).into_bytes()
            } else {
                text.as_bytes().to_vec()
            }
        };
        let (tx, rx) = mpsc::sync_channel(256);
        // Okuyucu: istemcinin kapatmasını beklemeden (ping'e kadar) fark etmek için.
        let Ok(mut reader) = self.stream.try_clone() else { return };
        if self.stream.set_read_timeout(None).is_err() {
            return;
        }
        let Some(id) = server.hub.add(tx.clone(), server.limits.max_streams) else {
            let err = busy();
            let _ = self.reply(server, err.status, &error_body(&err), false, false);
            return;
        };
        let spawned = thread::Builder::new().name("sse-read".into()).stack_size(64 * 1024).spawn(move || {
            let mut sink = [0; 512];
            loop {
                match reader.read(&mut sink) {
                    Ok(n) if n > 0 => {}
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    _ => break,
                }
            }
            let _ = tx.send(Msg::Closed);
        });
        if spawned.is_ok() {
            let mut hello = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nConnection: {}\r\n{}\r\n",
                if chunked { "keep-alive" } else { "close" },
                if chunked { "Transfer-Encoding: chunked\r\n" } else { "" },
            )
            .into_bytes();
            let data = json!({ "version": crate::VERSION, "api": API_VERSION });
            hello.extend(frame(&format!("event: hello\ndata: {data}\n\n")));
            let mut open = write_deadline(&mut self.stream, &hello, server.limits.write).is_ok();
            let mut next_ping = Instant::now() + server.limits.ping;
            while open {
                let out = match rx.recv_timeout(next_ping.saturating_duration_since(Instant::now())) {
                    Ok(Msg::Data(text)) => frame(&text),
                    Ok(Msg::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => Vec::new(),
                };
                open = out.is_empty() || write_deadline(&mut self.stream, &out, server.limits.write).is_ok();
                // Yoğun olay akışında da ping aralığı korunur.
                if open && Instant::now() >= next_ping {
                    open = write_deadline(&mut self.stream, &frame(": ping\n\n"), server.limits.write).is_ok();
                    next_ping = Instant::now() + server.limits.ping;
                }
            }
        }
        server.hub.remove(id);
        // Okuyucu iş parçacığını uyandırır.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

fn bad_chunk() -> AppError {
    AppError::bad_request("Geçersiz parçalı (chunked) gövde")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    fn quick() -> Limits {
        Limits {
            idle: Duration::from_millis(600),
            head: Duration::from_millis(400),
            body: Duration::from_millis(400),
            write: Duration::from_secs(2),
            ping: Duration::from_secs(20),
            max_connections: 64,
            max_streams: 64,
        }
    }

    fn start_with(limits: Limits) -> (SocketAddr, Arc<Server>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Sahte işleyici: çağrıyı geri yansıtır.
        let handler: Handler = Arc::new(|call| match call.route {
            Route::Selection => panic!("deneme paniği"),
            Route::OcrTranslate => Err(AppError::new(409, "ocr_busy", "meşgul")),
            route => Ok(json!({ "route": format!("{route:?}"), "body": call.body, "refresh": call.refresh })),
        });
        let server = Server::new(addr.port(), handler, limits);
        let run = server.clone();
        thread::spawn(move || run.run(listener));
        (addr, server)
    }

    fn start() -> (SocketAddr, Arc<Server>) {
        start_with(quick())
    }

    fn connect(addr: SocketAddr) -> TcpStream {
        let s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s
    }

    fn req(addr: SocketAddr, method: &str, path: &str, extra: &str, body: &str) -> String {
        let len = if body.is_empty() { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}{len}\r\n{body}")
    }

    /// Bir yanıt okur: (durum, başlıklar, gövde).
    fn response(s: &mut TcpStream) -> (u16, String, String) {
        let mut head = Vec::new();
        let mut b = [0];
        while !head.ends_with(b"\r\n\r\n") {
            assert_eq!(s.read(&mut b).unwrap(), 1, "yanıt yarım: {:?}", String::from_utf8_lossy(&head));
            head.push(b[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        let len: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |v| v.parse().unwrap());
        let mut body = vec![0; len];
        s.read_exact(&mut body).unwrap();
        (status, head, String::from_utf8(body).unwrap())
    }

    fn once(addr: SocketAddr, raw: &str) -> (u16, String, String) {
        let mut s = connect(addr);
        s.write_all(raw.as_bytes()).unwrap();
        response(&mut s)
    }

    fn assert_closed(s: &mut TcpStream) {
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "{:?}", String::from_utf8_lossy(&rest));
    }

    fn code(body: &str) -> String {
        serde_json::from_str::<Value>(body).unwrap()["error"]["code"].as_str().unwrap().to_string()
    }

    fn eventually(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < end, "beklenen olmadı: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn json_response_and_keep_alive() {
        let (addr, _) = start();
        let mut s = connect(addr);
        for _ in 0..3 {
            s.write_all(req(addr, "GET", "/v1/packs/catalog?refresh=1", "", "").as_bytes()).unwrap();
            let (status, head, body) = response(&mut s);
            assert_eq!(status, 200);
            assert!(head.contains("Content-Type: application/json; charset=utf-8\r\n"));
            assert!(head.contains("Cache-Control: no-store\r\n"));
            assert!(head.contains("Connection: keep-alive\r\n"));
            assert_eq!(body, r#"{"route":"Catalog","body":null,"refresh":true}"#);
        }
        // Boru hattı: iki istek tek yazmada.
        let two = req(addr, "POST", "/v1/translate", "", r#"{"b":1,"a":2}"#) + &req(addr, "GET", "/v1/health", "Connection: close\r\n", "");
        s.write_all(two.as_bytes()).unwrap();
        assert_eq!(response(&mut s).2, r#"{"route":"Translate","body":{"b":1,"a":2},"refresh":false}"#);
        let (status, head, _) = response(&mut s);
        assert_eq!(status, 200);
        assert!(head.contains("Connection: close"));
        assert_closed(&mut s);
    }

    #[test]
    fn http10_closes() {
        let (addr, _) = start();
        let mut s = connect(addr);
        s.write_all(format!("GET /v1/health HTTP/1.0\r\nHost: {addr}\r\n\r\n").as_bytes()).unwrap();
        assert_eq!(response(&mut s).0, 200);
        assert_closed(&mut s);
    }

    #[test]
    fn origin_and_host_are_checked() {
        let (addr, _) = start();
        let port = addr.port();
        for host in [format!("localhost:{port}"), format!("[::1]:{port}"), format!("127.0.0.1:{port}")] {
            assert_eq!(once(addr, &format!("GET /v1/health HTTP/1.1\r\nHost: {host}\r\n\r\n")).0, 200, "{host}");
        }
        for headers in [
            format!("Host: evil.example:{port}\r\n"),
            "Host: 127.0.0.1\r\n".into(),
            format!("Host: 127.0.0.1:{}\r\n", port.wrapping_add(1)),
            String::new(),
            format!("Host: {addr}\r\nOrigin: http://evil.example\r\n"),
            format!("Host: {addr}\r\nOrigin: null\r\n"),
            format!("Host: {addr}\r\nOrigin:\r\n"),
        ] {
            let (status, _, body) = once(addr, &format!("GET /v1/health HTTP/1.1\r\n{headers}\r\n"));
            assert_eq!((status, code(&body).as_str()), (403, "forbidden"), "{headers}");
        }
        for (site, want) in [("cross-site", 403), ("same-site", 403), ("none", 200), ("same-origin", 200)] {
            let raw = format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\nSec-Fetch-Site: {site}\r\n\r\n");
            assert_eq!(once(addr, &raw).0, want, "{site}");
        }
        let two = format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\nHost: evil\r\n\r\n");
        assert_eq!(once(addr, &two).0, 400);
        // Olay akışı da korunur.
        let ev = format!("GET /v1/events HTTP/1.1\r\nHost: {addr}\r\nOrigin: x\r\n\r\n");
        assert_eq!(once(addr, &ev).0, 403);
    }

    #[test]
    fn forbidden_before_body_is_read() {
        let (addr, _) = start();
        let mut s = connect(addr);
        let head = format!("POST /v1/translate HTTP/1.1\r\nHost: {addr}\r\nOrigin: x\r\nExpect: 100-continue\r\nContent-Length: 500\r\n\r\n");
        s.write_all(head.as_bytes()).unwrap();
        let started = Instant::now();
        let (status, headers, _) = response(&mut s);
        assert_eq!(status, 403);
        assert!(headers.contains("Connection: close"));
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    #[test]
    fn not_found_and_method_not_allowed() {
        let (addr, _) = start();
        for (method, path, status, want) in [
            ("GET", "/", 404, "not_found"),
            ("GET", "/v1/health/", 404, "not_found"),
            ("POST", "/v1/events", 404, "not_found"),
            ("DELETE", "/v1/packs/ab", 404, "not_found"),
            ("DELETE", "/v1/packs/en_tr", 404, "not_found"),
            ("PATCH", "/v1/plugins/Tray", 404, "not_found"),
            ("PUT", "/v1/config", 405, "method_not_allowed"),
            ("GET", "/v1/translate", 405, "method_not_allowed"),
            ("GET", "/v1/packs/en-tr", 405, "method_not_allowed"),
            ("POST", "/v1/packs/catalog", 405, "method_not_allowed"),
        ] {
            let (got, _, body) = once(addr, &req(addr, method, path, "", ""));
            assert_eq!((got, code(&body).as_str()), (status, want), "{method} {path}");
        }
        for (method, path, route) in [
            ("DELETE", "/v1/packs/en-tr", "PackRemove(\"en-tr\")"),
            ("DELETE", "/v1/packs/catalog", "PackRemove(\"catalog\")"),
            ("PATCH", "/v1/plugins/ocr", "PluginPatch(\"ocr\")"),
            ("GET", "/v1/x/../health?a=1", "Health"),
        ] {
            let (status, _, body) = once(addr, &req(addr, method, path, "", ""));
            assert_eq!(status, 200, "{method} {path}");
            assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["route"], route);
        }
    }

    #[test]
    fn head_has_no_body() {
        let (addr, _) = start();
        let mut s = connect(addr);
        s.write_all(req(addr, "HEAD", "/v1/health", "Connection: close\r\n", "").as_bytes()).unwrap();
        let mut all = String::new();
        s.read_to_string(&mut all).unwrap();
        assert!(all.starts_with("HTTP/1.1 405 ") && all.ends_with("\r\n\r\n"), "{all}");
    }

    #[test]
    fn body_json_rules() {
        let (addr, _) = start();
        let (_, _, body) = once(addr, &req(addr, "POST", "/v1/translate", "", ""));
        assert!(body.contains(r#""body":{}"#), "{body}");
        let (_, _, body) = once(addr, &req(addr, "PATCH", "/v1/config", "Content-Length: 0\r\n", ""));
        assert!(body.contains(r#""body":{}"#), "{body}");
        let mut s = connect(addr);
        s.write_all(req(addr, "POST", "/v1/translate", "", "{bozuk").as_bytes()).unwrap();
        let (status, _, body) = response(&mut s);
        assert_eq!((status, code(&body).as_str()), (400, "bad_request"));
        assert!(body.contains("Geçersiz JSON"));
        // Bozuk JSON bağlantıyı kapatmaz; GET/DELETE gövdesi yok sayılır.
        s.write_all(req(addr, "DELETE", "/v1/history", "", "xx").as_bytes()).unwrap();
        assert_eq!(response(&mut s).0, 200);
    }

    #[test]
    fn chunked_body() {
        let (addr, _) = start();
        let mut s = connect(addr);
        let head = req(addr, "POST", "/v1/translate", "Transfer-Encoding: chunked\r\n", "");
        s.write_all(head.as_bytes()).unwrap();
        for part in ["5;ext=1\r\n{\"tex\r\n", "9\r\nt\":\"merha\r\n", "4\r\nba\"}\r\n", "0\r\nX-Iz: 1\r\n\r\n"] {
            s.write_all(part.as_bytes()).unwrap();
            thread::sleep(Duration::from_millis(20));
        }
        let (status, _, body) = response(&mut s);
        assert_eq!(status, 200);
        assert!(body.contains(r#""body":{"text":"merhaba"}"#), "{body}");
        s.write_all(req(addr, "GET", "/v1/health", "", "").as_bytes()).unwrap();
        assert_eq!(response(&mut s).0, 200);
        for bad in ["zz\r\n", "\r\n", "2\r\nabc\r\n0\r\n\r\n", "-1\r\n"] {
            assert_eq!(once(addr, &format!("{head}{bad}")).0, 400, "{bad:?}");
        }
    }

    #[test]
    fn expect_continue() {
        let (addr, _) = start();
        let mut s = connect(addr);
        s.write_all(format!("POST /v1/translate HTTP/1.1\r\nHost: {addr}\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n").as_bytes()).unwrap();
        assert_eq!(response(&mut s).0, 100);
        s.write_all(b"{}").unwrap();
        assert_eq!(response(&mut s).0, 200);
        assert_eq!(once(addr, &req(addr, "POST", "/v1/translate", "Expect: baska\r\n", "{}")).0, 417);
    }

    #[test]
    fn too_large_bodies() {
        let (addr, _) = start();
        for len in ["1048577", "99999999999999999999999999"] {
            let raw = format!("POST /v1/translate HTTP/1.1\r\nHost: {addr}\r\nExpect: 100-continue\r\nContent-Length: {len}\r\n\r\n");
            let (status, _, body) = once(addr, &raw);
            assert_eq!((status, code(&body).as_str()), (413, "too_large"));
        }
        // Gövde gönderilmeye devam etse de yanıt istemciye ulaşır.
        let big = "a".repeat(MAX_BODY + 10);
        let (status, _, body) = once(addr, &req(addr, "POST", "/v1/translate", "", &big));
        assert_eq!((status, code(&body).as_str()), (413, "too_large"));
        // Parçalı gövdede toplam sınır.
        let chunk = format!("80000\r\n{}\r\n", "a".repeat(0x80000));
        let raw = req(addr, "POST", "/v1/translate", "Transfer-Encoding: chunked\r\n", "") + &chunk + &chunk + "1\r\na\r\n0\r\n\r\n";
        let (status, _, body) = once(addr, &raw);
        assert_eq!((status, code(&body).as_str()), (413, "too_large"));
        // Tam sınırdaki gövde kabul edilir.
        let exact = format!("\"{}\"", "a".repeat(MAX_BODY - 2));
        assert_eq!(once(addr, &req(addr, "POST", "/v1/translate", "", &exact)).0, 200);
    }

    #[test]
    fn malformed_requests() {
        let (addr, _) = start();
        for headers in [
            "Content-Length: 2\r\nContent-Length: 2\r\n",
            "Content-Length: 2\r\nContent-Length: 3\r\n",
            "Content-Length: 2, 2\r\n",
            "Content-Length: +2\r\n",
            "Content-Length: -1\r\n",
            "Content-Length:\r\n",
            "Content-Length: 2\r\nTransfer-Encoding: chunked\r\n",
            "Transfer-Encoding: gzip, chunked\r\n",
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n",
            "Content-Length : 2\r\n",
        ] {
            let mut s = connect(addr);
            s.write_all(format!("POST /v1/translate HTTP/1.1\r\nHost: {addr}\r\n{headers}\r\n{{}}").as_bytes()).unwrap();
            assert_eq!(response(&mut s).0, 400, "{headers:?}");
            assert_closed(&mut s);
        }
        assert_eq!(once(addr, "bu bir istek değil\r\n\r\n").0, 400);
        assert_eq!(once(addr, "GET /v1/health HTTP/2.0\r\n\r\n").0, 400);
    }

    #[test]
    fn header_limit() {
        let (addr, _) = start();
        let long = format!("X-Uzun: {}\r\n", "a".repeat(MAX_HEAD));
        let (status, _, body) = once(addr, &req(addr, "GET", "/v1/health", &long, ""));
        assert_eq!((status, code(&body).as_str()), (431, "headers_too_large"));
        let many = "X: 1\r\n".repeat(MAX_HEADERS + 1);
        assert_eq!(once(addr, &req(addr, "GET", "/v1/health", &many, "")).0, 431);
        // Hiç bitmeyen başlık.
        let endless = format!("GET /v1/health HTTP/1.1\r\nX: {}", "a".repeat(MAX_HEAD));
        assert_eq!(once(addr, &endless).0, 431);
    }

    #[test]
    fn handler_errors_and_panic() {
        let (addr, _) = start();
        let mut s = connect(addr);
        s.write_all(req(addr, "POST", "/v1/ocr-translate", "", "").as_bytes()).unwrap();
        let (status, _, body) = response(&mut s);
        assert_eq!(status, 409);
        assert_eq!(body, r#"{"error":{"code":"ocr_busy","message":"meşgul"}}"#);
        s.write_all(req(addr, "GET", "/v1/selection", "", "").as_bytes()).unwrap();
        let (status, _, body) = response(&mut s);
        assert_eq!((status, code(&body).as_str()), (500, "error"));
        s.write_all(req(addr, "GET", "/v1/health", "", "").as_bytes()).unwrap();
        assert_eq!(response(&mut s).0, 200);
    }

    #[test]
    fn slow_clients_time_out() {
        let (addr, server) = start();
        // Hiç veri yok: sessizce kapanır.
        let mut idle = connect(addr);
        assert_closed(&mut idle);
        // Yarım başlık, bayt bayt damlatılsa bile toplam süre dolar.
        let mut slow = connect(addr);
        let mut writer = slow.try_clone().unwrap();
        let drip = thread::spawn(move || {
            for b in b"GET /v1/health HTTP/1.1\r\nX: ".iter().cycle().take(100) {
                if writer.write_all(&[*b]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        let begun = Instant::now();
        assert_eq!(response(&mut slow).0, 408);
        assert!(begun.elapsed() < Duration::from_secs(3));
        // Yarım gövde.
        let mut half = connect(addr);
        half.write_all(format!("POST /v1/translate HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 10\r\n\r\n{{").as_bytes()).unwrap();
        let (status, _, body) = response(&mut half);
        assert_eq!((status, code(&body).as_str()), (408, "timeout"));
        drop((slow, half));
        drip.join().unwrap();
        eventually("bağlantılar bırakıldı", || server.active.load(Ordering::SeqCst) == 0);
    }

    #[test]
    fn connection_limit() {
        let (addr, server) = start_with(Limits { max_connections: 2, idle: Duration::from_secs(10), ..quick() });
        let held = [connect(addr), connect(addr)];
        eventually("iki bağlantı", || server.active.load(Ordering::SeqCst) == 2);
        let (status, _, body) = once(addr, &req(addr, "GET", "/v1/health", "", ""));
        assert_eq!((status, code(&body).as_str()), (503, "busy"));
        drop(held);
        eventually("yuvalar boşaldı", || server.active.load(Ordering::SeqCst) == 0);
        assert_eq!(once(addr, &req(addr, "GET", "/v1/health", "", "")).0, 200);
    }

    fn read_until(s: &mut TcpStream, needle: &str) -> String {
        let mut all = Vec::new();
        let mut chunk = [0; 1024];
        while !String::from_utf8_lossy(&all).contains(needle) {
            let n = s.read(&mut chunk).unwrap();
            assert!(n > 0, "akış kapandı: {}", String::from_utf8_lossy(&all));
            all.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8(all).unwrap()
    }

    #[test]
    fn sse_hello_events_ping_and_disconnect() {
        let (addr, server) = start_with(Limits { ping: Duration::from_millis(100), ..quick() });
        let bus = EventBus::default();
        server.forward(bus.subscribe());
        let mut s = connect(addr);
        s.write_all(req(addr, "GET", "/v1/events", "Accept: text/event-stream\r\n", "").as_bytes()).unwrap();
        let hello = format!("event: hello\ndata: {{\"version\":\"{}\",\"api\":1}}\n\n", crate::VERSION);
        let first = read_until(&mut s, &hello);
        assert!(first.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(first.contains("Content-Type: text/event-stream; charset=utf-8\r\n"));
        assert!(first.contains("Transfer-Encoding: chunked\r\n"));
        bus.emit("history", json!({ "items": [] }));
        let event = "event: history\ndata: {\"items\":[]}\n\n";
        let got = read_until(&mut s, event);
        assert!(got.contains(&format!("{:x}\r\n{event}\r\n", event.len())), "{got:?}");
        read_until(&mut s, ": ping\n\n");
        // Okuma zaman aşımları SSE bağlantısını düşürmez.
        thread::sleep(Duration::from_millis(800));
        assert_eq!(server.hub.lock().len(), 1);
        drop(s);
        eventually("istemci temizlendi", || server.hub.lock().is_empty() && server.active.load(Ordering::SeqCst) == 0);
    }

    #[test]
    fn sse_read_eof_cleans_up_without_writes() {
        let (addr, server) = start();
        let mut s = connect(addr);
        s.write_all(req(addr, "GET", "/v1/events", "", "").as_bytes()).unwrap();
        read_until(&mut s, "event: hello");
        // Yalnız yazma yönü kapanır; ping 20 sn sonra olduğundan fark eden okuma EOF'udur.
        s.shutdown(Shutdown::Write).unwrap();
        eventually("istemci temizlendi", || server.hub.lock().is_empty() && server.active.load(Ordering::SeqCst) == 0);
    }

    #[test]
    fn selection_request_merges_like_js() {
        let r = selection_request(json!({ "to": "de", "source": "tray", "text": "ezilmeli" }), "seçim".into());
        assert_eq!(r.to_string(), r#"{"source":"tray","to":"de","text":"seçim"}"#);
        assert_eq!(selection_request(Value::Null, "a".into()).to_string(), r#"{"source":"selection","text":"a"}"#);
    }

    #[test]
    fn health_and_memory() {
        assert_eq!(health().as_object().unwrap().keys().collect::<Vec<_>>(), ["ok", "name", "version", "api", "pid"]);
        assert!(rss_mb() > 0);
    }
}
