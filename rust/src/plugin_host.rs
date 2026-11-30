//! Karşılığı: daemon/src/plugin-host.js
//!
//! Ayrı süreç olarak çalışan eklentileri (ör. sistem tepsisi) plugins.json'a göre başlatır/durdurur.
//! Kapalı eklentinin süreci yoktur → hiç bellek/CPU kullanmaz.
//!
//! Eklenti süreci `--port=<daemon portu>` argümanıyla başlatılır, daemon'un HTTP API'sini kullanır ve
//! daemon kapanınca (stdin kapanır) kendisi de çıkar. Eklentiler şimdilik Node ile çalışır.
use crate::{paths::Paths, plugins::PluginManager};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::Duration,
};

struct Spec {
    name: &'static str,
    /// Eklenti köküne göre giriş dosyası.
    entry: &'static str,
    node_args: &'static [&'static str],
}

// --jitless: boşta bekleyen tepsi sürecinin JIT'e ihtiyacı yok; RSS ~85 → ~62 MB.
const PROCESS_PLUGINS: &[Spec] = &[Spec { name: "tray", entry: "tray/index.js", node_args: &["--jitless"] }];

const MAX_RESTARTS: u32 = 3;

/// Eklenti kökü adayları, öncelik sırasıyla.
fn roots_from(env_dir: Option<PathBuf>, exe: Option<&Path>, data_dir: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = env_dir.into_iter().collect();
    if let Some(dir) = exe.and_then(Path::parent) {
        // Kurulum: <exe dizini>/../plugins; geliştirme: rust/target/<profil>/ → depo kökündeki plugins.
        for up in [1, 3] {
            if let Some(base) = dir.ancestors().nth(up) {
                roots.push(base.join("plugins"));
            }
        }
    }
    roots.push(data_dir.join("plugins"));
    roots
}

pub(crate) fn plugin_roots() -> Vec<PathBuf> {
    let env_dir = std::env::var_os("TRANSLATE_PLUGINS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    roots_from(env_dir, std::env::current_exe().ok().as_deref(), &Paths::resolve().data_dir)
}

/// İlk bulunan giriş dosyası; yoksa hata mesajında gösterilecek ilk aday.
pub(crate) fn find_entry(roots: &[PathBuf], entry: &str) -> std::result::Result<PathBuf, PathBuf> {
    roots
        .iter()
        .map(|r| r.join(entry))
        .find(|p| p.is_file())
        .ok_or_else(|| roots.first().map_or_else(|| entry.into(), |r| r.join(entry)))
}

/// `TRANSLATE_NODE` ya da PATH'teki `node`.
pub(crate) fn node_command() -> OsString {
    std::env::var_os("TRANSLATE_NODE")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "node".into())
}

type Enabled = Box<dyn Fn(&str) -> bool + Send + Sync>;

struct Record {
    /// Aynı adın eski süreçlerini yenisinden ayırır.
    generation: u64,
    pid: u32,
    /// Boru kapanınca (daemon ölse bile) eklenti çıkar.
    stdin: Option<ChildStdin>,
}

#[derive(Default)]
struct State {
    children: HashMap<&'static str, Record>,
    /// Henüz toplanmamış (wait edilmemiş) bütün süreçler; durdurulanlar dahil.
    unreaped: HashSet<u32>,
    generation: u64,
    stopped: bool,
}

struct Setup {
    port: u16,
    enabled: Enabled,
    roots: Vec<PathBuf>,
    node: OsString,
    restart_delay: Duration,
    /// stop_all: SIGTERM sonrası SIGKILL'e kadar tanınan süre.
    stop_grace: Duration,
}

pub struct PluginHost {
    setup: Setup,
    state: Mutex<State>,
    reaped: Condvar,
}

impl PluginHost {
    pub fn new(plugins: Arc<PluginManager>, port: u16) -> Arc<Self> {
        Self::with(Setup {
            port,
            enabled: Box::new(move |name| plugins.is_enabled(name)),
            roots: plugin_roots(),
            node: node_command(),
            restart_delay: Duration::from_secs(1),
            stop_grace: Duration::from_millis(1500),
        })
    }

