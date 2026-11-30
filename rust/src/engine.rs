//! Eski Node karşılığı (git b324596): daemon/src/engines/bergamot.js. Modeller ayrı süreçte (`translate-cli engine-worker`) çalışır.
use crate::{
    error::{AppError, Result},
    packs::Pack,
};
use serde_json::{json, Value};
use std::{
    os::unix::process::CommandExt as _,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, Condvar, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};

/// Aynı anda bellekte tutulacak model sayısı; pivot yolundaki modeller her zaman birlikte kalır.
const MAX_LOADED_MODELS: usize = 2;
/// Bir çevirinin (yükleme dahil, kuyrukta bekleme hariç) en uzun süresi; aşılırsa alt süreç öldürülür.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Gözcü thread'ler neredeyse hiç iş yapmaz; varsayılan 2 MB yığın gereksiz.
const SMALL_STACK: usize = 64 * 1024;

/// Translator'ın gördüğü yüz; testlerde sahtesi verilir.
pub trait OfflineEngine: Send + Sync {
    /// Yol boş değildir; birden çok paket sırayla (pivot) uygulanır. Çağrılar sıraya alınır.
    fn translate(&self, route: &[Pack], text: &str) -> Result<String>;
    fn is_loaded(&self) -> bool;
    fn loaded_models(&self) -> Vec<String>;
}

pub struct Engine {
    shared: Arc<Shared>,
}

struct Shared {
    worker_exe: PathBuf,
    timeout: Duration,
    /// Bir çeviri boyunca tutulur; alt sürecin boruları da buradadır. `state`ten önce alınır.
    pipes: Mutex<Option<Pipes>>,
    /// Kısa süreli kilit: çeviri sürerken durum sorguları ve `unload` buradan ilerler.
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    process: Option<Arc<Process>>,
    /// Yüklü modeller, en eski kullanılan başta.
    loaded: Vec<String>,
    /// O anda yürüyen çevirinin yolu; boşsa motor boştadır.
    active: Vec<String>,
    idle_seconds: u64,
    /// Boşta kapanma ya da istek zaman aşımı anı.
    deadline: Option<Instant>,
    timer_running: bool,
    stopped: bool,
}

struct Pipes {
    process: Arc<Process>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

const CRASHED: u8 = 0;
const STOPPED: u8 = 1;
const TIMED_OUT: u8 = 2;

struct Process {
    child: Mutex<Child>,
    end: AtomicU8,
}

impl Process {
    /// Öldürür ve bekler (zombi kalmaz); süreç zaten bitmişse yalnızca toplar.
    fn kill(&self, end: u8) {
        let _ = self.end.compare_exchange(CRASHED, end, Ordering::SeqCst, Ordering::SeqCst);
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }

    fn error(&self) -> AppError {
        match self.end.load(Ordering::SeqCst) {
            STOPPED => AppError::new(500, "engine_stopped", "Çevrimdışı motor kapatıldı"),
            TIMED_OUT => engine_error("çeviri zaman aşımına uğradı"),
            _ => engine_error("alt süreç beklenmedik şekilde kapandı"),
        }
    }
}

fn engine_error(detail: impl std::fmt::Display) -> AppError {
    AppError::new(500, "engine_error", format!("Çevrimdışı motor hatası: {detail}"))
}

/// Kilidi tutan bir thread panic'lese de motor kullanılmaya devam eder.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Engine {
    /// worker_exe: engine-worker alt komutunu destekleyen binary (normalde current_exe).
    pub fn new(worker_exe: PathBuf, idle_seconds: u64) -> Arc<Self> {
        Self::with_timeout(worker_exe, idle_seconds, REQUEST_TIMEOUT)
    }

