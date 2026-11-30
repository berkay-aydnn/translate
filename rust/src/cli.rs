//! Eski Node karşılığı (git b324596): daemon/bin/translate-cli.js
use crate::{
    config::DEFAULT_PORT,
    error::{AppError, Result},
    packs,
    paths::Paths,
    platform::{self, js_trim},
    setup,
};
use serde_json::{json, Map, Value};
use std::{
    fs,
    io::{self, IsTerminal, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const HELP: &str = "translate-cli — çeviri daemon'u ve komut satırı aracı

Kullanım:
  translate-cli popup                    Seçili metni çevirip popup gösterir (kısayol tuşu bunu çalıştırır)
  translate-cli notify                   Seçili metni çevirip masaüstü bildirimi gösterir
  translate-cli open                     Ana pencereyi (ayarlar, paketler, geçmiş) açar
  translate-cli ocr                      Ekrandan bölge seçip çevirir (ocr eklentisi açık olmalı)
  translate-cli <metin...>               Metni çevirir (stdin'den de okur)
      --to <dil>  --from <dil>  --engine auto|online|offline  --json
  translate-cli daemon                   Daemon'u ön planda çalıştırır (systemd bunu kullanır)
  translate-cli status                   Daemon durumu
  translate-cli stop                     Daemon'u durdurur
  translate-cli packs                    Kurulu dil paketleri
  translate-cli packs available [filtre] Kurulabilir paketler (Mozilla kataloğu)
  translate-cli packs install en-tr ...  Paket kurar
  translate-cli packs remove en-tr       Paket kaldırır
  translate-cli config                   Ayarları gösterir
  translate-cli config set <anahtar> <değer>
  translate-cli history [n]              Son çeviriler
  translate-cli setup [seçenekler]       Kullanıcı kurulumu: servis, kısayol, KWin kuralı
      --shortcut Alt+Q  --ocr-shortcut Alt+Shift+Q  --no-service  --no-shortcut  --dry-run  --remove
";

const API_TIMEOUT: Duration = Duration::from_secs(30);
const HEALTH_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_RESPONSE: usize = 64 * 1024 * 1024;

pub fn run(args: Vec<String>) -> i32 {
    if args.first().map(String::as_str) == Some("daemon") {
        return match crate::daemon::run() {
            Ok(()) => 0,
            Err(e) => {
                let _ = writeln!(io::stderr(), "Hata: {e}");
                1
            }
        };
    }
    let paths = Paths::resolve();
    let port = read_port(std::env::var("TRANSLATE_APP_PORT").ok().as_deref(), &paths.config_file);
    // Kilitlenmemiş tutamaçlar: platform::notify de stdout'a yazabilir.
    let (mut out, mut err) = (io::stdout(), io::stderr());
    let stderr_tty = err.is_terminal();
    Cli {
        paths,
        port,
        out: &mut out,
        err: &mut err,
        stderr_tty,
        read_stdin,
        notify: platform::notify,
        spawn_window: platform::spawn_window,
        daemon_exe: std::env::current_exe().ok(),
    }
    .run(&args)
}

fn read_stdin() -> Result<String> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Ok(String::new());
    }
    let mut buf = Vec::new();
    stdin.lock().read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// JavaScript'in `Number(dize)` dönüşümü; NaN ise `None`.
fn js_number(raw: &str) -> Option<f64> {
    let s = js_trim(raw);
    if s.is_empty() {
        return Some(0.0);
    }
    let radix = match s.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        let digits = &s[2..];
        if digits.is_empty() {
            return None;
        }
        return digits.chars().try_fold(0.0, |n, c| Some(n * f64::from(radix) + f64::from(c.to_digit(radix)?)));
    }
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    if unsigned == "Infinity" {
        return Some(if s.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY });
    }
    // Rust "inf" ve "nan" yazımlarını da kabul eder; JS etmez.
    if !s.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c)) {
        return None;
    }
    s.parse().ok()
}

/// Sayıyı JSON.stringify'ın yazacağı biçime getirir (1.0 → 1, sonsuz → null).
fn js_json_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.2e18 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

fn config_value(raw: &str) -> Value {
    match raw {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "" => Value::String(String::new()),
        _ => match js_number(raw) {
            Some(n) => js_json_number(n),
            None => Value::String(raw.to_string()),
        },
    }
}