    fn with(setup: Setup) -> Arc<Self> {
        Arc::new(Self { setup, state: Mutex::default(), reaped: Condvar::new() })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn sync(self: &Arc<Self>) {
        let mut state = self.lock();
        if state.stopped {
            return;
        }
        for spec in PROCESS_PLUGINS {
            let want = (self.setup.enabled)(spec.name);
            let running = state.children.contains_key(spec.name);
            if want && !running {
                self.start(&mut state, spec, 0);
            }
            if !want && running {
                stop(&mut state, spec.name);
            }
        }
    }

    pub fn status(&self) -> Value {
        let state = self.lock();
        let out: Map<String, Value> = PROCESS_PLUGINS
            .iter()
            .map(|spec| {
                let pid = state.children.get(spec.name).map(|r| r.pid);
                (spec.name.to_string(), json!({ "running": pid.is_some(), "pid": pid }))
            })
            .collect();
        out.into()
    }

    /// Kapanış: bütün süreçleri durdurur, toplanmalarını bekler; direneni öldürür. Sonrasında başlatma yapılmaz.
    pub fn stop_all(&self) {
        let mut state = self.lock();
        state.stopped = true;
        let names: Vec<_> = state.children.keys().copied().collect();
        for name in names {
            stop(&mut state, name);
        }
        let waited = self
            .reaped
            .wait_timeout_while(state, self.setup.stop_grace, |s| !s.unreaped.is_empty());
        let (state, _) = waited.unwrap_or_else(|e| e.into_inner());
        if state.unreaped.is_empty() {
            return;
        }
        for &pid in &state.unreaped {
            signal(pid, libc::SIGKILL);
        }
        drop(self.reaped.wait_timeout_while(state, Duration::from_millis(500), |s| !s.unreaped.is_empty()));
    }

    fn start(self: &Arc<Self>, state: &mut State, spec: &'static Spec, restarts: u32) {
        let name = spec.name;
        let entry = match find_entry(&self.setup.roots, spec.entry) {
            Ok(p) => p,
            Err(missing) => {
                eprintln!("[eklenti] {name} açık ama {} bulunamadı", missing.display());
                return;
            }
        };
        let spawned = Command::new(&self.setup.node)
            .args(spec.node_args)
            .arg(entry)
            .arg(format!("--port={}", self.setup.port))
            .stdin(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[eklenti] {name} başlatılamadı: {e}");
                return;
            }
        };
        let pid = child.id();
        state.generation += 1;
        let generation = state.generation;
        state.children.insert(name, Record { generation, pid, stdin: child.stdin.take() });
        state.unreaped.insert(pid);
        println!("[eklenti] {name} başlatıldı (pid {pid})");

        // İş parçacığı açılamazsa `Child` kapanışla birlikte düşer; bu yüzden paylaşımlı tutulur.
        let child = Arc::new(Mutex::new(child));
        let (host, watched) = (self.clone(), child.clone());
        let spawned = thread::Builder::new()
            .name(format!("eklenti-{name}"))
            .stack_size(128 * 1024)
            .spawn(move || host.monitor(&watched, spec, generation, restarts));
        if let Err(e) = spawned {
            eprintln!("[eklenti] {name} izlenemiyor: {e}");
            let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
            let _ = child.kill();
            let _ = child.wait();
            state.children.remove(name);
            state.unreaped.remove(&pid);
        }
    }

