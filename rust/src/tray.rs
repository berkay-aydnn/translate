//! Eski Node karşılığı (git b324596): plugins/tray. Ayrı süreç: `translate-cli tray --port=N`
//!
//! KDE StatusNotifierItem + com.canonical.dbusmenu (ksni). Kayıt ve StatusNotifierWatcher yeniden
//! başladığında (ör. plasmashell) yeniden kayıt ksni'ye aittir. ksni başarısız kaydı yinelemez ve ad
//! izlemeye ilk kayıttan sonra başlar (arada açılan plasmashell kaçar); onu `keep_registered` telafi eder.
//!
//! D-Bus geri çağrıları ksni'nin durum kilidi altında çalışır; bu yüzden ağ isteği yapmaz, yalnız
//! alt süreç açar ya da isteği ağ iş parçacığına bırakır.
use crate::config::DEFAULT_PORT;
use ksni::{
    blocking::TrayMethods,
    menu::{RadioGroup, RadioItem, StandardItem, SubMenu},
    MenuItem, OfflineReason, ToolTip,
};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{mpsc, Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

/// Simge temasına güvenilmez (bazı temalarda karşılığı yok): pixmap'ler ikilidedir.
const PIXMAPS: [(i32, &[u8]); 4] = [
    (22, include_bytes!("../assets/tray-22.argb")),
    (32, include_bytes!("../assets/tray-32.argb")),
    (48, include_bytes!("../assets/tray-48.argb")),
    (64, include_bytes!("../assets/tray-64.argb")),
];
const TITLE: &str = "Çeviri";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE: u64 = 1024 * 1024;
/// Daha uzun SSE satırları kırpılır; `config` olayı bunun çok altındadır.
const MAX_SSE: usize = 64 * 1024;
/// 128 KB, derin JSON ayrıştırırken hata ayıklama derlemesinde taşıyordu.
const STACK: usize = 512 * 1024;
/// zbus bağlantı kurulumu derin yığın kullanır (hata ayıklama derlemesinde 128 KB taşıyor).
const KEEPER_STACK: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    Auto,
    Online,
    Offline,
}

impl Engine {
    /// Menüdeki radyo sırası.
    const ALL: [Self; 3] = [Self::Auto, Self::Online, Self::Offline];

    fn value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Online => "online",
            Self::Offline => "offline",
        }
    }

    fn tooltip_label(self) -> &'static str {
        match self {
            Self::Auto => "Otomatik",
            Self::Online => "Çevrimiçi",
            Self::Offline => "Çevrimdışı",
        }
    }

    fn menu_label(self) -> &'static str {
        match self {
            Self::Auto => "Otomatik",
            Self::Online => "Yalnız çevrimiçi",
            Self::Offline => "Yalnız çevrimdışı",
        }
    }

    /// Yapılandırma nesnesindeki `engine`; bilinmeyen değer yok sayılır.
    fn from_config(config: &Value) -> Option<Self> {
        let value = config.get("engine")?.as_str()?;
        Self::ALL.into_iter().find(|e| e.value() == value)
    }
}

/// Ağ iş parçacığına bırakılan menü istekleri.
#[derive(Debug, PartialEq)]
enum Request {
    SetEngine(Engine),
    Disable,
}

/// ksni'nin bildirdiği kayıt durumu.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Registration {
    Failed,
    /// Watcher geldi (ksni şimdi kaydediyor) ya da gitti (ksni geri gelmesini izliyor).
    Watched,
}

struct TranslateTray {
    engine: Engine,
    exe: PathBuf,
    port: u16,
    requests: mpsc::Sender<Request>,
    registration: mpsc::Sender<Registration>,
}