fn normalize_numbers(v: &mut Value) {
    match v {
        Value::Number(n) if n.is_f64() => {
            if let Some(f) = n.as_f64() {
                *v = js_json_number(f);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize_numbers),
        Value::Object(o) => o.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

/// `--port` ve istekler için port. Geçersiz ortam değeri `None` (JS'te de her istek başarısız olur).
fn read_port(env: Option<&str>, config_file: &Path) -> Option<u16> {
    let valid = |n: f64| (n.fract() == 0.0 && (1.0..=65535.0).contains(&n)).then_some(n as u16);
    if let Some(v) = env.filter(|v| !v.is_empty()) {
        return js_number(v).and_then(valid);
    }
    match read_config_field(config_file, "port") {
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.as_f64().and_then(valid),
        Some(Value::String(s)) if !s.is_empty() => js_number(&s).and_then(valid),
        _ => Some(DEFAULT_PORT),
    }
}

fn read_config_field(file: &Path, key: &str) -> Option<Value> {
    let text = fs::read_to_string(file).ok()?;
    serde_json::from_str::<Value>(&text).ok()?.get_mut(key).map(Value::take)
}

/// JS şablon dizesindeki gibi: dize olduğu gibi, eksik alan "undefined".
fn field(v: &Value, key: &str) -> String {
    match v.get(key) {
        None => "undefined".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn list<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    v.get(key).and_then(Value::as_array).ok_or_else(|| fail(format!("Geçersiz yanıt: {key} listesi yok")))
}

/// `(n / 1e6).toFixed(1)`: tam yarım değerlerde (x,25 / x,75) JS yukarı yuvarlar.
fn mb(bytes: f64) -> String {
    let mut v = bytes / 1e6;
    if (v * 4.0).fract() == 0.0 && (v * 2.0).fract() != 0.0 {
        v += 0.01f64.copysign(v);
    }
    format!("{v:.1} MB")
}

#[derive(Default)]
struct Flags {
    json: bool,
    to: Option<String>,
    from: Option<String>,
    engine: Option<String>,
}

fn parse_flags(args: &[String]) -> (Flags, Vec<&str>) {
    let mut flags = Flags::default();
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => flags.json = true,
            "--to" => flags.to = it.next().cloned(),
            "--from" => flags.from = it.next().cloned(),
            "--engine" => flags.engine = it.next().cloned(),
            other => rest.push(other),
        }
    }
    (flags, rest)
}

fn fail(message: impl Into<String>) -> AppError {
    AppError::new(500, "error", message)
}

fn fetch_failed() -> AppError {
    fail("fetch failed")
}

fn timed_out() -> AppError {
    fail("The operation was aborted due to timeout")
}

fn io_failure(e: io::Error) -> AppError {
    if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) {
        timed_out()
    } else {
        fetch_failed()
    }
}

/// fetch'in yaptığı gibi yol içindeki güvensiz baytları yüzde kodlar.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b <= 0x20 || b >= 0x7f || b"\"<>`{}".contains(&b) {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(char::from(b));
        }
    }
    out
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Parçalı gövdeyi çözer; henüz tamamlanmadıysa `Ok(None)`.
fn decode_chunked(mut data: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    loop {
        let Some(eol) = find(data, b"\r\n") else { return Ok(None) };
        let line = std::str::from_utf8(&data[..eol]).map_err(|_| fetch_failed())?;
        let size = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| fetch_failed())?;
        data = &data[eol + 2..];
        if size == 0 {
            return Ok(Some(body));
        }
        if size > MAX_RESPONSE {
            return Err(fetch_failed());
        }
        if data.len() < size + 2 {
            return Ok(None);
        }
        body.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

/// Yanıt tamamsa (durum, gövde). `eof`: karşı taraf bağlantıyı kapattı.
fn parse_response(raw: &[u8], eof: bool) -> Result<Option<(u16, Vec<u8>)>> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut res = httparse::Response::new(&mut headers);
    let head = match res.parse(raw) {
        Ok(httparse::Status::Complete(n)) => n,
        Ok(httparse::Status::Partial) if !eof => return Ok(None),
        _ => return Err(fetch_failed()),
    };
    let status = res.code.ok_or_else(fetch_failed)?;
    let header = |name: &str| {
        res.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).and_then(|h| std::str::from_utf8(h.value).ok())
    };
    let data = &raw[head..];
    let body = if header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        decode_chunked(data)?
    } else if let Some(len) = header("content-length") {
        let len: usize = len.trim().parse().map_err(|_| fetch_failed())?;
        data.get(..len).map(<[u8]>::to_vec)
    } else {
        eof.then(|| data.to_vec())
    };
    match body {
        Some(b) => Ok(Some((status, b))),
        None if eof => Err(fail("terminated")),
        None => Ok(None),
    }
}

/// 127.0.0.1 için küçük HTTP/1.1 istemcisi; süre sınırı isteğin tamamını kapsar.
fn http(port: u16, method: &str, path: &str, body: Option<&Value>, timeout: Duration) -> Result<(u16, Vec<u8>)> {
    let deadline = Instant::now() + timeout;
    let remaining = || {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(timed_out()) } else { Ok(left) }
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, remaining()?).map_err(io_failure)?;

    let body = body.map(Value::to_string);
    let mut request = format!("{method} {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n", encode_path(path));
    if body.is_some() {
        request.push_str("Content-Type: application/json\r\n");
    }
    if body.is_some() || method == "POST" {
        request.push_str(&format!("Content-Length: {}\r\n", body.as_ref().map_or(0, String::len)));
    }
    request.push_str("\r\n");
    request.push_str(body.as_deref().unwrap_or(""));

    let mut pending = request.as_bytes();
    while !pending.is_empty() {
        stream.set_write_timeout(Some(remaining()?)).map_err(io_failure)?;
        match stream.write(pending) {
            Ok(0) => return Err(fetch_failed()),
            Ok(n) => pending = &pending[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // Sunucu gövdeyi okumadan yanıt vermiş olabilir (ör. çok büyük istek); yanıtı oku.
            Err(e) if matches!(e.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => break,
            Err(e) => return Err(io_failure(e)),
        }
    }

    let mut raw = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        stream.set_read_timeout(Some(remaining()?)).map_err(io_failure)?;
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_failure(e)),
        };
        raw.extend_from_slice(&chunk[..n]);
        if let Some(done) = parse_response(&raw, n == 0)? {
            return Ok(done);
        }
        if raw.len() > MAX_RESPONSE {
            return Err(fetch_failed());
        }
    }
}

struct Cli<'a> {
    paths: Paths,
    port: Option<u16>,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    stderr_tty: bool,
    read_stdin: fn() -> Result<String>,
    notify: fn(&str, &str),
    spawn_window: fn(&Path, &[String]) -> Result<u32>,
    daemon_exe: Option<PathBuf>,
}