    fn monitor(self: &Arc<Self>, child: &Mutex<Child>, spec: &'static Spec, generation: u64, restarts: u32) {
        let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
        let pid = child.id();
        // Önce toplamadan bekle: pid kilit altında toplanana kadar bizimdir, sinyal başka sürece gidemez.
        wait_exit(pid);
        let mut state = self.lock();
        let status = child.wait();
        state.unreaped.remove(&pid);
        self.reaped.notify_all();

        let name = spec.name;
        if state.children.get(name).map(|r| r.generation) != Some(generation) {
            return; // bilerek durduruldu
        }
        state.children.remove(name);
        if state.stopped || !(self.setup.enabled)(name) {
            return;
        }
        if restarts >= MAX_RESTARTS {
            eprintln!("[eklenti] {name} art arda çöktü; durduruldu. Ayrıntı için daemon günlüğüne bakın.");
            return;
        }
        eprintln!("[eklenti] {name} kapandı ({}); yeniden başlatılıyor", describe(status.ok()));
        drop(state);
        thread::sleep(self.setup.restart_delay * (restarts + 1));
        let mut state = self.lock();
        if !state.stopped && (self.setup.enabled)(name) && !state.children.contains_key(name) {
            self.start(&mut state, spec, restarts + 1);
        }
    }
}

/// JS'teki "kod X, sinyal" biçimi.
fn describe(status: Option<ExitStatus>) -> String {
    let show = |v: Option<i32>| v.map_or_else(|| "null".to_string(), |v| v.to_string());
    format!(
        "kod {}, {}",
        show(status.and_then(|s| s.code())),
        show(status.and_then(|s| s.signal()))
    )
}

fn stop(state: &mut State, name: &str) {
    let Some(mut record) = state.children.remove(name) else { return };
    drop(record.stdin.take());
    if state.unreaped.contains(&record.pid) {
        signal(record.pid, libc::SIGTERM);
    }
    println!("[eklenti] {name} durduruldu");
}

fn signal(pid: u32, sig: i32) {
    // SAFETY: yalnız henüz toplanmamış kendi alt sürecimize gönderilir.
    unsafe { libc::kill(pid as libc::pid_t, sig) };
}