    fn with_timeout(worker_exe: PathBuf, idle_seconds: u64, timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared {
                worker_exe,
                timeout,
                pipes: Mutex::new(None),
                state: Mutex::new(State { idle_seconds, ..State::default() }),
                changed: Condvar::new(),
            }),
        })
    }

    pub fn set_idle_seconds(&self, s: u64) {
        let mut state = lock(&self.shared.state);
        state.idle_seconds = s;
        if state.active.is_empty() {
            self.shared.arm_idle(&mut state);
        }
    }

    /// Paket silindi/güncellendi: modelini bırak.
    pub fn forget(&self, id: &str) {
        let known = |s: &State| s.loaded.iter().chain(&s.active).any(|m| m == id);
        // Model ne yüklü ne de yükleniyorsa süren çeviriyi beklemeye gerek yok.
        if !known(&lock(&self.shared.state)) {
            return;
        }
        let mut pipes = lock(&self.shared.pipes);
        if !self.shared.is_current(&pipes) || !lock(&self.shared.state).loaded.iter().any(|m| m == id) {
            return;
        }
        self.shared.begin(vec![id.to_string()]);
        self.shared.free(&mut pipes, id);
        self.shared.finish();
    }

    /// Alt süreci kapatır ve toplar (zombi kalmaz).
    pub fn unload(&self) {
        let process = {
            let mut state = lock(&self.shared.state);
            if state.active.is_empty() {
                self.shared.set_deadline(&mut state, None);
            }
            state.loaded.clear();
            state.process.take()
        };
        if let Some(p) = process {
            p.kill(STOPPED);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        {
            let mut state = lock(&self.shared.state);
            state.stopped = true;
            self.shared.changed.notify_all();
        }
        self.unload();
    }
}

impl OfflineEngine for Engine {
    fn translate(&self, route: &[Pack], text: &str) -> Result<String> {
        let mut pipes = lock(&self.shared.pipes);
        self.shared.begin(route.iter().map(|p| p.id.clone()).collect());
        let result = self.shared.translate(&mut pipes, route, text);
        self.shared.finish();
        result
    }

    fn is_loaded(&self) -> bool {
        lock(&self.shared.state).process.is_some()
    }

    fn loaded_models(&self) -> Vec<String> {
        lock(&self.shared.state).loaded.clone()
    }
}

impl Shared {
    fn begin(self: &Arc<Self>, active: Vec<String>) {
        let mut state = lock(&self.state);
        state.active = active;
        self.set_deadline(&mut state, Some(Instant::now() + self.timeout));
    }

    fn finish(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        state.active.clear();
        self.arm_idle(&mut state);
    }

    fn arm_idle(self: &Arc<Self>, state: &mut State) {
        let on = state.process.is_some() && state.idle_seconds > 0;
        // Aşırı büyük süre Instant'ı taşırırsa "hiç kapatma" anlamına gelir.
        let at = Instant::now().checked_add(Duration::from_secs(state.idle_seconds));
        self.set_deadline(state, at.filter(|_| on));
    }

    fn set_deadline(self: &Arc<Self>, state: &mut State, at: Option<Instant>) {
        state.deadline = at;
        if at.is_some() && !state.timer_running {
            let shared = self.clone();
            let spawned = std::thread::Builder::new()
                .name("engine-timer".into())
                .stack_size(SMALL_STACK)
                .spawn(move || shared.run_timer());
            state.timer_running = spawned.is_ok();
        }
        self.changed.notify_all();
    }

    /// Süre dolana kadar uyur. Beklenecek bir şey kalmayınca thread biter.
    fn run_timer(self: Arc<Self>) {
        let mut state = lock(&self.state);
        while let (Some(at), false) = (state.deadline, state.stopped) {
            let now = Instant::now();
            if now < at {
                state = self.changed.wait_timeout(state, at - now).unwrap_or_else(|e| e.into_inner()).0;
                continue;
            }
            let end = if state.active.is_empty() { STOPPED } else { TIMED_OUT };
            state.deadline = None;
            state.loaded.clear();
            if let Some(p) = state.process.take() {
                drop(state);
                if end == TIMED_OUT {
                    eprintln!("[motor] çeviri {} sn içinde bitmedi, alt süreç kapatılıyor", self.timeout.as_secs());
                }
                p.kill(end);
                state = lock(&self.state);
            }
        }
        state.timer_running = false;
    }