impl TranslateTray {
    /// `<kendi exe'si> <komut>` çalıştırır: ayrı oturumda, beklemeden; biten süreç toplanır.
    fn run_cli(&self, command: &'static str) {
        let mut cli = Command::new(&self.exe);
        cli.arg0("translate-cli")
            .arg(command)
            .env("TRANSLATE_APP_PORT", self.port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: setsid async-signal-safe'tir; fork sonrası başka bir iş yapılmaz.
        unsafe {
            cli.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        match cli.spawn() {
            Ok(mut child) => {
                let reaper = thread::Builder::new().name("tepsi-cli".into()).stack_size(STACK);
                if let Err(e) = reaper.spawn(move || drop(child.wait())) {
                    eprintln!("[tepsi] alt süreç izlenemiyor: {e}");
                }
            }
            Err(e) => eprintln!("[tepsi] translate-cli çalıştırılamadı ({command}): {e}"),
        }
    }

    fn request(&self, request: Request) {
        let _ = self.requests.send(request);
    }
}

fn item(label: &str, activate: impl Fn(&mut TranslateTray) + Send + 'static) -> MenuItem<TranslateTray> {
    StandardItem { label: label.into(), activate: Box::new(activate), ..Default::default() }.into()
}

fn pixmaps() -> Vec<ksni::Icon> {
    PIXMAPS.iter().map(|&(size, data)| ksni::Icon { width: size, height: size, data: data.to_vec() }).collect()
}

impl ksni::Tray for TranslateTray {
    fn id(&self) -> String {
        "translate".into()
    }

    fn title(&self) -> String {
        TITLE.into()
    }

    fn icon_name(&self) -> String {
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        pixmaps()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: String::new(),
            icon_pixmap: pixmaps(),
            title: TITLE.into(),
            description: format!("Motor: {}", self.engine.tooltip_label()),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.run_cli("popup");
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let engines = RadioGroup {
            selected: Engine::ALL.iter().position(|e| *e == self.engine).unwrap_or(0),
            // Seçim ancak daemon onaylayınca (PATCH yanıtı ya da SSE) menüye yansır.
            select: Box::new(|tray: &mut Self, index| {
                if let Some(&engine) = Engine::ALL.get(index) {
                    tray.request(Request::SetEngine(engine));
                }
            }),
            options: Engine::ALL
                .iter()
                .map(|e| RadioItem { label: e.menu_label().into(), ..Default::default() })
                .collect(),
        };
        vec![
            item("Seçimi çevir", |t| t.run_cli("popup")),
            item("Pencereyi aç", |t| t.run_cli("open")),
            MenuItem::Separator,
            SubMenu { label: "Motor".into(), submenu: vec![engines.into()], ..Default::default() }.into(),
            MenuItem::Separator,
            item("Tepsi simgesini gizle", |t| t.request(Request::Disable)),
        ]
    }

    fn watcher_online(&self) {
        let _ = self.registration.send(Registration::Watched);
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        match reason {
            OfflineReason::Error(e) => {
                eprintln!("[tepsi] StatusNotifierWatcher kaydı başarısız: {e}");
                let _ = self.registration.send(Registration::Failed);
            }
            _ => {
                eprintln!("[tepsi] StatusNotifierWatcher kapandı; geri gelince yeniden kaydolunacak");
                let _ = self.registration.send(Registration::Watched);
            }
        }
        true // süreç açık kalır
    }
}

fn parse_port(args: &[String], env: Option<&str>) -> u16 {
    let valid = |v: &str| v.trim().parse::<u16>().ok().filter(|p| *p > 0);
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let value = match arg.strip_prefix("--port=") {
            Some(v) => Some(v),
            None if arg == "--port" => args.peek().map(|v| v.as_str()),
            None => None,
        };
        if let Some(port) = value.and_then(valid) {
            return port;
        }
    }
    env.and_then(valid).unwrap_or(DEFAULT_PORT)
}

/// Her okuma için kalan süreyi soket zaman aşımı yapar: yanıtın tamamı tek bir süreye sığmalıdır.
struct Deadline {
    stream: TcpStream,
    end: Option<Instant>,
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(end) = self.end {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.stream.set_read_timeout(Some(left))?;
        }
        self.stream.read(buf)
    }
}

