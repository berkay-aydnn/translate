//! Eski Node karşılığı (git b324596): daemon/src/daemon.js
use crate::{
    config::{Config, DEFAULT_PORT},
    engine::{Engine, OfflineEngine},
    error::{AppError, Result},
    events::EventBus,
    history::History,
    http::{HttpClient, RealHttp},
    ocr::OcrBridge,
    packs::PackManager,
    paths::Paths,
    plugin_host::PluginHost,
    plugins::PluginManager,
    server::{self, App},
    shortcuts::Shortcuts,
    translator::Translator,
    VERSION,
};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read},
    net::TcpListener,
    os::fd::{FromRawFd, IntoRawFd},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicI32, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

/// Kapanış bu sürede bitmezse süreç zorla sonlandırılır.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// Daemon'u ön planda çalıştırır; yalnız başlatma hatasında döner (kapanış süreci sonlandırır).
pub fn run() -> Result<()> {
    // İş parçacıkları açılmadan önce: glibc arenaları belleği şişirmesin.
    limit_malloc_arenas();
    server::started();
    let paths = Paths::resolve();

    // Dosyalara yazmadan önce portu al: ikinci bir daemon çalışanın dosyalarına dokunmasın.
    let env_port = std::env::var("TRANSLATE_APP_PORT").ok();
    let port = choose_port(env_port.as_deref(), &paths.config_file)?;
    let listener = bind(port)?;

    fs::create_dir_all(&paths.config_dir)?;
    fs::create_dir_all(&paths.packs_dir)?;

    let bus = Arc::new(EventBus::default());
    let config = Arc::new(Config::load(paths.config_file.clone(), bus.clone())?);
    let cfg = config.get();
    let http: Arc<dyn HttpClient> = Arc::new(RealHttp);
    let packs = PackManager::load(paths.packs_file.clone(), paths.packs_dir.clone(), bus.clone(), http.clone())?;
    // /proc/self/exe: binary paket güncellemesiyle değişse de çalışan sürüm açılabilir.
    let engine = Engine::new(std::path::PathBuf::from("/proc/self/exe"), cfg.offline_idle_unload_seconds);
    let history = History::load(paths.history_file.clone(), cfg.history_limit)?;
    let plugins = PluginManager::load(paths.plugins_file.clone(), bus.clone())?;
    let offline: Arc<dyn OfflineEngine> = engine.clone();
    let translator = Translator::new(config.clone(), packs.clone(), offline, history.clone(), plugins.clone(), bus.clone(), http);
    let plugin_host = PluginHost::new(plugins.clone(), port);
    let ocr = OcrBridge::new(plugins.clone(), port);

    follow_config(&bus, config.clone(), engine.clone(), history.clone())?;
    let host = plugin_host.clone();
    plugins.on_change(Box::new(move || host.sync()));

    let shutdown: Arc<dyn Fn(&str) + Send + Sync> = {
        let (host, history, engine) = (plugin_host.clone(), history.clone(), engine.clone());
        let closing = AtomicBool::new(false);
        Arc::new(move |reason: &str| {
            if closing.swap(true, Ordering::SeqCst) {
                return;
            }
            force_exit_after(SHUTDOWN_LIMIT);
            println!("[daemon] kapanıyor ({reason})");
            server::stop_accepting();
            host.stop_all();
            history.flush();
            engine.unload();
            std::process::exit(0);
        })
    };
    // Sinyaller eklenti süreçleri başlamadan önce yakalanır ki hiçbiri sahipsiz kalmasın.
    let on_signal = shutdown.clone();
    watch_signals(move |name| on_signal(name))?;

    plugins.watch();
    plugin_host.sync();

    println!("[daemon] translate-daemon {VERSION} → http://127.0.0.1:{port}");
    println!("[daemon] ayarlar: {}", paths.config_file.display());
    let enabled: Vec<String> = plugins
        .list()
        .iter()
        .filter(|p| p.get("enabled") == Some(&Value::Bool(true)))
        .filter_map(|p| p.get("name")?.as_str().map(String::from))
        .collect();
    println!("[daemon] açık eklentiler: {}", or_none(enabled));
    println!("[daemon] paketler: {}", or_none(packs.list().into_iter().map(|p| p.id).collect()));

    let shortcuts = Shortcuts::new(&paths, bus.clone());
    let app = Arc::new(App {
        paths,
        port,
        config,
        packs,
        engine,
        history,
        plugins,
        plugin_host,
        ocr,
        shortcuts,
        translator,
        bus,
        shutdown: Box::new(move |reason| shutdown(reason)),
    });
    server::serve(listener, app);
    Ok(())
}

