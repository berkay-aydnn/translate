//! Gerçek daemon süreciyle uçtan uca dayanıklılık testleri. Ağ, pano, bildirim ve gerçek oturum kullanılmaz:
//! PATH yalnız sahte araçları içerir (node yoktur), tepsi `dbus-run-session` altında çalışır.
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const EXE: &str = env!("CARGO_BIN_EXE_translate-cli");

fn eventually(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
    while !f() {
        assert!(Instant::now() < end, "süre doldu: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Betiği ayrı süreç yazar; paralel testlerde "Text file busy" oluşmasın.
fn script(path: &Path, body: &str) {
    let ok = Command::new("/bin/sh")
        .args(["-c", "printf '#!/bin/sh\\n%s\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .args([path.as_os_str(), body.as_ref()])
        .status()
        .unwrap();
    assert!(ok.success());
}

/// Kurulu paketin kopyası; kurulu değilse test çeviri kısmını atlar.
fn copy_pack(home: &Path, id: &str) -> bool {
    let installed = Path::new(&std::env::var("HOME").unwrap_or_default()).join(".local/share/translate/packs").join(id);
    let Ok(files) = fs::read_dir(&installed) else { return false };
    let dir = home.join("data/packs").join(id);
    fs::create_dir_all(&dir).unwrap();
    for f in files.flatten() {
        fs::copy(f.path(), dir.join(f.file_name())).unwrap();
    }
    true
}

struct Sandbox {
    dir: tempfile::TempDir,
    port: u16,
}

impl Sandbox {
    fn new(plugins: Value) -> Self {
        let dir = tempfile::Builder::new().prefix("translate-e2e").tempdir().unwrap();
        for sub in ["config", "data", "bin", "tmp"] {
            fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let config = json!({ "engine": "offline" });
        fs::write(dir.path().join("config/config.json"), config.to_string()).unwrap();
        fs::write(dir.path().join("config/plugins.json"), plugins.to_string()).unwrap();
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        Self { dir, port }
    }
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }
    /// Temiz ortam: PATH'te yalnız sahte araçlar var.
    fn env(&self, c: &mut Command) {
        c.env_clear()
            .env("PATH", self.path("bin"))
            .env("HOME", self.dir.path())
            .env("TMPDIR", self.path("tmp"))
            .env("TRANSLATE_APP_HOME", self.dir.path())
            .env("TRANSLATE_APP_PORT", self.port.to_string());
    }
    fn daemon_with(&self, out: Stdio, err: Stdio) -> Daemon {
        let mut c = Command::new(EXE);
        self.env(&mut c);
        let child = c.arg("daemon").stdin(Stdio::null()).stdout(out).stderr(err).spawn().unwrap();
        let daemon = Daemon { child, port: self.port };
        eventually("daemon hazır", Duration::from_secs(10), || daemon.try_call("GET", "/v1/health", "").is_some());
        daemon
    }
    fn daemon(&self) -> Daemon {
        self.daemon_with(Stdio::null(), Stdio::null())
    }
    /// Bu deneme alanına ait çalışan süreçlerin pid ve komut satırları.
    fn processes(&self) -> Vec<(i32, String)> {
        let mark = format!("TRANSLATE_APP_HOME={}", self.dir.path().display());
        let mut out = Vec::new();
        for e in fs::read_dir("/proc").unwrap().flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
            let env = fs::read(e.path().join("environ")).unwrap_or_default();
            if String::from_utf8_lossy(&env).split('\0').any(|v| v == mark) {
                let cmd = fs::read(e.path().join("cmdline")).unwrap_or_default();
                out.push((pid, String::from_utf8_lossy(&cmd).replace('\0', " ")));
            }
        }
        out
    }
    fn running(&self, what: &str) -> bool {
        self.processes().iter().any(|(_, c)| c.contains(what))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        for (pid, _) in self.processes() {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

struct Daemon {
    child: Child,
    port: u16,
}

impl Daemon {
    fn send(&self, method: &str, path: &str, body: &str) -> std::io::Result<TcpStream> {
        let mut s = TcpStream::connect(("127.0.0.1", self.port))?;
        s.set_read_timeout(Some(Duration::from_secs(150)))?;
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            self.port,
            body.len()
        );
        s.write_all(request.as_bytes())?;
        Ok(s)
    }
    fn try_call(&self, method: &str, path: &str, body: &str) -> Option<(u16, Value)> {
        let mut raw = String::new();
        self.send(method, path, body).ok()?.read_to_string(&mut raw).ok()?;
        let status = raw.split(' ').nth(1)?.parse().ok()?;
        Some((status, serde_json::from_str(raw.split_once("\r\n\r\n")?.1).ok()?))
    }
    fn call(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        self.try_call(method, path, body).expect("yanıt")
    }
    fn signal(&self, s: i32) {
        unsafe { libc::kill(self.child.id() as i32, s) };
    }
    fn exits(&mut self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_dirs(s: &Sandbox) -> usize {
    fs::read_dir(s.path("tmp")).unwrap().count()
}

fn ocr_sandbox(spectacle: &str) -> Sandbox {
    let s = Sandbox::new(json!({ "ocr": { "enabled": true, "languages": "eng" } }));
    // spectacle -r -b -n -o <dosya>
    script(&s.path("bin/spectacle"), spectacle);
    script(&s.path("bin/tesseract"), r#"if [ "$1" = --version ]; then echo tesseract 5; else echo "Good morning."; fi"#);
    s
}

#[test]
fn log_reader_closing_does_not_break_shutdown_or_history() {
    let s = Sandbox::new(json!({}));
    let mut d = s.daemon_with(Stdio::piped(), Stdio::piped());
    // Günlüğü okuyan süreç öldü (`daemon | head`, günlük servisi yeniden başladı...).
    drop(d.child.stdout.take());
    drop(d.child.stderr.take());
    d.call("PATCH", "/v1/plugins/tray", r#"{"enabled":false}"#);
    d.signal(libc::SIGTERM);
    assert!(d.exits(Duration::from_secs(8)), "SIGTERM sonrası daemon kapanmadı");
}

#[test]
fn ocr_end_to_end_without_node() {
    let s = ocr_sandbox(r#"echo png > "$5""#);
    let models = copy_pack(s.dir.path(), "en-tr");
    let mut d = s.daemon();
    let (status, body) = d.call("POST", "/v1/ocr-translate", "{}");
    if models {
        assert_eq!(status, 200, "{body}");
        assert_eq!((&body["source"], &body["engine"]), (&json!("ocr"), &json!("offline")), "{body}");
        assert!(body["translation"].as_str().unwrap().to_lowercase().contains("günaydın"), "{body}");
        assert_eq!(d.call("GET", "/v1/history", "").1["items"][0]["source"], "ocr");
    }
    assert_eq!(temp_dirs(&s), 0, "geçici klasör kalmamalı");
    d.signal(libc::SIGTERM);
    assert!(d.exits(Duration::from_secs(4)));
    eventually("bütün alt süreçler kapandı", Duration::from_secs(3), || s.processes().is_empty());
}

#[test]
fn ocr_stops_when_the_client_disconnects() {
    let s = ocr_sandbox("exec /bin/sleep 60.25");
    let d = s.daemon();
    let client = d.send("POST", "/v1/ocr-translate", "{}").unwrap();
    eventually("bölge seçimi açıldı", Duration::from_secs(5), || s.running("60.25"));
    let ocr = s.processes().into_iter().find(|(_, c)| c.contains("ocr-cli")).unwrap();
    assert!(comm(ocr.0) == "translate-ocr" && ocr.1.starts_with("translate-ocr "), "{ocr:?}");
    assert_eq!(d.call("POST", "/v1/ocr-translate", "{}").1["error"]["code"], "ocr_busy");
    drop(client);
    eventually("bölge seçimi kapandı", Duration::from_secs(6), || !s.running("60.25") && !s.running("ocr-cli"));
    eventually("geçici klasör silindi", Duration::from_secs(1), || temp_dirs(&s) == 0);
    // Yeni istek kabul edilir.
    let _again = d.send("POST", "/v1/ocr-translate", "{}").unwrap();
    eventually("bölge seçimi yeniden açıldı", Duration::from_secs(5), || s.running("60.25"));
}

#[test]
fn ocr_dies_with_the_daemon() {
    for sig in [libc::SIGTERM, libc::SIGKILL] {
        let s = ocr_sandbox("exec /bin/sleep 60.5");
        let mut d = s.daemon();
        let _client = d.send("POST", "/v1/ocr-translate", "{}").unwrap();
        eventually("bölge seçimi açıldı", Duration::from_secs(5), || s.running("60.5"));
        d.signal(sig);
        assert!(d.exits(Duration::from_secs(4)));
        eventually("alt süreçler kapandı", Duration::from_secs(4), || s.processes().is_empty());
        assert_eq!(temp_dirs(&s), 0);
    }
}

#[test]
fn event_streams_cannot_lock_out_other_requests() {
    let s = Sandbox::new(json!({}));
    let d = s.daemon();
    let mut streams = Vec::new();
    for _ in 0..80 {
        let mut c = d.send("GET", "/v1/events", "").unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // 503 alan istemci bağlantısını bırakır, 200 alan açık tutar.
        let mut buf = [0; 512];
        if c.read(&mut buf).is_ok_and(|n| buf[..n].starts_with(b"HTTP/1.1 200")) {
            streams.push(c);
        }
    }
    let reply = d.try_call("GET", "/v1/health", "");
    assert_eq!(reply.map(|r| r.0), Some(200), "olay akışları bütün bağlantıları doldurdu");
    // Kapanan akışların yerleri geri verilir.
    drop(streams);
    eventually("yer açıldı", Duration::from_secs(5), || {
        let mut c = d.send("GET", "/v1/events", "").unwrap();
        let mut buf = [0; 64];
        c.read(&mut buf).is_ok_and(|n| buf[..n].starts_with(b"HTTP/1.1 200"))
    });
}

#[test]
fn shutdown_and_status_do_not_wait_for_a_long_translation() {
    let s = Sandbox::new(json!({}));
    if !copy_pack(s.dir.path(), "en-tr") {
        return;
    }
    let mut d = s.daemon();
    let text = "The committee discussed the annual report and decided to postpone the vote. ".repeat(250);
    let body = json!({ "text": text, "from": "en", "to": "tr", "engine": "offline" }).to_string();
    let _client = d.send("POST", "/v1/translate", &body).unwrap();
    eventually("motor çalışıyor", Duration::from_secs(5), || s.running("engine-worker"));
    std::thread::sleep(Duration::from_millis(500));
    let engine = s.processes().into_iter().find(|(_, c)| c.contains("engine-worker")).unwrap();
    assert!(comm(engine.0) == "translate-motor" && engine.1.starts_with("translate-motor "), "{engine:?}");
    let begun = Instant::now();
    assert_eq!(d.call("GET", "/v1/status", "").0, 200);
    assert_eq!(d.call("PATCH", "/v1/config", r#"{"offlineIdleUnloadSeconds":60}"#).0, 200);
    assert!(begun.elapsed() < Duration::from_secs(1), "durum sorgusu bekledi");
    let begun = Instant::now();
    d.signal(libc::SIGTERM);
    assert!(d.exits(Duration::from_secs(4)), "kapanış çeviriyi bekledi");
    eprintln!("kapanış: {:?}", begun.elapsed());
    eventually("motor kapandı", Duration::from_secs(2), || s.processes().is_empty());
}

fn comm(pid: i32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim().to_string()
}

/// Süreci özel bir D-Bus oturumunda çalıştırır; gerçek oturuma dokunmaz.
fn session(s: &Sandbox, shell: &str) -> Option<Child> {
    if !Path::new("/usr/bin/dbus-run-session").exists() || !Path::new("/usr/bin/gdbus").exists() {
        return None;
    }
    let mut c = Command::new("/usr/bin/dbus-run-session");
    s.env(&mut c);
    c.env("PATH", format!("{}:/usr/bin:/bin", s.path("bin").display()));
    Some(c.args(["--", "/bin/sh", "-c", shell]).env("EXE", EXE).stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap())
}

#[test]
fn popup_opened_from_tray_survives_disabling_the_tray() {
    let s = Sandbox::new(json!({ "tray": { "enabled": true } }));
    let popup = s.path("bin/translate_app");
    script(&popup, "exec /bin/sleep 61.75");
    let config = json!({ "engine": "offline", "popupCommand": popup });
    fs::write(s.path("config/config.json"), config.to_string()).unwrap();
    // Scope isteği yalnız sahte araca gider.
    script(&s.path("bin/busctl"), &format!("echo \"$*\" >> '{}'", s.path("scope").display()));
    let Some(child) = session(&s, "exec \"$EXE\" daemon") else { return };
    let d = Daemon { child, port: s.port };
    let pid = || d.try_call("GET", "/v1/plugins", "").and_then(|r| r.1["processes"]["tray"]["pid"].as_i64());
    eventually("tepsi başladı", Duration::from_secs(5), || pid().is_some());
    let tray = pid().unwrap() as i32;
    eventually("tepsinin adı", Duration::from_secs(2), || comm(tray) == "translate-tray");
    assert_eq!(comm(d.call("GET", "/v1/health", "").1["pid"].as_i64().unwrap() as i32), "translate-cli");
    let cmdline = fs::read_to_string(format!("/proc/{tray}/cmdline")).unwrap();
    assert!(cmdline.starts_with("translate-tray\0tray\0"), "{cmdline:?}");
    let bus = || -> Option<String> {
        let env = fs::read(format!("/proc/{tray}/environ")).ok()?;
        let env = String::from_utf8_lossy(&env).into_owned();
        env.split('\0').find_map(|v| v.strip_prefix("DBUS_SESSION_BUS_ADDRESS=").map(String::from))
    };
    let bus = bus().expect("özel oturum adresi");
    assert!(std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref() != Some(&bus), "gerçek oturum kullanılmamalı");
    let click = || {
        Command::new("/usr/bin/gdbus")
            .args(["call", "--address", &bus, "--dest", &format!("org.kde.StatusNotifierItem-{tray}-1")])
            .args(["--object-path", "/StatusNotifierItem", "--method", "org.kde.StatusNotifierItem.Activate", "1", "1"])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    eventually("tepsi tıklaması", Duration::from_secs(5), click);
    eventually("popup açıldı", Duration::from_secs(5), || s.running("61.75"));
    eventually("scope isteği", Duration::from_secs(5), || s.path("scope").exists());
    let popup_pid = fs::read_to_string(s.path("data/popup.pid")).unwrap();
    let scope = fs::read_to_string(s.path("scope")).unwrap();
    let unit = format!("StartTransientUnit ssa(sv)a(sa(sv)) app-dev.berkay.translate_app-{popup_pid}");
    assert!(scope.contains(&unit) && scope.contains(&format!(" PIDs au 1 {popup_pid} Slice s app.slice ")), "{scope}");
    let sleeping = s.processes().into_iter().find(|(_, c)| c.contains("61.75")).unwrap().0;
    assert_eq!(sleeping.to_string(), popup_pid, "popup.pid pencerenin kendisi");
    assert_eq!(d.call("PATCH", "/v1/plugins/tray", r#"{"enabled":false}"#).0, 200);
    eventually("tepsi kapandı", Duration::from_secs(3), || !Path::new(&format!("/proc/{tray}")).exists());
    std::thread::sleep(Duration::from_millis(500));
    assert!(s.running("61.75"), "popup tepsiyle birlikte öldü");
}

/// Kısayol API'si yalnız PATH'teki sahte araçlara gider.
#[test]
fn shortcuts_and_ocr_languages_over_http() {
    let s = Sandbox::new(json!({ "ocr": { "enabled": false, "languages": "tur" } }));
    fs::create_dir_all(s.path("state")).unwrap();
    let state = format!("S='{}'\n", s.path("state").display());
    script(&s.path("bin/busctl"), &(state + include_str!("data/fake-busctl.sh")));
    script(&s.path("bin/kbuildsycoca6"), "exit 0");
    script(&s.path("bin/tesseract"), "printf 'List (2):\\neng\\nosd\\n'");
    fs::write(s.path("state/foreign"), "134217815|Aç|baska|Başka\n").unwrap(); // Alt+W
    let mut c = Command::new(EXE);
    s.env(&mut c);
    c.env("XDG_CURRENT_DESKTOP", "KDE");
    let start = |c: &mut Command| {
        let child = c.arg("daemon").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let d = Daemon { child, port: s.port };
        eventually("daemon hazır", Duration::from_secs(10), || d.try_call("GET", "/v1/health", "").is_some());
        d
    };
    // Taşınabilir kip (TRANSLATE_APP_HOME) masaüstü kısayollarını değiştiremez.
    let portable = start(&mut c);
    let (status, body) = portable.call("PATCH", "/v1/shortcuts/ocr", r#"{"keys":"Alt+Shift+Q"}"#);
    assert_eq!((status, &body["error"]["code"]), (501, &json!("shortcuts_unsupported")), "{body}");
    drop(portable);
    let mut c = Command::new(EXE);
    s.env(&mut c);
    c.env("XDG_CURRENT_DESKTOP", "KDE").env("TRANSLATE_ALLOW_SHORTCUTS", "1");
    let d = start(&mut c);

    let (status, view) = d.call("GET", "/v1/shortcuts", "");
    assert_eq!((status, &view["desktop"], &view["items"][0]["keys"]), (200, &json!("kde"), &json!("")), "{view}");
    let mut events = d.send("GET", "/v1/events", "").unwrap();
    let mut buf = vec![0; 4096];
    let mut seen = String::new();
    while !seen.contains("event: hello") {
        let n = events.read(&mut buf).unwrap();
        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    let (status, view) = d.call("PATCH", "/v1/shortcuts/ocr", r#"{"keys":"Alt+Shift+Q"}"#);
    assert_eq!((status, &view["items"][1]["keys"]), (200, &json!("Alt+Shift+Q")), "{view}");
    assert_eq!(d.call("GET", "/v1/shortcuts", "").1, view);
    events.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    while !seen.contains(&format!("event: shortcuts\ndata: {view}\n\n")) {
        let n = events.read(&mut buf).unwrap();
        assert!(n > 0);
        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    let exec = fs::read_to_string(s.path(".local/share/applications/dev.berkay.translate-ocr.desktop")).unwrap();
    assert!(exec.contains("translate-cli ocr\n"), "{exec}");

    let (status, check) = d.call("POST", "/v1/shortcuts/check", r#"{"id":"popup","keys":"alt+w"}"#);
    assert_eq!(status, 200);
    assert_eq!(check, json!({ "ok": false, "normalized": "Alt+W", "conflict": { "app": "Başka", "action": "Aç" }, "warning": null }));
    for (path, body, status, code) in [
        ("popup", r#"{"keys":"Alt+W","force":true}"#, 409, "shortcut_conflict"),
        ("popup", r#"{"keys":"Alt+Shift+Q"}"#, 409, "shortcut_conflict"),
        ("popup", r#"{"keys":"Shift+A"}"#, 400, "invalid_shortcut"),
        ("yok", r#"{"keys":"Alt+A"}"#, 404, "not_found"),
    ] {
        let (got, reply) = d.call("PATCH", &format!("/v1/shortcuts/{path}"), body);
        assert_eq!((got, &reply["error"]["code"]), (status, &json!(code)), "{path} {body}");
    }
    assert_eq!(d.call("DELETE", "/v1/shortcuts", "").0, 405);
    fs::write(s.path("state/down"), "").unwrap();
    assert_eq!(d.call("PATCH", "/v1/shortcuts/popup", r#"{"keys":"Alt+E"}"#).0, 501);
    assert_eq!(
        d.call("GET", "/v1/ocr/languages", "").1,
        json!({ "installed": ["eng"], "selected": ["tur"], "tesseract": true })
    );
}