/// Satırı sonundaki CR/LF olmadan okur; `MAX_SSE` üstü atılır. Akış bittiyse `false`.
fn read_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(false);
        }
        let newline = buf.iter().position(|&b| b == b'\n');
        let part = &buf[..newline.unwrap_or(buf.len())];
        let room = MAX_SSE - line.len();
        line.extend_from_slice(&part[..part.len().min(room)]);
        let used = newline.map_or(buf.len(), |i| i + 1);
        reader.consume(used);
        if newline.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(true);
        }
    }
}

/// İsteği gönderir, başlıkları okur. HTTP/1.0: yanıt parçalı (chunked) olmaz.
/// `Origin` başlığı gönderilmez.
fn open(
    port: u16,
    method: &str,
    route: &str,
    body: Option<&Value>,
) -> io::Result<(u16, Option<u64>, BufReader<Deadline>)> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let end = Instant::now() + REQUEST_TIMEOUT;
    let mut stream = TcpStream::connect_timeout(&addr, REQUEST_TIMEOUT)?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!("{method} /v1{route} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    if !body.is_empty() {
        request += &format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len());
    }
    request += "\r\n";
    request += &body;
    stream.write_all(request.as_bytes())?;

    let bad = || io::Error::new(io::ErrorKind::InvalidData, "geçersiz HTTP yanıtı");
    let mut reader = BufReader::with_capacity(2048, Deadline { stream, end: Some(end) });
    let mut line = Vec::new();
    if !read_line(&mut reader, &mut line)? {
        return Err(bad());
    }
    let status = std::str::from_utf8(&line)
        .ok()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(bad)?;
    let mut length = None;
    for _ in 0..100 {
        if !read_line(&mut reader, &mut line)? {
            return Err(bad());
        }
        if line.is_empty() {
            return Ok((status, length, reader));
        }
        let header = String::from_utf8_lossy(&line);
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok();
            }
        }
    }
    Err(bad())
}

/// JSON isteği; 2xx dışı yanıtta daemon'un hata iletisi döner.
fn api(port: u16, method: &str, route: &str, body: Option<&Value>) -> Result<Value, String> {
    let (status, length, reader) = open(port, method, route, body).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    reader
        .take(length.unwrap_or(MAX_RESPONSE).min(MAX_RESPONSE))
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let data: Option<Value> = serde_json::from_slice(&raw).ok();
    if !(200..300).contains(&status) {
        let message = data.as_ref().and_then(|d| d["error"]["message"].as_str());
        return Err(message.map_or_else(|| format!("HTTP {status}"), String::from));
    }
    data.ok_or_else(|| "geçersiz JSON yanıtı".into())
}

#[derive(Debug, PartialEq)]
enum Signal {
    /// Olay akışı (yeniden) kuruldu: güncel durum eşitlenmeli.
    Connected,
    Engine(Engine),
}

#[derive(Clone, Copy)]
struct Timing {
    /// Bu süre boyunca hiçbir şey (ping dahil) gelmezse bağlantı kopmuş sayılır.
    idle: Duration,
    first_retry: Duration,
    max_retry: Duration,
}

/// Daemon 25 sn'de bir ping gönderir; iki ping kaçarsa yeniden bağlanılır.
const TIMING: Timing = Timing {
    idle: Duration::from_secs(60),
    first_retry: Duration::from_secs(1),
    max_retry: Duration::from_secs(30),
};