    fn is_current(&self, pipes: &Option<Pipes>) -> bool {
        match (pipes, &lock(&self.state).process) {
            (Some(p), Some(current)) => Arc::ptr_eq(&p.process, current),
            _ => false,
        }
    }

    fn translate(self: &Arc<Self>, pipes: &mut Option<Pipes>, route: &[Pack], text: &str) -> Result<String> {
        if !self.is_current(pipes) {
            // Eski boruları kapat, yeni alt süreç aç.
            *pipes = None;
            *pipes = Some(self.spawn()?);
        }
        for pack in route {
            self.ensure_model(pipes, pack, route)?;
        }
        let models: Vec<&str> = route.iter().map(|p| p.id.as_str()).collect();
        let out = self.call(pipes, json!({ "op": "translate", "models": models, "text": text }))?;
        out.as_str().map(String::from).ok_or_else(|| engine_error("geçersiz yanıt"))
    }

    fn spawn(self: &Arc<Self>) -> Result<Pipes> {
        let mut command = Command::new(&self.worker_exe);
        // "/proc/self/exe" görev yöneticisinde anlamsızdır.
        if self.worker_exe.starts_with("/proc/self") {
            command.arg0("translate-engine");
        }
        let mut child = command
            .arg("engine-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| engine_error(format!("alt süreç başlatılamadı: {e}")))?;
        let pid = child.id();
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let process = Arc::new(Process { child: Mutex::new(child), end: AtomicU8::new(CRASHED) });
        let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
            process.kill(CRASHED);
            return Err(engine_error("alt süreç boruları açılamadı"));
        };
        {
            let mut state = lock(&self.state);
            state.loaded.clear();
            state.process = Some(process.clone());
        }
        // Boştayken çöken alt süreç de hemen fark edilsin ve toplansın.
        let (shared, watched) = (self.clone(), process.clone());
        let _ = std::thread::Builder::new().name("engine-reaper".into()).stack_size(SMALL_STACK).spawn(move || {
            wait_exit(pid);
            shared.discard(&watched);
        });
        Ok(Pipes { process, stdin, stdout: BufReader::new(stdout) })
    }

    /// Ölen ya da bozulan alt süreci toplar; hâlâ geçerli süreçse durumu sıfırlar.
    fn discard(&self, process: &Arc<Process>) {
        {
            let mut state = lock(&self.state);
            if state.process.as_ref().is_some_and(|p| Arc::ptr_eq(p, process)) {
                state.process = None;
                state.loaded.clear();
                if state.active.is_empty() {
                    state.deadline = None;
                    self.changed.notify_all();
                }
                eprintln!("[motor] alt süreç beklenmedik şekilde kapandı");
            }
        }
        process.kill(CRASHED);
    }

    fn ensure_model(&self, pipes: &mut Option<Pipes>, pack: &Pack, route: &[Pack]) -> Result<()> {
        let evict = {
            let mut state = lock(&self.state);
            if let Some(i) = state.loaded.iter().position(|m| *m == pack.id) {
                let id = state.loaded.remove(i);
                state.loaded.push(id);
                return Ok(());
            }
            // Yolda olmayan, en uzun süredir kullanılmayan modelleri at.
            let room = MAX_LOADED_MODELS.max(route.len()) - 1;
            let excess = state.loaded.len().saturating_sub(room);
            let idle = state.loaded.iter().filter(|m| !route.iter().any(|p| p.id == **m));
            idle.take(excess).cloned().collect::<Vec<_>>()
        };
        for id in evict {
            self.free(pipes, &id);
        }

        let path = |kind: &str| pack.files.get(kind).map(|name| pack.dir.join(name).to_string_lossy().into_owned());
        let vocabs = match path("vocab") {
            Some(v) => vec![v],
            None => path("srcvocab").into_iter().chain(path("trgvocab")).collect(),
        };
        // "lex" bilerek gönderilmez: aday listesi Türkçe ekleri eleyip çeviriyi bozuyor (bkz. engine_worker).
        self.call(pipes, json!({ "op": "load", "key": pack.id, "model": path("model"), "vocabs": vocabs }))?;
        let mut state = lock(&self.state);
        // Yükleme biterken unload çağrıldıysa modeli yüklü gösterme.
        if matches!((&*pipes, &state.process), (Some(p), Some(c)) if Arc::ptr_eq(&p.process, c)) {
            state.loaded.push(pack.id.clone());
        }
        Ok(())
    }