impl Cli<'_> {
    fn run(&mut self, args: &[String]) -> i32 {
        match self.dispatch(args) {
            Ok(code) => code,
            Err(e) => {
                let _ = writeln!(self.err, "Hata: {e}");
                1
            }
        }
    }

    // Yazma hataları (kapalı boru, `| head`) bilerek yok sayılır: komut tamamlanır, panik olmaz.
    fn print(&mut self, text: &str) {
        let _ = self.out.write_all(text.as_bytes()).and_then(|()| self.out.flush());
    }

    fn line(&mut self, text: &str) {
        self.print(&format!("{text}\n"));
    }

    fn json(&mut self, mut value: Value) {
        normalize_numbers(&mut value);
        self.line(&format!("{value:#}"));
    }

    fn dispatch(&mut self, args: &[String]) -> Result<i32> {
        let Some(cmd) = args.first() else { return self.translate(args) };
        let rest = &args[1..];
        match cmd.as_str() {
            "popup" => self.popup(),
            "notify" => self.notify_selection(),
            "open" => self.open(),
            "ocr" => self.ocr(),
            "status" => {
                if !self.is_running() {
                    self.line("Daemon çalışmıyor.");
                    return Ok(3);
                }
                let status = self.get("/status")?;
                self.json(status);
                Ok(0)
            }
            "stop" => {
                if self.is_running() {
                    self.api("POST", "/shutdown", None, API_TIMEOUT)?;
                }
                self.line("Daemon durduruldu.");
                Ok(0)
            }
            "packs" => self.packs(rest),
            "config" => self.config(rest),
            "history" => self.history(rest),
            "setup" => self.setup(rest),
            "-h" | "--help" | "help" => {
                self.print(HELP);
                Ok(0)
            }
            "translate" | "t" => self.translate(rest),
            _ => self.translate(args),
        }
    }

    fn api(&self, method: &str, route: &str, body: Option<&Value>, timeout: Duration) -> Result<Value> {
        let port = self.port.ok_or_else(fetch_failed)?;
        let (status, raw) = http(port, method, &format!("/v1{route}"), body, timeout)?;
        let data: Value = serde_json::from_slice(&raw).map_err(|e| fail(format!("Geçersiz yanıt (HTTP {status}): {e}")))?;
        if !(200..300).contains(&status) {
            let error = data.get("error");
            let text = |key| error.and_then(|e| e.get(key)).and_then(Value::as_str).filter(|s: &&str| !s.is_empty());
            let message = text("message").map_or_else(|| format!("HTTP {status}"), str::to_string);
            return Err(AppError::new(status, text("code").unwrap_or(""), message));
        }
        Ok(data)
    }

    fn get(&self, route: &str) -> Result<Value> {
        self.api("GET", route, None, API_TIMEOUT)
    }

    fn is_running(&self) -> bool {
        self.api("GET", "/health", None, HEALTH_TIMEOUT)
            .is_ok_and(|h| h.get("name").and_then(Value::as_str) == Some("translate-daemon"))
    }

    /// Daemon çalışmıyorsa arka planda başlatır (systemd kullanılmayan sistemler için).
    fn ensure_daemon(&self) -> Result<()> {
        if self.is_running() {
            return Ok(());
        }
        fs::create_dir_all(&self.paths.data_dir)?;
        let log_path = self.paths.data_dir.join("daemon.log");
        let log = fs::OpenOptions::new().append(true).create(true).open(&log_path)?;
        let exe = self.daemon_exe.as_ref().ok_or_else(|| fail("Çalıştırılabilir dosya yolu bulunamadı"))?;
        let mut command = Command::new(exe);
        command.arg0("translate-cli").arg("daemon").stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
        // SAFETY: setsid async-signal-safe'tir; fork sonrası başka bir iş yapılmaz.
        unsafe {
            command.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        command.spawn()?;
        for _ in 0..50 {
            thread::sleep(Duration::from_millis(100));
            if self.is_running() {
                return Ok(());
            }
        }
        Err(fail(format!("Daemon başlatılamadı. Ayrıntı: {}", log_path.display())))
    }

    fn find_popup_binary(&self) -> Option<PathBuf> {
        let configured = match read_config_field(&self.paths.config_file, "popupCommand") {
            Some(Value::String(s)) if !s.is_empty() => Some(PathBuf::from(s)),
            _ => None,
        };
        let list = configured.map_or_else(|| platform::popup_candidates(&self.paths), |p| vec![p]);
        list.into_iter().find(|p| is_executable(p))
    }

    fn port_arg(&self) -> String {
        format!("--port={}", self.port.unwrap_or(DEFAULT_PORT))
    }

    fn popup(&mut self) -> Result<i32> {
        self.ensure_daemon()?;
        let Some(bin) = self.find_popup_binary() else { return self.notify_selection() };
        let _lock = self.popup_lock()?;
        close_previous_popup(&self.pid_file());
        let pid = (self.spawn_window)(&bin, &["--popup".to_string(), self.port_arg()])?;
        fs::write(self.pid_file(), pid.to_string())?;
        Ok(0)
    }

    fn pid_file(&self) -> PathBuf {
        self.paths.data_dir.join("popup.pid")
    }

    /// Aynı anda gelen iki basış iki panel bırakmasın: kapat, aç, yaz adımları tek seferde yapılır.
    fn popup_lock(&self) -> Result<fs::File> {
        let file = fs::File::create(self.paths.data_dir.join("popup.lock"))?;
        // SAFETY: açık ve geçerli bir dosya tanıtıcısı; kilit dosya kapanınca bırakılır.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        Ok(file)
    }

    /// Paneli gizli başlatır, bölge seçilince gösterir; metin panelin içinde okunup çevrilir.
    fn ocr_popup(&mut self, bin: &Path) -> Result<i32> {
        let lock = fs::File::create(self.paths.data_dir.join("ocr.lock"))?;
        // Süren seçim varken gelen basış yok sayılır.
        // SAFETY: açık ve geçerli bir dosya tanıtıcısı; kilit dosya kapanınca bırakılır.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Ok(0);
        }
        let file = self.paths.data_dir.join(format!("ocr-{}.json", std::process::id()));
        let args = ["--popup".to_string(), self.port_arg(), format!("--ocr-file={}", file.display())];
        let pid = (self.spawn_window)(bin, &args)?;
        let body = json!({ "shortcut": true, "captureOnly": true });
        let content = match self.api("POST", "/ocr-translate", Some(&body), Duration::from_secs(130)) {
            Ok(r) => json!({ "image": field(&r, "image") }),
            Err(e) if e.code == "ocr_busy" || e.code == "ocr_cancelled" => {
                stop_popup(pid);
                return if e.code == "ocr_busy" { Ok(0) } else { Err(e) };
            }
            Err(e) => json!({ "error": { "code": e.code, "message": e.message } }),
        };
        let shown = self.reveal_popup(pid, &file, &content);
        if shown.is_err() {
            stop_popup(pid);
            let _ = fs::remove_file(&file);
        }
        shown.map(|()| 0)
    }

    /// Panel `<dosya>`yı okuyup siler; pencere `<dosya>.show` oluşunca görünür.
    fn reveal_popup(&self, pid: u32, file: &Path, content: &Value) -> Result<()> {
        let part = file.with_extension("part");
        let _ = fs::remove_file(&part);
        fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?.write_all(content.to_string().as_bytes())?;
        fs::rename(&part, file)?;
        let _lock = self.popup_lock()?;
        close_previous_popup(&self.pid_file());
        fs::write(self.pid_file(), pid.to_string())?;
        fs::write(file.with_extension("json.show"), "")?;
        Ok(())
    }

    fn open(&mut self) -> Result<i32> {
        self.ensure_daemon()?;
        let bin = self
            .find_popup_binary()
            .ok_or_else(|| fail("Arayüz kurulu değil. Kurulum için README'deki adımlara bakın."))?;
        (self.spawn_window)(&bin, &[self.port_arg()])?;
        Ok(0)
    }

    fn ocr(&mut self) -> Result<i32> {
        self.ensure_daemon()?;
        if let Some(bin) = self.find_popup_binary() {
            return self.ocr_popup(&bin);
        }
        match self.api("POST", "/ocr-translate", Some(&json!({ "shortcut": true })), Duration::from_secs(130)) {
            Ok(r) => {
                let title = format!("Ekrandan çeviri ({} → {})", field(&r, "from"), field(&r, "to"));
                let translation = field(&r, "translation");
                (self.notify)(&title, &translation);
                self.line(&translation);
                Ok(0)
            }
            Err(e) => {
                // Kısayola art arda basılırsa ilk seçim sürer; fazladan basışlar sessizce yok sayılır.
                if e.code == "ocr_busy" {
                    return Ok(0);
                }
                if e.code != "ocr_cancelled" {
                    (self.notify)("Ekrandan çeviri yapılamadı", &e.message);
                }
                Err(e)
            }
        }
    }

    fn notify_selection(&mut self) -> Result<i32> {
        self.ensure_daemon()?;
        match self.api("POST", "/translate-selection", Some(&json!({})), API_TIMEOUT) {
            Ok(r) => {
                let title = format!("Çeviri ({} → {})", field(&r, "from"), field(&r, "to"));
                (self.notify)(&title, &field(&r, "translation"));
                Ok(0)
            }
            Err(e) => {
                (self.notify)("Çeviri yapılamadı", &e.message);
                Ok(1)
            }
        }
    }

    fn translate(&mut self, args: &[String]) -> Result<i32> {
        let (flags, rest) = parse_flags(args);
        let text = if rest.is_empty() { (self.read_stdin)()? } else { rest.join(" ") };
        if js_trim(&text).is_empty() {
            self.print(HELP);
            return Ok(1);
        }
        self.ensure_daemon()?;
        let mut body = Map::new();
        body.insert("text".into(), text.into());
        for (key, value) in [("from", flags.from), ("to", flags.to), ("engine", flags.engine)] {
            if let Some(v) = value {
                body.insert(key.into(), v.into());
            }
        }
        let mut r = self.api("POST", "/translate", Some(&Value::Object(body)), API_TIMEOUT)?;
        if flags.json {
            self.json(r);
            return Ok(0);
        }
        normalize_numbers(&mut r);
        self.line(&field(&r, "translation"));
        if self.stderr_tty {
            let provider = field(&r, "provider");
            let offline = r.get("engine").and_then(Value::as_str) == Some("offline");
            let via = if offline { format!("çevrimdışı/{provider}") } else { provider };
            let cached = if truthy(r.get("cached")) { " · önbellek" } else { "" };
            let _ = writeln!(
                self.err,
                "\x1b[2m[{} → {} · {via} · {} ms{cached}]\x1b[0m",
                field(&r, "from"),
                field(&r, "to"),
                field(&r, "ms"),
            );
        }
        Ok(0)
    }

    fn packs(&mut self, args: &[String]) -> Result<i32> {
        self.ensure_daemon()?;
        let sub = args.first().map_or("", String::as_str);
        let args = args.get(1..).unwrap_or(&[]);
        match sub {
            "" | "list" => {
                let r = self.get("/packs")?;
                let installed = list(&r, "installed")?;
                if installed.is_empty() {
                    self.line("Kurulu paket yok. Örnek: translate-cli packs install en-tr tr-en");
                }
                for p in installed {
                    self.line(&format!("{:<8} v{:<6} {}", field(p, "id"), field(p, "version"), field(p, "source")));
                }
            }
            "available" => {
                let r = self.get("/packs/catalog")?;
                let filter = args.first().map_or_else(String::new, |f| f.to_lowercase());
                for p in list(&r, "packs")? {
                    let id = field(p, "id");
                    if !id.contains(&filter) {
                        continue;
                    }
                    let size = p.get("size").and_then(Value::as_f64).map_or_else(|| "NaN MB".into(), mb);
                    self.line(&format!(
                        "{} {id:<8} v{:<6} {size:>9}{}",
                        if truthy(p.get("installed")) { "✓" } else { " " },
                        field(p, "version"),
                        if truthy(p.get("experimental")) { "  (deneysel)" } else { "" },
                    ));
                }
            }
            "install" => {
                if args.is_empty() {
                    return Err(fail("Örnek: translate-cli packs install en-tr tr-en"));
                }
                for id in args {
                    let (from, to) = packs::parse_pair_id(id)
                        .ok_or_else(|| fail(format!("Geçersiz paket adı: {id} (örnek: en-de, en-zh-Hans)")))?;
                    self.print(&format!("{id} indiriliyor... "));
                    let body = json!({ "from": from, "to": to });
                    let r = self.api("POST", "/packs", Some(&body), Duration::from_secs(15 * 60))?;
                    self.line(&format!("tamam (v{})", field(&r, "version")));
                }
            }
            "remove" => {
                for id in args {
                    self.api("DELETE", &format!("/packs/{id}"), None, API_TIMEOUT)?;
                    self.line(&format!("{id} kaldırıldı"));
                }
            }
            other => return Err(fail(format!("Bilinmeyen alt komut: packs {other}"))),
        }
        Ok(0)
    }

    fn config(&mut self, args: &[String]) -> Result<i32> {
        self.ensure_daemon()?;
        let result = match args.first().map_or("", String::as_str) {
            "" | "get" => self.get("/config")?,
            "set" => {
                let mut patch = Map::new();
                // Anahtar verilmezse JS nesne anahtarı "undefined" olur.
                let key = args.get(1).map_or("undefined", String::as_str);
                let raw = args.get(2..).unwrap_or(&[]).join(" ");
                patch.insert(key.into(), config_value(&raw));
                self.api("PATCH", "/config", Some(&Value::Object(patch)), API_TIMEOUT)?
            }
            other => return Err(fail(format!("Bilinmeyen alt komut: config {other}"))),
        };
        self.json(result);
        Ok(0)
    }

    fn setup(&mut self, args: &[String]) -> Result<i32> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let port = self.port;
        let request = move |method: &str, route: &str| {
            http(port?, method, route, None, HEALTH_TIMEOUT).ok()
        };
        let running = || {
            request("GET", "/v1/health").is_some_and(|(_, body)| find(&body, b"translate-daemon").is_some())
        };
        let stop = || {
            if running() {
                request("POST", "/v1/shutdown");
            }
        };
        let ctx = setup::Ctx::from_process(self.paths.clone(), &running, &stop)?;
        setup::run(&args, ctx, self.out)
    }

    fn history(&mut self, args: &[String]) -> Result<i32> {
        self.ensure_daemon()?;
        let mut r = self.get("/history")?;
        normalize_numbers(&mut r);
        let items = list(&r, "items")?;
        let n = args.first().and_then(|a| js_number(a)).filter(|n| *n != 0.0).unwrap_or(10.0);
        // Array.prototype.slice(0, n): kesir atılır, negatif değer sondan sayılır.
        let n = n.trunc();
        let end = if n < 0.0 { (items.len() as f64 + n).max(0.0) } else { n };
        for h in items.iter().take(end as usize) {
            self.line(&format!(
                "[{}→{}] {}\n   {}",
                field(h, "from"),
                field(h, "to"),
                field(h, "text"),
                field(h, "translation")
            ));
        }
        Ok(0)
    }
}