/// Süreç bitene kadar bekler ama toplamaz.
fn wait_exit(pid: u32) {
    loop {
        // SAFETY: siginfo_t sıfırlanmış bellekle geçerlidir; waitid yalnız ona yazar.
        let rc = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        if rc == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    /// "node" yerine /bin/sh: `sh --jitless` geçersiz olacağından sahte yorumlayıcı betiği kullanılır.
    struct Fixture {
        dir: tempfile::TempDir,
        enabled: Arc<AtomicBool>,
        host: Arc<PluginHost>,
    }

    impl Fixture {
        fn new(script: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("tray")).unwrap();
            fs::write(dir.path().join("tray/index.js"), "").unwrap();
            let node = dir.path().join("node");
            let log = dir.path().join("log");
            fs::write(&node, format!("#!/bin/sh\necho \"$$ $*\" >> '{}'\n{script}\n", log.display())).unwrap();
            fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).unwrap();
            let enabled = Arc::new(AtomicBool::new(true));
            let flag = enabled.clone();
            let host = PluginHost::with(Setup {
                port: 4242,
                enabled: Box::new(move |_| flag.load(Ordering::SeqCst)),
                roots: vec![dir.path().into()],
                node: node.into(),
                restart_delay: Duration::from_millis(20),
                stop_grace: Duration::from_millis(300),
            });
            Self { dir, enabled, host }
        }

        /// Aynı anda yazılan betik başka testin fork'u yüzünden "Text file busy" verebilir.
        fn sync(&self) {
            eventually("başlatma", || {
                self.host.sync();
                !self.enabled.load(Ordering::SeqCst) || self.pid().is_some()
            });
        }

        fn log(&self) -> Vec<String> {
            fs::read_to_string(self.dir.path().join("log"))
                .unwrap_or_default()
                .lines()
                .map(String::from)
                .collect()
        }

        fn pid(&self) -> Option<u64> {
            self.host.status()["tray"]["pid"].as_u64()
        }
    }

    fn eventually(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < end, "beklenen olmadı: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Zombi dahil süreç tablosunda yok.
    fn gone(pid: u64) -> bool {
        !Path::new(&format!("/proc/{pid}")).exists()
    }

    #[test]
    fn starts_with_arguments_and_stops() {
        let f = Fixture::new("exec cat >/dev/null");
        assert_eq!(f.host.status().to_string(), r#"{"tray":{"running":false,"pid":null}}"#);
        f.sync();
        let pid = f.pid().unwrap();
        assert_eq!(f.host.status()["tray"]["running"], true);
        eventually("günlük", || !f.log().is_empty());
        let entry = f.dir.path().join("tray/index.js");
        assert_eq!(f.log()[0], format!("{pid} --jitless {} --port=4242", entry.display()));
        f.host.sync();
        assert_eq!(f.pid(), Some(pid), "ikinci sync yeni süreç açmaz");
        f.enabled.store(false, Ordering::SeqCst);
        f.host.sync();
        assert_eq!(f.pid(), None);
        eventually("süreç toplandı", || gone(pid));
        thread::sleep(Duration::from_millis(100));
        assert_eq!(f.log().len(), 1, "durdurulan süreç yeniden başlamaz");
    }

    #[test]
    fn restarts_three_times_then_gives_up() {
        let f = Fixture::new("exit 3");
        eventually("dört deneme", || {
            if f.log().is_empty() {
                f.host.sync();
            }
            f.log().len() >= 4
        });
        thread::sleep(Duration::from_millis(300));
        assert_eq!(f.log().len(), 4);
        assert_eq!(f.pid(), None);
        for line in f.log() {
            let pid: u64 = line.split(' ').next().unwrap().parse().unwrap();
            eventually("zombi yok", || gone(pid));
        }
    }

    #[test]
    fn stop_all_kills_stubborn_children() {
        // SIGTERM'i ve stdin kapanmasını yok sayar.
        let f = Fixture::new("trap '' TERM\nwhile :; do sleep 0.05; done");
        f.sync();
        let pid = f.pid().unwrap();
        eventually("betik hazır", || !f.log().is_empty());
        thread::sleep(Duration::from_millis(100));
        let begun = Instant::now();
        f.host.stop_all();
        assert!(begun.elapsed() < Duration::from_secs(2));
        assert!(gone(pid));
        f.host.sync();
        assert_eq!(f.pid(), None, "kapanıştan sonra başlatılmaz");
    }

    #[test]
    fn missing_entry_or_node_is_not_fatal() {
        let f = Fixture::new("exit 0");
        fs::remove_file(f.dir.path().join("tray/index.js")).unwrap();
        f.host.sync();
        assert_eq!(f.pid(), None);
        let host = PluginHost::with(Setup {
            port: 1,
            enabled: Box::new(|_| true),
            roots: vec![f.dir.path().into()],
            node: "/yok/node".into(),
            restart_delay: Duration::ZERO,
            stop_grace: Duration::ZERO,
        });
        fs::write(f.dir.path().join("tray/index.js"), "").unwrap();
        host.sync();
        assert_eq!(host.status()["tray"]["running"], false);
        host.stop_all();
    }

    #[test]
    fn root_search_order() {
        let roots = roots_from(Some("/env".into()), Some(Path::new("/depo/rust/target/debug/translate-cli")), Path::new("/veri"));
        let want = ["/env", "/depo/rust/target/plugins", "/depo/plugins", "/veri/plugins"];
        assert_eq!(roots, want.map(PathBuf::from));
        let roots = roots_from(None, Some(Path::new("/opt/translate/bin/translate-cli")), Path::new("/veri"));
        assert_eq!(roots[0], Path::new("/opt/translate/plugins"));

        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(b.join("tray")).unwrap();
        fs::write(b.join("tray/index.js"), "").unwrap();
        let roots = vec![a.clone(), b.clone()];
        assert_eq!(find_entry(&roots, "tray/index.js"), Ok(b.join("tray/index.js")));
        assert_eq!(find_entry(&roots, "ocr/x.js"), Err(a.join("ocr/x.js")));
    }
}