    fn free(&self, pipes: &mut Option<Pipes>, id: &str) {
        let _ = self.call(pipes, json!({ "op": "free", "key": id }));
        lock(&self.state).loaded.retain(|m| m != id);
    }

    fn call(&self, pipes: &mut Option<Pipes>, request: Value) -> Result<Value> {
        let Some(p) = pipes else { return Err(engine_error("alt süreç çalışmıyor")) };
        let mut line = request.to_string();
        line.push('\n');
        let mut reply = String::new();
        let io = p.stdin.write_all(line.as_bytes()).and_then(|()| p.stdout.read_line(&mut reply));
        let parsed: Option<Value> = io.ok().and_then(|_| serde_json::from_str(&reply).ok());
        let Some(mut reply) = parsed else {
            // Boru kapandı ya da yanıt bozuk: süreç kullanılamaz, sonraki istek yenisini açar.
            let process = p.process.clone();
            *pipes = None;
            self.discard(&process);
            return Err(process.error());
        };
        if let Some(message) = reply["error"].as_str() {
            let dropped = reply["dropped"].as_array().cloned().unwrap_or_default();
            lock(&self.state).loaded.retain(|m| !dropped.iter().any(|d| d == m));
            return Err(engine_error(message));
        }
        Ok(reply["result"].take())
    }
}

/// Süreç bitene kadar uyur ama onu toplamaz; toplama `Child` üzerinden yapılır (PID yeniden kullanılamaz).
fn wait_exit(pid: u32) {
    loop {
        // SAFETY: info sıfırlanmış geçerli bir yapı; waitid yalnızca ona yazar.
        let rc = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT)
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
        os::unix::fs::{symlink, PermissionsExt},
        path::Path,
        sync::OnceLock,
        thread::sleep,
    };

    /// İstekleri kendi klasörüne kaydeden, metne göre çöken/takılan sahte worker.
    const FAKE: &str = r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "${0%/*}/log"
  case "$line" in
    *COK*) exit 3;;
    *TAKIL*) exec sleep 100;;
    *YAVAS*) sleep 1; echo '{"result":"yavaş"}';;
    *BOZUK*) echo '{';;
    *HATA*) echo '{"error":"olmadı","dropped":["en-tr"]}';;
    *) echo '{"result":"tamam"}';;
  esac