fn or_none(items: Vec<String>) -> String {
    if items.is_empty() {
        "(yok)".into()
    } else {
        items.join(", ")
    }
}

/// config değişince boşta kalma süresi ve geçmiş sınırı uygulanır.
fn follow_config(bus: &EventBus, config: Arc<Config>, engine: Arc<Engine>, history: Arc<History>) -> Result<()> {
    let events = bus.subscribe();
    thread::Builder::new().name("ayar".into()).stack_size(128 * 1024).spawn(move || {
        for (name, _) in events {
            if name == "config" {
                let c = config.get();
                engine.set_idle_seconds(c.offline_idle_unload_seconds);
                history.set_limit(c.history_limit);
            }
        }
    })?;
    Ok(())
}

/// Öncelik: TRANSLATE_APP_PORT (CLI ile aynı) → config.json → varsayılan.
fn choose_port(env: Option<&str>, config_file: &Path) -> Result<u16> {
    let from_env = env
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|n| n.fract() == 0.0 && *n > 0.0);
    match from_env {
        Some(n) if n <= f64::from(u16::MAX) => Ok(n as u16),
        Some(n) => Err(AppError::new(500, "error", format!("Geçersiz port: {n}"))),
        None => Ok(config_port(config_file)),
    }
}

/// config.json'u değiştirmeden okur; Config::load ile aynı kural (1024-65535 arası tam sayı).
fn config_port(file: &Path) -> u16 {
    fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.get("port")?.as_f64())
        .filter(|n| n.fract() == 0.0 && (1024.0..=65535.0).contains(n))
        .map_or(DEFAULT_PORT, |n| n as u16)
}

/// Port Linux'un geçici port aralığında: sıradan bir giden bağlantı onu kapanıştan sonra ~60 sn (TIME_WAIT) tutabilir.
/// Portu dinleyen biri varsa hemen hata verilir; yoksa boşalması beklenir.
const BIND_WAIT: Duration = Duration::from_secs(65);

fn bind(port: u16) -> Result<TcpListener> {
    let deadline = std::time::Instant::now() + BIND_WAIT;
    loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => return Ok(listener),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                if has_listener(port) || std::time::Instant::now() >= deadline {
                    return Err(AppError::new(500, "error", format!("Port {port} kullanımda. Daemon zaten çalışıyor olabilir (translate-cli status).")));
                }
                thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn has_listener(port: u16) -> bool {
    match std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)) {
        // Aynı porttan kendine bağlanma (TCP self-connect) dinleyici sayılmaz.
        Ok(s) => s.local_addr().ok() != s.peer_addr().ok(),
        Err(e) => e.kind() != io::ErrorKind::ConnectionRefused,
    }
}