/// Tek bir SSE bağlantısını bitene kadar okur. `Break`: izleme tamamen dursun.
fn stream_events(
    port: u16,
    idle: Duration,
    connected: &mut bool,
    on: &mut impl FnMut(Signal) -> bool,
) -> io::Result<std::ops::ControlFlow<()>> {
    use std::ops::ControlFlow::{Break, Continue};
    let (status, _, mut reader) = open(port, "GET", "/events", None)?;
    if status != 200 {
        return Err(io::Error::other(format!("HTTP {status}")));
    }
    *connected = true;
    reader.get_mut().end = None;
    reader.get_ref().stream.set_read_timeout(Some(idle))?;
    if !on(Signal::Connected) {
        return Ok(Break(()));
    }
    let (mut line, mut event, mut data) = (Vec::new(), String::new(), String::new());
    while read_line(&mut reader, &mut line)? {
        let text = String::from_utf8_lossy(&line);
        if text.is_empty() {
            if event == "config" {
                let engine = serde_json::from_str(&data).ok().and_then(|c| Engine::from_config(&c));
                if engine.is_some_and(|e| !on(Signal::Engine(e))) {
                    return Ok(Break(()));
                }
            }
            event.clear();
            data.clear();
        } else if let Some(name) = text.strip_prefix("event:") {
            event = name.trim().to_string();
        } else if let Some(value) = text.strip_prefix("data:") {
            let value = value.strip_prefix(' ').unwrap_or(value);
            if data.len() + value.len() < MAX_SSE {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value);
            }
        }
        // ':' ile başlayan ping/yorum satırları yalnız okuma zaman aşımını sıfırlar.
    }
    Ok(Continue(()))
}

/// Olay akışını izler; koparsa artan beklemeyle (bağlanınca sıfırlanır) yeniden bağlanır.
fn watch(port: u16, timing: Timing, mut on: impl FnMut(Signal) -> bool, mut wait: impl FnMut(Duration)) {
    let mut delay = timing.first_retry;
    loop {
        let mut connected = false;
        // Hata ayrıntısı önemsiz: daemon yokken günlük dolmasın.
        let outcome = stream_events(port, timing.idle, &mut connected, &mut on);
        if matches!(outcome, Ok(std::ops::ControlFlow::Break(()))) {
            return;
        }
        if connected {
            delay = timing.first_retry;
        }
        wait(delay);
        delay = (delay * 2).min(timing.max_retry);
    }
}

fn fetch_engine(port: u16) -> Option<Engine> {
    // Daemon erişilemiyorsa sorun değil; olay akışı bağlanınca yeniden eşitlenir.
    api(port, "GET", "/config", None).ok().and_then(|c| Engine::from_config(&c))
}

/// Menü isteğini daemon'a iletir; motor değiştiyse yeni değeri döndürür.
fn perform(port: u16, request: Request) -> Result<Option<Engine>, String> {
    match request {
        Request::SetEngine(engine) => {
            let config = api(port, "PATCH", "/config", Some(&json!({ "engine": engine.value() })))?;
            Ok(Some(Engine::from_config(&config).unwrap_or(engine)))
        }
        // Daemon bu süreci sonlandırır.
        Request::Disable => api(port, "PATCH", "/plugins/tray", Some(&json!({ "enabled": false }))).map(|_| None),
    }
}

/// Başarısız kayıt bu aralıklarla yinelenir; sonrası ksni'nin ad izlemesine kalır (boşta yoklama olmasın).
const RETRY: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(32),
];