done
"#;

    struct Fixture {
        dir: tempfile::TempDir,
        engine: Arc<Engine>,
    }

    impl Fixture {
        fn new(idle_seconds: u64, timeout: Duration) -> Self {
            // Betik bir kez yazılır: paralel testlerin fork'u yazma fd'sini taşıyıp ETXTBSY üretmesin.
            static SCRIPT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
            let (_, script) = SCRIPT.get_or_init(|| {
                let dir = tempfile::tempdir().unwrap();
                let file = dir.path().join("worker.sh");
                fs::write(&file, FAKE).unwrap();
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
                (dir, file)
            });
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("worker");
            symlink(script, &exe).unwrap();
            Self { engine: Engine::with_timeout(exe, idle_seconds, timeout), dir }
        }

        fn ops(&self) -> Vec<String> {
            let log = fs::read_to_string(self.dir.path().join("log")).unwrap_or_default();
            log.lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap())
                .map(|v| format!("{} {}", v["op"].as_str().unwrap(), v["key"].as_str().unwrap_or_default()).trim().into())
                .collect()
        }

        fn pid(&self) -> u32 {
            lock(&lock(&self.engine.shared.state).process.as_ref().unwrap().child).id()
        }
    }

    const LONG: Duration = Duration::from_secs(60);

    fn pack(id: &str) -> Pack {
        let (from, to) = id.split_once('-').unwrap();
        let files = [("model", "m.bin"), ("lex", "l.bin"), ("vocab", "v.spm")];
        Pack {
            id: id.into(),
            from: from.into(),
            to: to.into(),
            version: "1".into(),
            source: "custom".into(),
            dir: "/yok".into(),
            files: files.map(|(k, v)| (k.into(), v.into())).into(),
            config: Default::default(),
        }
    }

    /// Süreç tablosunda hiç izi kalmadı mı (zombi dahil)?
    fn gone(pid: u32) -> bool {
        !Path::new(&format!("/proc/{pid}")).exists()
    }

    fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !ok() {
            assert!(Instant::now() < end, "beklenen olmadı: {what}");
            sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn starts_lazily_and_keeps_two_models_lru() {
        let f = Fixture::new(0, LONG);
        assert!(!f.engine.is_loaded());
        for id in ["en-tr", "tr-en", "en-tr", "en-de"] {
            assert_eq!(f.engine.translate(&[pack(id)], "a\nb \"c\"").unwrap(), "tamam");
        }
        assert_eq!(f.engine.loaded_models(), ["en-tr", "en-de"]);
        let ops = f.ops();
        assert_eq!(ops.iter().filter(|o| o.starts_with("load")).count(), 3);
        assert_eq!(ops.iter().filter(|o| o.starts_with("free")).collect::<Vec<_>>(), ["free tr-en"]);
    }

    #[test]
    fn pivot_models_stay_together() {
        let f = Fixture::new(0, LONG);
        f.engine.translate(&[pack("de-en")], "x").unwrap();
        f.engine.translate(&[pack("fr-en")], "x").unwrap();
        f.engine.translate(&[pack("de-en"), pack("en-tr")], "x").unwrap();
        assert_eq!(f.engine.loaded_models(), ["de-en", "en-tr"]);
    }

    #[test]
    fn idle_worker_is_closed_and_reaped() {
        let f = Fixture::new(1, LONG);
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        let pid = f.pid();
        sleep(Duration::from_millis(500));
        assert!(f.engine.is_loaded());
        wait_for("boşta kapanma", || !f.engine.is_loaded() && gone(pid));
        assert!(f.engine.loaded_models().is_empty());
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        assert!(f.engine.is_loaded());
    }

    #[test]
    fn set_idle_seconds_rearms_the_timer() {
        let f = Fixture::new(0, LONG);
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        f.engine.set_idle_seconds(u64::MAX);
        f.engine.set_idle_seconds(1);
        f.engine.set_idle_seconds(0);
        sleep(Duration::from_millis(1300));
        assert!(f.engine.is_loaded());
        f.engine.set_idle_seconds(1);
        wait_for("boşta kapanma", || !f.engine.is_loaded());
    }

    #[test]
    fn idle_timer_does_not_cut_a_running_translation() {
        let f = Fixture::new(1, LONG);
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        sleep(Duration::from_millis(700));
        assert_eq!(f.engine.translate(&[pack("en-tr")], "YAVAS").unwrap(), "yavaş");
    }

    #[test]
    fn crash_fails_the_request_and_next_one_recovers() {
        let f = Fixture::new(0, LONG);
        for text in ["COK", "BOZUK"] {
            f.engine.translate(&[pack("en-tr")], "x").unwrap();
            let pid = f.pid();
            let err = f.engine.translate(&[pack("en-tr")], text).unwrap_err();
            assert_eq!((err.status, err.code.as_str()), (500, "engine_error"));
            wait_for("çöken süreç toplanır", || gone(pid));
            assert!(!f.engine.is_loaded() && f.engine.loaded_models().is_empty());
        }
        assert_eq!(f.engine.translate(&[pack("en-tr")], "x").unwrap(), "tamam");
    }

    #[test]
    fn crash_while_idle_is_noticed() {
        let f = Fixture::new(0, LONG);
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        let pid = f.pid();
        // SAFETY: yalnızca kendi alt sürecimize sinyal.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        wait_for("boşta çökme", || !f.engine.is_loaded() && gone(pid));
        assert_eq!(f.engine.translate(&[pack("en-tr")], "x").unwrap(), "tamam");
    }

    #[test]
    fn hung_worker_is_killed_after_the_timeout() {
        let f = Fixture::new(0, Duration::from_millis(700));
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        let pid = f.pid();
        let err = f.engine.translate(&[pack("en-tr")], "TAKIL").unwrap_err();
        assert!(err.code == "engine_error" && err.message.contains("zaman aşımı"), "{err:?}");
        wait_for("takılan süreç toplanır", || gone(pid));
        // Boruya sığmayan istek de okunmadığı için takılır; yazma da zaman aşımına uğramalı.
        let big = format!("TAKIL{}", "x".repeat(300_000));
        f.engine.translate(&[pack("en-tr")], "TAKIL").unwrap_err();
        f.engine.translate(&[pack("en-tr")], &big).unwrap_err();
        assert_eq!(f.engine.translate(&[pack("en-tr")], "x").unwrap(), "tamam");
    }

    #[test]
    fn status_is_available_and_unload_interrupts_a_running_translation() {
        let f = Fixture::new(0, LONG);
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        let pid = f.pid();
        let engine = f.engine.clone();
        let job = std::thread::spawn(move || engine.translate(&[pack("en-tr")], "TAKIL"));
        wait_for("çeviri başlar", || !lock(&f.engine.shared.state).active.is_empty());
        let start = Instant::now();
        assert!(f.engine.is_loaded());
        assert_eq!(f.engine.loaded_models(), ["en-tr"]);
        f.engine.forget("de-en");
        f.engine.unload();
        assert!(start.elapsed() < Duration::from_secs(2) && gone(pid));
        assert_eq!(job.join().unwrap().unwrap_err().code, "engine_stopped");
        assert_eq!(f.engine.translate(&[pack("en-tr")], "x").unwrap(), "tamam");
    }

    #[test]
    fn unload_and_drop_leave_no_process() {
        let f = Fixture::new(60, LONG);
        f.engine.unload();
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        let first = f.pid();
        f.engine.unload();
        assert!(gone(first) && !f.engine.is_loaded() && f.engine.loaded_models().is_empty());
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        let second = f.pid();
        let weak = Arc::downgrade(&f.engine.shared);
        drop(f);
        assert!(gone(second));
        wait_for("yardımcı thread'ler biter", || weak.strong_count() == 0);
    }

    #[test]
    fn forget_drops_only_that_model() {
        let f = Fixture::new(0, LONG);
        f.engine.forget("en-tr");
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        f.engine.translate(&[pack("tr-en")], "x").unwrap();
        f.engine.forget("en-tr");
        f.engine.forget("en-tr");
        assert_eq!(f.engine.loaded_models(), ["tr-en"]);
        assert_eq!(f.ops().iter().filter(|o| o.starts_with("free")).count(), 1);
    }

    #[test]
    fn worker_error_reply_drops_the_reported_models() {
        let f = Fixture::new(0, LONG);
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        let pid = f.pid();
        let err = f.engine.translate(&[pack("en-tr")], "HATA").unwrap_err();
        assert_eq!(err.message, "Çevrimdışı motor hatası: olmadı");
        assert!(f.engine.loaded_models().is_empty());
        f.engine.translate(&[pack("en-tr")], "x").unwrap();
        assert_eq!(f.pid(), pid);
    }

    #[test]
    fn concurrent_calls_are_serialized() {
        let f = Fixture::new(0, LONG);
        std::thread::scope(|s| {
            for i in 0..16 {
                let engine = &f.engine;
                let id = ["en-tr", "tr-en", "de-en"][i % 3];
                s.spawn(move || assert_eq!(engine.translate(&[pack(id)], "x").unwrap(), "tamam"));
            }
        });
        assert!(f.engine.loaded_models().len() <= MAX_LOADED_MODELS);
    }

    #[test]
    fn missing_executable_is_an_engine_error() {
        let engine = Engine::new("/yok/boyle/bir/dosya".into(), 0);
        assert_eq!(engine.translate(&[pack("en-tr")], "x").unwrap_err().code, "engine_error");
        assert!(!engine.is_loaded());
    }
}