fn limit_malloc_arenas() {
    #[cfg(target_env = "gnu")]
    // SAFETY: mallopt yalnız ayırıcı ayarını değiştirir.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

fn force_exit_after(limit: Duration) {
    let spawned = thread::Builder::new().name("bekci".into()).stack_size(64 * 1024).spawn(move || {
        thread::sleep(limit);
        eprintln!("[daemon] kapanış {} sn içinde bitmedi, zorla çıkılıyor", limit.as_secs());
        // SAFETY: _exit atexit işleyicilerini çalıştırmadan süreci bitirir; kilitlenmiş kapanışta istenen budur.
        unsafe { libc::_exit(0) };
    });
    if let Err(e) = spawned {
        eprintln!("[daemon] kapanış bekçisi açılamadı: {e}");
    }
}

/// Sinyal işleyicisinin yazdığı borunun ucu.
static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(signal: libc::c_int) {
    // Yalnız async-signal-safe işlemler; errno korunur.
    // SAFETY: __errno_location iş parçacığına özgü geçerli bir işaretçidir; write'a tek baytlık yerel tampon verilir.
    unsafe {
        let errno = *libc::__errno_location();
        let byte = signal as u8;
        libc::write(SIGNAL_PIPE.load(Ordering::Relaxed), std::ptr::from_ref(&byte).cast(), 1);
        *libc::__errno_location() = errno;
    }
}

/// SIGINT/SIGTERM'i self-pipe ile ayrı iş parçacığına taşır. Sinyal maskesi değiştirilmez ve yakalanan
/// sinyaller exec'te varsayılana döner; bu yüzden hiçbir modülün alt sürecine bir şey miras kalmaz.
fn watch_signals(handle: impl Fn(&'static str) + Send + 'static) -> Result<()> {
    let mut fds = [0; 2];
    // SAFETY: fds iki elemanlıdır.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: yeni açılan okuma ucunun tek sahibi bu File olur.
    let mut reader = unsafe { fs::File::from_raw_fd(fds[0]) };
    // SAFETY: yazma ucu açık; işleyici asla bloklanmasın.
    unsafe { libc::fcntl(fds[1], libc::F_SETFL, libc::O_NONBLOCK) };
    // SAFETY: dosyanın sahipliğini süreç ömrü boyunca açık kalacak uca devrediyoruz.
    let writer = unsafe { fs::File::from_raw_fd(fds[1]) }.into_raw_fd();
    SIGNAL_PIPE.store(writer, Ordering::SeqCst);

    thread::Builder::new().name("sinyal".into()).stack_size(256 * 1024).spawn(move || {
        let mut byte = [0];
        // read_exact EINTR'de yeniden dener.
        while reader.read_exact(&mut byte).is_ok() {
            handle(if i32::from(byte[0]) == libc::SIGINT { "SIGINT" } else { "SIGTERM" });
        }
    })?;

    for signal in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: sıfırlanmış sigaction geçerlidir; işleyici yalnız async-signal-safe çağrılar yapar.
        let rc = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut())
        };
        if rc != 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process::Command, sync::mpsc};

    #[test]
    fn port_priority() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        assert_eq!(choose_port(None, &file).unwrap(), DEFAULT_PORT);
        assert!(!file.exists(), "port okumak dosya oluşturmaz");
        fs::write(&file, r#"{"port": 5000}"#).unwrap();
        assert_eq!(choose_port(None, &file).unwrap(), 5000);
        assert_eq!(choose_port(Some("6000"), &file).unwrap(), 6000);
        for ignored in ["", "abc", "0", "-5", "1.5"] {
            assert_eq!(choose_port(Some(ignored), &file).unwrap(), 5000, "{ignored:?}");
        }
        assert!(choose_port(Some("70000"), &file).is_err());
        for bad in [r#"{"port": 80}"#, r#"{"port": "5000"}"#, r#"{"port": 5000.5}"#, "bozuk"] {
            fs::write(&file, bad).unwrap();
            assert_eq!(choose_port(None, &file).unwrap(), DEFAULT_PORT, "{bad}");
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "bozuk", "bozuk dosyaya dokunulmaz");
    }

    #[test]
    fn busy_port_message() {
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let err = bind(port).unwrap_err();
        assert_eq!(err.message, format!("Port {port} kullanımda. Daemon zaten çalışıyor olabilir (translate-cli status)."));
    }

    #[test]
    fn signals_arrive_and_children_keep_defaults() {
        let (tx, rx) = mpsc::channel();
        watch_signals(move |name| {
            let _ = tx.send(name);
        })
        .unwrap();
        for (signal, name) in [(libc::SIGTERM, "SIGTERM"), (libc::SIGINT, "SIGINT")] {
            // SAFETY: işleyici kurulu.
            unsafe { libc::raise(signal) };
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), name);
        }
        // Alt süreçte SIGTERM varsayılan davranışta: kendini öldürebilmeli.
        let status = Command::new("/bin/sh").args(["-c", "kill -TERM $$; exit 0"]).status().unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGTERM));
    }
}