/// `connect` servisi (yeniden) kurar; `false`: hiç kurulamadı. Kayıt sorunsuzken uyur.
/// Denemeler bitip servis kurulamadıysa döner.
fn keep_registered(delays: &[Duration], state: &mpsc::Receiver<Registration>, mut connect: impl FnMut() -> bool) {
    let mut attempt = 0;
    let mut running = connect();
    let mut pending = !running;
    loop {
        // connect() sırasında bildirilenler de kuyruktadır.
        while let Ok(s) = state.try_recv() {
            pending = s == Registration::Failed || !running;
            if s == Registration::Watched {
                attempt = 0;
            }
        }
        if !pending {
            attempt = 0;
        }
        let event = match delays.get(attempt) {
            Some(&delay) if pending => state.recv_timeout(delay),
            _ if !running => return,
            _ => state.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match event {
            Ok(s) => {
                pending = s == Registration::Failed || !running;
                if s == Registration::Watched {
                    attempt = 0;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                attempt += 1;
                running = connect();
                pending = !running;
            }
        }
    }
}

/// Yeniden kurulabilen tepsi servisi. Kilit ksni çağrıları sırasında tutulmaz.
struct Service {
    port: u16,
    state: Mutex<(Engine, Option<ksni::blocking::Handle<TranslateTray>>)>,
}

impl Service {
    fn lock(&self) -> MutexGuard<'_, (Engine, Option<ksni::blocking::Handle<TranslateTray>>)> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_engine(&self, engine: Engine) {
        let handle = {
            let mut state = self.lock();
            state.0 = engine;
            state.1.clone()
        };
        if let Some(h) = handle {
            h.update(|t| t.engine = engine);
        }
    }

    fn connect(&self, requests: &mpsc::Sender<Request>, registration: &mpsc::Sender<Registration>) -> bool {
        let (engine, old) = {
            let mut state = self.lock();
            (state.0, state.1.take())
        };
        if let Some(old) = old {
            old.shutdown().wait();
        }
        let tray = TranslateTray {
            engine,
            exe: "/proc/self/exe".into(),
            port: self.port,
            requests: requests.clone(),
            registration: registration.clone(),
        };
        // Watcher henüz yoksa hata değil: ortaya çıkınca ksni kaydeder.
        match tray.assume_sni_available(true).spawn() {
            Ok(handle) => {
                let now = {
                    let mut state = self.lock();
                    state.1 = Some(handle.clone());
                    state.0
                };
                // Kurulurken değişmiş olabilir.
                handle.update(|t| t.engine = now);
                true
            }
            Err(e) => {
                eprintln!("[tepsi] Başlatma hatası: {e}");
                false
            }
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let port = parse_port(args, std::env::var("TRANSLATE_APP_PORT").ok().as_deref());
    // /proc/self/exe ile başlatılınca süreç adı "exe" olur.
    // SAFETY: PR_SET_NAME yalnız verilen NUL sonlu dizgeyi okur.
    unsafe { libc::prctl(libc::PR_SET_NAME, c"translate-cli".as_ptr()) };

    let (requests, queue) = mpsc::channel();
    let (registration, changes) = mpsc::channel();
    let engine = fetch_engine(port).unwrap_or(Engine::Auto);
    let service = Arc::new(Service { port, state: Mutex::new((engine, None)) });

    let tray = service.clone();
    let keeper = thread::Builder::new().name("tepsi-kayıt".into()).stack_size(KEEPER_STACK).spawn(move || {
        keep_registered(&RETRY, &changes, || tray.connect(&requests, &registration));
        // Servis hiç kurulamadı; daemon yeniden başlatıp başlatmayacağına karar verir.
        std::process::exit(1);
    });
    let network = service.clone();
    let worker = thread::Builder::new().name("tepsi-istek".into()).stack_size(STACK).spawn(move || {
        for request in queue {
            match perform(port, request) {
                Ok(Some(engine)) => network.set_engine(engine),
                Ok(None) => {}
                Err(e) => eprintln!("[tepsi] Menü eylemi başarısız: {e}"),
            }
        }
    });
    let events = thread::Builder::new().name("tepsi-olay".into()).stack_size(STACK).spawn(move || {
        let on = |signal| {
            let engine = match signal {
                Signal::Connected => fetch_engine(port),
                Signal::Engine(engine) => Some(engine),
            };
            if let Some(engine) = engine {
                service.set_engine(engine);
            }
            true
        };
        watch(port, TIMING, on, thread::sleep);
    });
    if let Err(e) = keeper.and(worker).and(events) {
        eprintln!("[tepsi] Başlatma hatası: {e}");
        return 1;
    }

    // Daemon stdin borusunu kapatınca (ya da ölünce) çık; süreç bitince D-Bus bağlantısı da kapanır.
    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray;
    use std::{fs, net::TcpListener, path::Path};

    fn tray(exe: &Path) -> (TranslateTray, mpsc::Receiver<Request>) {
        let (requests, queue) = mpsc::channel();
        (TranslateTray { engine: Engine::Auto, exe: exe.into(), port: 4242, requests, registration: mpsc::channel().0 }, queue)
    }

    fn standard(menu: &[MenuItem<TranslateTray>], i: usize) -> &StandardItem<TranslateTray> {
        match &menu[i] {
            MenuItem::Standard(item) => item,
            other => panic!("standart öğe değil: {other:?}"),
        }
    }

    fn radio(menu: &[MenuItem<TranslateTray>]) -> &RadioGroup<TranslateTray> {
        let MenuItem::SubMenu(sub) = &menu[3] else { panic!("alt menü değil") };
        assert_eq!(sub.label, "Motor");
        let [MenuItem::RadioGroup(group)] = sub.submenu.as_slice() else { panic!("radyo grubu değil") };
        group
    }

    fn eventually(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < end, "beklenen olmadı: {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Her bağlantı için isteği okuyup sıradaki yanıtı yazan sahte daemon. `None`: bağlantıyı açık tut.
    fn daemon(replies: Vec<(String, Option<Duration>)>) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut held = Vec::new();
            for (reply, hold) in replies {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let (mut head, mut line, mut length) = (String::new(), Vec::new(), 0);
                while read_line(&mut reader, &mut line).unwrap() && !line.is_empty() {
                    let text = String::from_utf8_lossy(&line).into_owned();
                    if let Some(v) = text.strip_prefix("Content-Length: ") {
                        length = v.parse().unwrap();
                    }
                    head += &text;
                    head.push('\n');
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                tx.send(head + &String::from_utf8(body).unwrap()).unwrap();
                let mut stream = reader.into_inner();
                stream.write_all(reply.as_bytes()).unwrap();
                match hold {
                    Some(time) => thread::sleep(time),
                    None => held.push(stream),
                }
            }
            thread::sleep(Duration::from_secs(10));
        });
        (port, rx)
    }

    fn reply(status: &str, body: &str) -> (String, Option<Duration>) {
        let text = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        (text, Some(Duration::ZERO))
    }

    #[test]
    fn port_sources_in_order() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_port(&args(&["--port=4242"]), Some("1")), 4242);
        assert_eq!(parse_port(&args(&["--port", "4243"]), None), 4243);
        assert_eq!(parse_port(&args(&["--port=0", "--port=70000"]), Some("55")), 55);
        assert_eq!(parse_port(&[], Some("x")), DEFAULT_PORT);
    }

    #[test]
    fn identity_and_tooltip_follow_engine() {
        let (mut t, _queue) = tray(Path::new("/yok"));
        assert_eq!((t.id().as_str(), t.title().as_str()), ("translate", "Çeviri"));
        assert_eq!(t.icon_name(), "");
        let icons = t.icon_pixmap();
        assert_eq!(icons.iter().map(|i| i.width).collect::<Vec<_>>(), [22, 32, 48, 64]);
        for i in &icons {
            assert_eq!((i.width, i.data.len() as i32), (i.height, i.width * i.height * 4));
            // ARGB: köşe saydam, merkez opak.
            let alpha = |x: i32, y: i32| i.data[((y * i.width + x) * 4) as usize];
            assert_eq!((alpha(0, 0), alpha(i.width / 2, i.height / 2)), (0, 255));
        }
        const { assert!(!TranslateTray::MENU_ON_ACTIVATE) };
        for (engine, label) in Engine::ALL.into_iter().zip(["Otomatik", "Çevrimiçi", "Çevrimdışı"]) {
            t.engine = engine;
            let tip = t.tool_tip();
            assert!(tip.icon_name.is_empty() && tip.icon_pixmap.len() == 4);
            assert_eq!((tip.title.as_str(), tip.description), ("Çeviri", format!("Motor: {label}")));
        }
        assert!(t.watcher_offline(OfflineReason::No), "watcher gidince süreç açık kalır");
    }

    #[test]
    fn menu_structure_and_requests() {
        let (mut t, queue) = tray(Path::new("/yok"));
        t.engine = Engine::Online;
        let menu = t.menu();
        assert_eq!(menu.len(), 6);
        let labels = [0, 1, 5].map(|i| standard(&menu, i).label.as_str());
        assert_eq!(labels, ["Seçimi çevir", "Pencereyi aç", "Tepsi simgesini gizle"]);
        assert!(matches!(menu[2], MenuItem::Separator) && matches!(menu[4], MenuItem::Separator));
        let group = radio(&menu);
        assert_eq!(group.selected, 1);
        let options: Vec<_> = group.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(options, ["Otomatik", "Yalnız çevrimiçi", "Yalnız çevrimdışı"]);

        (group.select)(&mut t, 2);
        assert_eq!(t.engine, Engine::Online, "daemon onaylamadan değişmez");
        (standard(&menu, 5).activate)(&mut t);
        assert_eq!(queue.try_iter().collect::<Vec<_>>(), [Request::SetEngine(Engine::Offline), Request::Disable]);
    }

    #[test]
    fn clicks_run_own_binary_and_reap_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (exe, log) = (dir.path().join("cli"), dir.path().join("log"));
        let script = format!("#!/bin/sh\necho \"$$ $TRANSLATE_APP_PORT $*\" >> '{}'\n", log.display());
        fs::write(&exe, script).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let (mut t, _queue) = tray(&exe);
        let lines = || -> Vec<String> {
            fs::read_to_string(&log).unwrap_or_default().lines().map(String::from).collect()
        };
        type Click = fn(&mut TranslateTray);
        let clicks: [(Click, &str); 3] = [
            (|t| t.activate(0, 0), "popup"),
            (|t| (standard(&t.menu(), 0).activate)(t), "popup"),
            (|t| (standard(&t.menu(), 1).activate)(t), "open"),
        ];
        for (n, (click, command)) in clicks.into_iter().enumerate() {
            // Aynı anda yazılan betik başka testin fork'u yüzünden "Text file busy" verebilir.
            let mut tries = 0;
            eventually("komut", || {
                if lines().len() <= n && tries % 25 == 0 {
                    click(&mut t);
                }
                tries += 1;
                lines().len() > n
            });
            let line = lines()[n].clone();
            let (pid, rest) = line.split_once(' ').unwrap();
            assert_eq!(rest, format!("4242 {command}"));
            eventually("zombi yok", || !Path::new(&format!("/proc/{pid}")).exists());
        }
    }

    #[test]
    fn requests_reach_daemon() {
        let (port, seen) = daemon(vec![
            reply("200 OK", r#"{"engine":"offline","port":1}"#),
            reply("200 OK", r#"{"engine":"online"}"#),
            reply("200 OK", r#"{"plugins":[]}"#),
            reply("400 Bad Request", r#"{"error":{"code":"x","message":"olmaz"}}"#),
        ]);
        assert_eq!(fetch_engine(port), Some(Engine::Offline));
        let head = seen.recv().unwrap();
        assert!(head.starts_with("GET /v1/config HTTP/1.0\n"), "{head}");
        assert!(head.contains(&format!("Host: 127.0.0.1:{port}\n")) && !head.contains("Origin"));

        assert_eq!(perform(port, Request::SetEngine(Engine::Online)), Ok(Some(Engine::Online)));
        let head = seen.recv().unwrap();
        assert!(head.starts_with("PATCH /v1/config "), "{head}");
        assert!(head.contains("Content-Type: application/json\n") && head.ends_with(r#"{"engine":"online"}"#));

        assert_eq!(perform(port, Request::Disable), Ok(None));
        let head = seen.recv().unwrap();
        assert!(head.starts_with("PATCH /v1/plugins/tray ") && head.ends_with(r#"{"enabled":false}"#), "{head}");

        assert_eq!(perform(port, Request::Disable), Err("olmaz".into()));
    }

    #[test]
    fn events_update_engine_and_reconnect() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        let long = "x".repeat(MAX_SSE * 2);
        let first = format!(
            "{ok}event: hello\ndata: {{\"api\":1}}\n\n: ping\n\nevent: translation\ndata: {long}\n\n\
             event: config\r\ndata: {{\"engine\":\r\ndata: \"offline\"}}\r\n\r\n\
             event: config\ndata: {{\"engine\":\"bilinmeyen\"}}\n\nevent: config\ndata: bozuk\n\n"
        );
        let (port, seen) = daemon(vec![
            // Akış kapanır.
            (first, Some(Duration::ZERO)),
            // Açık kalır ama ping gelmez: boşta kalma süresi dolunca kopmuş sayılır.
            (ok.to_string(), None),
            (format!("{ok}event: config\ndata: {{\"engine\":\"online\"}}\n\n"), None),
        ]);
        let timing = Timing {
            idle: Duration::from_millis(200),
            first_retry: Duration::from_millis(10),
            max_retry: Duration::from_millis(40),
        };
        let mut signals = Vec::new();
        let mut waits = Vec::new();
        let begun = Instant::now();
        watch(
            port,
            timing,
            |s| {
                let more = s != Signal::Engine(Engine::Online);
                signals.push(s);
                more
            },
            |d| waits.push(d),
        );
        use Signal::{Connected, Engine as E};
        assert_eq!(signals, [Connected, E(Engine::Offline), Connected, Connected, E(Engine::Online)]);
        assert_eq!(waits, [timing.first_retry; 2], "bağlantı kurulunca bekleme sıfırlanır");
        assert!(begun.elapsed() >= timing.idle);
        assert!(seen.recv().unwrap().starts_with("GET /v1/events HTTP/1.0\n"));
    }

    #[test]
    fn retry_delay_doubles_up_to_limit() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        struct Stop;
        let mut waits = Vec::new();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            watch(port, TIMING, |_| true, |d| {
                waits.push(d.as_secs());
                if waits.len() == 7 {
                    std::panic::resume_unwind(Box::new(Stop));
                }
            })
        }));
        assert!(stopped.is_err());
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn failed_registration_is_retried_until_it_succeeds() {
        use Registration::{Failed, Watched};
        let ms = Duration::from_millis;
        // (connect dönüşü, o sırada bildirilen durum) sırası → toplam connect sayısı
        let run = |steps: &[(bool, Option<Registration>)], delays: &[Duration], later: &[Registration]| {
            let (tx, rx) = mpsc::channel();
            let mut calls = 0;
            let mut own = Some(tx.clone());
            let later = later.to_vec();
            thread::spawn(move || {
                for s in later {
                    thread::sleep(ms(100));
                    let _ = tx.send(s);
                }
                thread::sleep(ms(150));
            });
            keep_registered(delays, &rx, || {
                let (ok, s) = steps.get(calls).copied().unwrap_or((true, None));
                calls += 1;
                if let (Some(tx), Some(s)) = (&own, s) {
                    let _ = tx.send(s);
                }
                if calls >= steps.len() {
                    own = None;
                }
                ok
            });
            calls
        };
        let delays = [ms(10), ms(10), ms(10)];
        assert_eq!(run(&[(true, None)], &delays, &[]), 1, "sorunsuz kayıtta yineleme yok");
        assert_eq!(run(&[(true, Some(Failed)), (true, Some(Failed)), (true, None)], &delays, &[]), 3);
        assert_eq!(run(&[(false, None), (true, None)], &delays, &[]), 2);
        assert_eq!(run(&[(false, None); 9], &delays, &[]), 4, "sınırlı deneme");
        assert_eq!(run(&[(true, Some(Failed))], &[ms(400)], &[Watched]), 1, "ksni kendisi kaydettiyse yineleme yok");
        assert_eq!(run(&[(true, None), (true, None)], &delays, &[Watched, Failed]), 2, "sonradan başarısız kayıt");
    }
}