fn is_executable(path: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: geçerli, NUL ile biten bir dize.
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// Önceki popup hâlâ açıksa kapat: her kısayolda taze bir pencere açılır (Wayland'de odak böyle garanti olur).
fn close_previous_popup(pid_file: &Path) {
    let Ok(text) = fs::read_to_string(pid_file) else { return };
    if let Ok(pid) = js_trim(&text).parse() {
        stop_popup(pid);
    }
}

fn stop_popup(pid: u32) {
    let Ok(raw) = libc::pid_t::try_from(pid) else { return };
    let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) else { return };
    if raw > 0 && find(&cmdline, b"translate_app").is_some() {
        // SAFETY: pid pozitif; yalnız tek sürece sinyal gider.
        unsafe { libc::kill(raw, libc::SIGTERM) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::write_script;
    use std::{
        cell::RefCell,
        net::TcpListener,
        os::unix::process::ExitStatusExt,
        sync::{Arc, Mutex},
    };

    thread_local!(static NOTES: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) });

    fn record_notify(title: &str, body: &str) {
        NOTES.with(|n| n.borrow_mut().push((title.into(), body.into())));
    }

    fn notes() -> Vec<(String, String)> {
        NOTES.with(|n| n.take())
    }

    #[derive(Clone)]
    struct Request {
        line: String,
        head: String,
        body: String,
    }

    /// Sahte daemon: /v1/health'i kendisi yanıtlar, diğer istekleri `route` ile.
    fn fake_daemon(route: fn(&str) -> (u16, String)) -> (u16, Arc<Mutex<Vec<Request>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let request = loop {
                    let n = stream.read(&mut buf).unwrap();
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(end) = find(&raw, b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("Content-Length: "))
                            .map_or(0, |v| v.parse().unwrap());
                        if raw.len() >= end + 4 + len {
                            let body = String::from_utf8_lossy(&raw[end + 4..]).into_owned();
                            let line = head.lines().next().unwrap().trim_end_matches(" HTTP/1.1").to_string();
                            break Request { line, head, body };
                        }
                    }
                    assert!(n > 0, "yarım istek");
                };
                let (status, body) = if request.line == "GET /v1/health" {
                    (200, r#"{"name":"translate-daemon"}"#.to_string())
                } else {
                    seen.lock().unwrap().push(request.clone());
                    route(&request.line)
                };
                let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        (port, log)
    }

    fn cli_run(port: u16, home: &Path, args: &[&str], tty: bool) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let code = Cli {
            paths: Paths::from_dirs(home.join("config"), home.join("data")),
            port: Some(port),
            out: &mut out,
            err: &mut err,
            stderr_tty: tty,
            read_stdin: || Ok("stdin metni\n".into()),
            notify: record_notify,
            spawn_window: platform::spawn_detached, // gerçek systemd'ye dokunulmaz
            daemon_exe: Some(home.join("fake-daemon")),
        }
        .run(&args);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn call(route: fn(&str) -> (u16, String), args: &[&str]) -> (i32, String, String, Vec<Request>) {
        let (port, log) = fake_daemon(route);
        let home = tempfile::tempdir().unwrap();
        // Makinede kurulu gerçek arayüz bulunup açılmasın.
        fs::create_dir_all(home.path().join("config")).unwrap();
        fs::write(home.path().join("config/config.json"), r#"{"popupCommand":"/yok/ui"}"#).unwrap();
        let (code, out, err) = cli_run(port, home.path(), args, false);
        let requests = log.lock().unwrap().clone();
        (code, out, err, requests)
    }

    fn ok(body: &str) -> (u16, String) {
        (200, body.to_string())
    }

    const RESULT: &str = r#"{"translation":"selam","from":"en","to":"tr","engine":"offline","provider":"bergamot","ms":12,"cached":true}"#;

    #[test]
    fn translate_sends_flags_and_prints() {
        let (code, out, err, req) = call(|_| ok(RESULT), &["t", "hello", "--to", "tr", "world", "--engine", "offline"]);
        assert_eq!((code, out.as_str(), err.as_str()), (0, "selam\n", ""));
        assert_eq!(req[0].line, "POST /v1/translate");
        assert_eq!(req[0].body, r#"{"text":"hello world","to":"tr","engine":"offline"}"#);
        assert!(req[0].head.contains("Connection: close"));
        assert!(req[0].head.contains("Content-Type: application/json"));
    }

    #[test]
    fn translate_stdin_json_and_tty_footer() {
        let (code, out, _, req) = call(|_| ok(r#"{"translation":"a","ms":3.0,"list":[]}"#), &["--json"]);
        assert_eq!(code, 0);
        assert_eq!(out, "{\n  \"translation\": \"a\",\n  \"ms\": 3,\n  \"list\": []\n}\n");
        assert_eq!(req[0].body, r#"{"text":"stdin metni\n"}"#);

        let (port, _) = fake_daemon(|_| ok(RESULT));
        let home = tempfile::tempdir().unwrap();
        let (_, _, err) = cli_run(port, home.path(), &["hi"], true);
        assert_eq!(err, "\x1b[2m[en → tr · çevrimdışı/bergamot · 12 ms · önbellek]\x1b[0m\n");
    }

    #[test]
    fn empty_text_and_help() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(cli_run(1, home.path(), &["t", "  "], false), (1, HELP.into(), String::new()));
        for h in ["help", "-h", "--help"] {
            assert_eq!(cli_run(1, home.path(), &[h], false), (0, HELP.into(), String::new()));
        }
    }

    #[test]
    fn server_error_message_and_fallback() {
        let (code, out, err, _) = call(|_| (400, r#"{"error":{"message":"Olmadı","code":"x"}}"#.into()), &["hi"]);
        assert_eq!((code, out.as_str(), err.as_str()), (1, "", "Hata: Olmadı\n"));
        let (code, _, err, _) = call(|_| (502, "{}".into()), &["config"]);
        assert_eq!((code, err.as_str()), (1, "Hata: HTTP 502\n"));
    }

    #[test]
    fn status_and_stop() {
        let home = tempfile::tempdir().unwrap();
        // Dinleyicisi kapatılmış bir port: bağlantı reddedilir.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(cli_run(closed, home.path(), &["status"], false), (3, "Daemon çalışmıyor.\n".into(), "".into()));
        assert_eq!(cli_run(closed, home.path(), &["stop"], false), (0, "Daemon durduruldu.\n".into(), "".into()));

        let (code, out, _, _) = call(|_| ok(r#"{"a":{"b":1}}"#), &["status"]);
        assert_eq!((code, out.as_str()), (0, "{\n  \"a\": {\n    \"b\": 1\n  }\n}\n"));
        let (code, out, _, req) = call(|_| ok("{}"), &["stop"]);
        assert_eq!((code, out.as_str()), (0, "Daemon durduruldu.\n"));
        assert_eq!(req[0].line, "POST /v1/shutdown");
        assert!(req[0].head.contains("Content-Length: 0"));
    }

    #[test]
    fn packs_commands() {
        let (_, out, _, _) = call(|_| ok(r#"{"installed":[{"id":"en-tr","version":"1.0","source":"mozilla"}]}"#), &["packs"]);
        assert_eq!(out, "en-tr    v1.0    mozilla\n");
        let (_, out, _, _) = call(|_| ok(r#"{"installed":[]}"#), &["packs", "list"]);
        assert_eq!(out, "Kurulu paket yok. Örnek: translate-cli packs install en-tr tr-en\n");
        let catalog = |_: &str| {
            ok(r#"{"packs":[{"id":"en-tr","version":"2.1","size":25250000,"installed":true},
                {"id":"en-de","version":"1","size":1000000,"installed":false,"experimental":true}]}"#)
        };
        let (_, out, _, _) = call(catalog, &["packs", "available"]);
        assert_eq!(out, "✓ en-tr    v2.1      25.3 MB\n  en-de    v1         1.0 MB  (deneysel)\n");
        let (_, out, _, _) = call(catalog, &["packs", "available", "DE"]);
        assert_eq!(out, "  en-de    v1         1.0 MB  (deneysel)\n");
        let (code, out, _, req) = call(|_| ok("{}"), &["packs", "remove", "en-tr", "a b"]);
        assert_eq!((code, out.as_str()), (0, "en-tr kaldırıldı\na b kaldırıldı\n"));
        assert_eq!(req[1].line, "DELETE /v1/packs/a%20b");
        let (code, _, err, _) = call(|_| ok("{}"), &["packs", "install"]);
        assert_eq!((code, err.as_str()), (1, "Hata: Örnek: translate-cli packs install en-tr tr-en\n"));
        let (code, _, err, _) = call(|_| ok("{}"), &["packs", "foo"]);
        assert_eq!((code, err.as_str()), (1, "Hata: Bilinmeyen alt komut: packs foo\n"));
    }

    #[test]
    fn config_commands_and_values() {
        let (_, out, _, req) = call(|_| ok(r#"{"port":1}"#), &["config", "set", "historyLimit", "50"]);
        assert_eq!(out, "{\n  \"port\": 1\n}\n");
        assert_eq!((req[0].line.as_str(), req[0].body.as_str()), ("PATCH /v1/config", r#"{"historyLimit":50}"#));
        let (code, _, err, _) = call(|_| ok("{}"), &["config", "x"]);
        assert_eq!((code, err.as_str()), (1, "Hata: Bilinmeyen alt komut: config x\n"));
        for (raw, expected) in [
            ("true", json!(true)),
            ("false", json!(false)),
            ("", json!("")),
            ("  ", json!(0)),
            (" 12 ", json!(12)),
            ("1e3", json!(1000)),
            (".5", json!(0.5)),
            ("0x1F", json!(31)),
            ("-0x1", json!("-0x1")),
            ("Infinity", Value::Null),
            ("inf", json!("inf")),
            ("nan", json!("nan")),
            ("tr", json!("tr")),
            ("1_000", json!("1_000")),
        ] {
            assert_eq!(config_value(raw), expected, "{raw:?}");
        }
    }

    #[test]
    fn history_limit() {
        let items = |_: &str| {
            let list: Vec<Value> =
                (0..12).map(|i| json!({"from":"en","to":"tr","text":format!("t{i}"),"translation":"ç"})).collect();
            ok(&json!({ "items": list }).to_string())
        };
        let count = |args: &[&str]| call(items, args).1.lines().count() / 2;
        assert!(call(items, &["history", "1"]).1 == "[en→tr] t0\n   ç\n");
        assert_eq!(count(&["history"]), 10);
        assert_eq!(count(&["history", "abc"]), 10);
        assert_eq!(count(&["history", "0"]), 10);
        assert_eq!(count(&["history", "-2"]), 10);
        assert_eq!(count(&["history", "2.9"]), 2);
        assert_eq!(count(&["history", "99"]), 12);
    }

    #[test]
    fn notify_and_ocr() {
        notes();
        let (code, out, err, _) = call(|_| ok(RESULT), &["notify"]);
        assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
        assert_eq!(notes(), [("Çeviri (en → tr)".to_string(), "selam".to_string())]);

        let (code, _, err, _) = call(|_| (404, r#"{"error":{"message":"Seçim yok"}}"#.into()), &["notify"]);
        assert_eq!((code, err.as_str()), (1, ""));
        assert_eq!(notes(), [("Çeviri yapılamadı".to_string(), "Seçim yok".to_string())]);

        let (code, out, _, req) = call(|_| ok(RESULT), &["ocr"]);
        assert_eq!((code, out.as_str(), req[0].body.as_str()), (0, "selam\n", r#"{"shortcut":true}"#));
        assert_eq!(notes()[0].0, "Ekrandan çeviri (en → tr)");

        let (code, _, err, _) =
            call(|_| (400, r#"{"error":{"message":"İptal","code":"ocr_cancelled"}}"#.into()), &["ocr"]);
        assert_eq!((code, err.as_str()), (1, "Hata: İptal\n"));
        assert!(notes().is_empty());
        let (code, _, err, _) = call(|_| (409, r#"{"error":{"message":"sürüyor","code":"ocr_busy"}}"#.into()), &["ocr"]);
        assert_eq!((code, err.as_str(), notes().len()), (0, "", 0));
        call(|_| (500, r#"{"error":{"message":"Bozuk"}}"#.into()), &["ocr"]);
        assert_eq!(notes(), [("Ekrandan çeviri yapılamadı".to_string(), "Bozuk".to_string())]);
        // Eklenti kapalıyken kısayola basılırsa kullanıcı nedenini bildirimde görür.
        call(|_| (409, r#"{"error":{"message":"Eklentiler'den açın","code":"plugin_disabled"}}"#.into()), &["ocr"]);
        assert_eq!(notes(), [("Ekrandan çeviri yapılamadı".to_string(), "Eklentiler'den açın".to_string())]);
    }

    #[test]
    fn popup_open_and_pid_file() {
        let (port, _) = fake_daemon(|_| ok("{}"));
        let home = tempfile::tempdir().unwrap();
        let ui = home.path().join("ui");
        let got = home.path().join("args");
        write_script(&ui, &format!("echo \"$@\" >> '{}'", got.display()));
        fs::create_dir_all(home.path().join("config")).unwrap();
        fs::create_dir_all(home.path().join("data")).unwrap();
        fs::write(home.path().join("config/config.json"), json!({"popupCommand": ui}).to_string()).unwrap();

        // Eski popup: komut satırında translate_app geçen süreç kapatılır.
        let mut old = Command::new("/bin/sh").args(["-c", "read x", "translate_app"]).stdin(Stdio::piped()).spawn().unwrap();
        let pid_file = home.path().join("data/popup.pid");
        fs::write(&pid_file, old.id().to_string()).unwrap();
        assert_eq!(cli_run(port, home.path(), &["popup"], false).0, 0);
        assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert!(fs::read_to_string(&pid_file).unwrap().parse::<u32>().is_ok());
        assert_eq!(cli_run(port, home.path(), &["open"], false).0, 0);

        let start = Instant::now();
        let mut lines = Vec::new();
        while lines.len() < 2 && start.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(20));
            lines = fs::read_to_string(&got).unwrap_or_default().lines().map(str::to_string).collect();
        }
        lines.sort();
        assert_eq!(lines, [format!("--popup --port={port}"), format!("--port={port}")]);

        // OCR sonucu bildirim yerine panelde açılır.
        notes();
        fs::remove_file(&got).unwrap();
        let (ocr_port, requests) = fake_daemon(|_| ok(r#"{"image":"translate-ocr-1"}"#));
        assert_eq!(cli_run(ocr_port, home.path(), &["ocr"], false).0, 0);
        assert!(requests.lock().unwrap().iter().any(|r| r.body == r#"{"shortcut":true,"captureOnly":true}"#));
        let file = home.path().join(format!("data/ocr-{}.json", std::process::id()));
        assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"image":"translate-ocr-1"}"#);
        assert!(file.with_extension("json.show").exists());
        let start = Instant::now();
        let mut line = String::new();
        while line.is_empty() && start.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(20));
            line = fs::read_to_string(&got).unwrap_or_default();
        }
        assert_eq!(line.trim(), format!("--popup --port={ocr_port} --ocr-file={}", file.display()));
        assert!(notes().is_empty());

        // İptalde gizli panel kapatılır, dosya bırakılmaz.
        fs::remove_file(&file).unwrap();
        fs::remove_file(file.with_extension("json.show")).unwrap();
        let app = home.path().join("translate_app");
        write_script(&app, "sleep 3");
        fs::write(home.path().join("config/config.json"), json!({"popupCommand": app}).to_string()).unwrap();
        let (bad_port, _) = fake_daemon(|_| (400, r#"{"error":{"message":"İptal","code":"ocr_cancelled"}}"#.into()));
        assert_eq!(cli_run(bad_port, home.path(), &["ocr"], false).0, 1);
        assert!(!file.exists() && !file.with_extension("json.show").exists());
        let held = fs::File::create(home.path().join("data/ocr.lock")).unwrap();
        // SAFETY: geçerli tanıtıcı.
        unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) };
        assert_eq!(cli_run(bad_port, home.path(), &["ocr"], false).0, 0);

        fs::write(home.path().join("config/config.json"), r#"{"popupCommand":"/yok/ui"}"#).unwrap();
        let (code, _, err) = cli_run(port, home.path(), &["open"], false);
        assert_eq!((code, err.as_str()), (1, "Hata: Arayüz kurulu değil. Kurulum için README'deki adımlara bakın.\n"));
    }

    #[test]
    fn ensure_daemon_spawns_and_reports_failure() {
        let home = tempfile::tempdir().unwrap();
        write_script(&home.path().join("fake-daemon"), "echo \"arg=$1 sid=$(ps -o sid= -p $$ | tr -d ' ') pid=$$\"");
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (code, _, err) = cli_run(closed, home.path(), &["config"], false);
        let log = home.path().join("data/daemon.log");
        assert_eq!(code, 1);
        assert_eq!(err, format!("Hata: Daemon başlatılamadı. Ayrıntı: {}\n", log.display()));
        let text = fs::read_to_string(log).unwrap();
        let mut parts = text.split_whitespace();
        assert_eq!(parts.next(), Some("arg=daemon"));
        let sid = parts.next().unwrap().trim_start_matches("sid=");
        assert_eq!(sid, parts.next().unwrap().trim_start_matches("pid="));
    }

    #[test]
    fn port_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        assert_eq!(read_port(None, &file), Some(DEFAULT_PORT));
        fs::write(&file, r#"{"port":5000}"#).unwrap();
        assert_eq!(read_port(None, &file), Some(5000));
        assert_eq!(read_port(Some(""), &file), Some(5000));
        assert_eq!(read_port(Some("6000"), &file), Some(6000));
        assert_eq!(read_port(Some("abc"), &file), None);
        fs::write(&file, r#"{"port":0}"#).unwrap();
        assert_eq!(read_port(None, &file), Some(DEFAULT_PORT));
        fs::write(&file, "bozuk").unwrap();
        assert_eq!(read_port(None, &file), Some(DEFAULT_PORT));
    }

    #[test]
    fn response_framing() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked, false).unwrap(), Some((200, b"abcde".to_vec())));
        assert_eq!(parse_response(&chunked[..chunked.len() - 9], false).unwrap(), None);
        assert!(parse_response(&chunked[..chunked.len() - 9], true).is_err());
        let sized = b"HTTP/1.1 404 NF\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(parse_response(sized, false).unwrap(), Some((404, b"{}".to_vec())));
        let until_eof = b"HTTP/1.1 200 OK\r\n\r\nab";
        assert_eq!(parse_response(until_eof, false).unwrap(), None);
        assert_eq!(parse_response(until_eof, true).unwrap(), Some((200, b"ab".to_vec())));
        assert_eq!(mb(250_000.0), "0.3 MB");
        assert_eq!(mb(750_000.0), "0.8 MB");
    }

    #[test]
    fn request_timeout() {
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        let e = http(port, "GET", "/v1/health", None, Duration::from_millis(100)).unwrap_err();
        assert_eq!(e.message, "The operation was aborted due to timeout");
    }

    #[test]
    fn closed_output_does_not_panic() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        let home = tempfile::tempdir().unwrap();
        let code = Cli {
            paths: Paths::from_dirs(home.path().join("c"), home.path().join("d")),
            port: None,
            out: &mut Broken,
            err: &mut Broken,
            stderr_tty: true,
            read_stdin: || Ok(String::new()),
            notify: record_notify,
            spawn_window: platform::spawn_detached, // gerçek systemd'ye dokunulmaz
            daemon_exe: None,
        }
        .run(&["help".into()]);
        assert_eq!(code, 0);
    }
}
