//! Eski Node karşılığı (git b324596): daemon/src/ocr.js
//!
//! OCR eklentisi köprüsü. Asıl iş `ocr_cli` modülündedir (bölge seçimi → tesseract → POST /v1/translate).
//! Daemon aynı binary'yi `ocr-cli` argümanıyla yalnızca istek geldiğinde ve eklenti açıksa ayrı süreç
//! olarak başlatır; kapalıyken hiçbir şey çalışmaz.
use crate::{
    error::{AppError, Result},
    plugins::PluginManager,
};
use serde_json::{json, Map, Value};
use std::{
    ffi::OsString,
    io::{self, Read},
    os::unix::process::CommandExt,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Condvar, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

/// Çalışan binary'nin kendisi (dosya güncellense de aynı sürüm).
const SELF_EXE: &str = "/proc/self/exe";
/// Kullanıcı bölge seçerken bekleyebilir.
const TIMEOUT: Duration = Duration::from_secs(120);
/// SIGTERM sonrası temizlik için tanınan süre.
const KILL_GRACE: Duration = Duration::from_secs(3);
/// Süreç bittiği halde borular (ör. torun süreç yüzünden) kapanmazsa beklenecek süre.
const DRAIN_GRACE: Duration = Duration::from_secs(1);
/// Seçim bu kadar sürdükten sonra kısayola yeniden basılırsa (ör. seçim aracı takıldıysa) baştan başlatılır.
const RESTART_AFTER: Duration = Duration::from_secs(3);
/// Seçim bittikten hemen sonra gelen basış, sırada birikmiş eski basıştır; yok sayılır.
const COOLDOWN: Duration = Duration::from_millis(700);
/// Yerine yenisi başlatılan seçimin kapanması için beklenecek süre (KILL_GRACE'ten uzun).
const REPLACE_WAIT: Duration = Duration::from_secs(5);
const MAX_OUTPUT: usize = 4 << 20;

pub struct OcrBridge {
    enabled: Box<dyn Fn() -> bool + Send + Sync>,
    port: u16,
    program: OsString,
    /// `ocr-cli`den önceki argümanlar (yalnız testlerde dolu).
    prefix: Vec<OsString>,
    timeout: Duration,
    slot: Slot,
}

/// Aynı anda tek bölge seçimi.
#[derive(Default)]
struct Slot {
    state: Mutex<SlotState>,
    freed: Condvar,
}

#[derive(Default)]
struct SlotState {
    /// Süren seçimin başlangıcı ve durdurma bayrağı.
    active: Option<(Instant, Arc<AtomicBool>)>,
    ended: Option<Instant>,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `shortcut`: basışlar tekrarlanabilir ve masaüstü onları geciktirip topluca iletebilir.
    fn acquire(&self, shortcut: bool) -> Option<Busy<'_>> {
        let mut state = self.lock();
        match &state.active {
            Some((since, stop)) => {
                if !shortcut || since.elapsed() < RESTART_AFTER {
                    return None;
                }
                stop.store(true, Ordering::SeqCst);
                state = self
                    .freed
                    .wait_timeout_while(state, REPLACE_WAIT, |s| s.active.is_some())
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                if state.active.is_some() {
                    return None;
                }
            }
            None if shortcut && state.ended.is_some_and(|t| t.elapsed() < COOLDOWN) => return None,
            None => {}
        }
        let stop = Arc::new(AtomicBool::new(false));
        state.active = Some((Instant::now(), stop.clone()));
        Some(Busy { slot: self, stop })
    }
}

/// Yuva her çıkış yolunda bırakılır.
struct Busy<'a> {
    slot: &'a Slot,
    stop: Arc<AtomicBool>,
}
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut state = self.slot.lock();
        state.active = None;
        state.ended = Some(Instant::now());
        drop(state);
        self.slot.freed.notify_all();
    }
}

impl OcrBridge {
    pub fn new(plugins: Arc<PluginManager>, port: u16) -> Self {
        Self {
            enabled: Box::new(move || plugins.is_enabled("ocr")),
            port,
            program: SELF_EXE.into(),
            prefix: Vec::new(),
            timeout: TIMEOUT,
            slot: Slot::default(),
        }
    }

    /// `cancelled`: isteği yapan gitti mi; gittiyse bölge seçimi kapatılır (yoksa 120 sn meşgul kalır).
    pub fn translate(&self, body: &Value, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        if !(self.enabled)() {
            return Err(AppError::new(409, "plugin_disabled", "Ekrandan çeviri kapalı. Çeviri uygulamasını açıp 'Eklentiler' bölümünden Ekrandan çeviri'yi açın."));
        }
        let flag = |key: &str| body.get(key).and_then(Value::as_bool).unwrap_or(false);
        let Some(busy) = self.slot.acquire(flag("shortcut")) else {
            return Err(AppError::new(409, "ocr_busy", "Ekrandan çeviri zaten sürüyor"));
        };
        let mut args = language_args(body);
        if flag("textOnly") {
            args.push("--text-only".into());
        }
        let stopped = || busy.stop.load(Ordering::SeqCst);

        let run = self
            .run_cli(&args, &|| stopped() || cancelled())
            .map_err(|e| AppError::new(500, "ocr_failed", format!("OCR başlatılamadı: {e}")))?;
        if run.timed_out && stopped() {
            return Err(AppError::new(400, "ocr_cancelled", "Yeni bir bölge seçimi başlatıldı"));
        }
        interpret(run)
    }

    fn run_cli(&self, args: &[String], cancelled: &dyn Fn() -> bool) -> io::Result<Run> {
        let mut command = Command::new(&self.program);
        command
            .arg0("translate-ocr")
            .args(&self.prefix)
            .arg("ocr-cli")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Ayrı süreç grubu: zaman aşımında bölge seçim aracı da (torun süreç) öldürülebilsin.
            .process_group(0);
        // CLI çeviri isteğini doğru porta göndersin.
        if self.port != 0 {
            command.env("TRANSLATE_APP_PORT", self.port.to_string());
        }
        // Daemon ölürse CLI de SIGTERM alıp temizlik yapsın (grup ayrıldığı için Ctrl+C ulaşmaz).
        let daemon = std::process::id() as libc::pid_t;
        // SAFETY: fork sonrası yalnız sinyal güvenli prctl ve getppid çağrılır.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // Daemon prctl'den önce öldüyse sinyal hiç gelmez.
                if libc::getppid() != daemon {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let result = collect(&mut child, self.timeout, cancelled);
        if result.is_err() {
            signal_group(&child, libc::SIGKILL);
            let _ = child.wait();
        }
        result
    }
}

/// Yalnız toplanmamış (wait edilmemiş) süreç için çağrılır: grup kimliği o sürece aittir.
fn signal_group(child: &Child, signal: libc::c_int) {
    // SAFETY: child henüz toplanmadı; pid'i ve grup kimliği yeniden kullanılamaz.
    unsafe { libc::kill(-(child.id() as libc::pid_t), signal) };
}

/// Süreci toplamadan bitip bitmediğine bakar.
fn has_exited(child: &Child) -> io::Result<bool> {
    // SAFETY: sıfırlanmış siginfo_t geçerlidir; WNOHANG'de süreç sürüyorsa si_pid 0 kalır.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        if libc::waitid(libc::P_PID, child.id(), &mut info, flags) != 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted { Ok(false) } else { Err(e) };
        }
        Ok(info.si_pid() != 0)
    }
}

/// Kurulu Tesseract dilleri ve eklentide seçili olanlar (`GET /v1/ocr/languages`).
pub fn languages(plugins: &PluginManager) -> Value {
    let list = plugins.list();
    let selected = list.iter().find(|p| p["name"] == "ocr").and_then(|p| p["languages"].as_str()).unwrap_or_default();
    languages_view("tesseract", selected, Duration::from_secs(5))
}

fn languages_view(tesseract: &str, selected: &str, timeout: Duration) -> Value {
    let out = crate::platform::run(tesseract, &["--list-langs"], timeout, None).ok().flatten().filter(|o| o.code == Some(0));
    let valid = |l: &&str| {
        let name = l.strip_prefix("script/").unwrap_or(l);
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !["osd", "equ"].contains(&name)
    };
    let mut installed: Vec<&str> = Vec::new();
    if let Some(out) = &out {
        // Eski sürümler listeyi stderr'e yazar. Başlık ve uyarı satırları boşluk içerir.
        for l in out.stdout.lines().chain(out.stderr.lines()).map(str::trim).filter(valid) {
            if !installed.contains(&l) {
                installed.push(l);
            }
        }
    }
    let selected: Vec<&str> = selected.split('+').map(str::trim).filter(|l| !l.is_empty()).collect();
    json!({ "installed": installed, "selected": selected, "tesseract": out.is_some() })
}

fn language_args(body: &Value) -> Vec<String> {
    // ^[a-z]{2,3}(-[A-Za-z]{2,4})?$
    let valid = |l: &str| {
        let (base, sub) = l.split_once('-').map_or((l, None), |(b, s)| (b, Some(s)));
        (2..=3).contains(&base.len())
            && base.bytes().all(|b| b.is_ascii_lowercase())
            && sub.is_none_or(|s| (2..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic()))
    };
    let mut args = Vec::new();
    for key in ["from", "to"] {
        if let Some(value) = body.get(key).and_then(Value::as_str).filter(|l| valid(l)) {
            args.extend([format!("--{key}"), value.to_string()]);
        }
    }
    args
}

struct Run {
    status: ExitStatus,
    timed_out: bool,
    stdout: String,
    stderr: String,
}

type Buffer = Arc<Mutex<Vec<u8>>>;

fn reader(mut pipe: impl Read + Send + 'static, done: mpsc::Sender<()>) -> io::Result<Buffer> {
    let buffer = Buffer::default();
    let out = buffer.clone();
    thread::Builder::new().name("ocr-boru".into()).stack_size(64 * 1024).spawn(move || {
        let mut chunk = [0; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let mut buf = out.lock().unwrap_or_else(|e| e.into_inner());
                    // Sınır aşılırsa okumaya devam et (süreç tıkanmasın), fazlasını at.
                    let room = MAX_OUTPUT.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = done.send(());
    })?;
    Ok(buffer)
}

/// stdout/stderr'i eşzamanlı okur, süre aşılırsa süreç grubunu sonlandırır ve süreci toplar.
fn collect(child: &mut Child, timeout: Duration, cancelled: &dyn Fn() -> bool) -> io::Result<Run> {
    let (tx, rx) = mpsc::channel();
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(io::Error::other("çıktı borusu açılamadı"));
    };
    let stdout = reader(stdout, tx.clone())?;
    let stderr = reader(stderr, tx)?;

    let mut deadline = Instant::now() + timeout;
    let mut open = 2;
    let mut exited: Option<Instant> = None;
    let mut timed_out = false;
    let mut killed = false;
    loop {
        if exited.is_none() && has_exited(child)? {
            exited = Some(Instant::now());
        }
        if let Some(at) = exited {
            if open == 0 || at.elapsed() >= DRAIN_GRACE {
                break;
            }
        } else if timed_out || Instant::now() >= deadline || cancelled() {
            if !timed_out {
                deadline = Instant::now();
                timed_out = true;
                signal_group(child, libc::SIGTERM);
            } else if !killed && Instant::now() >= deadline + KILL_GRACE {
                killed = true;
                signal_group(child, libc::SIGKILL);
            }
        }
        let tick = Duration::from_millis(30);
        if open == 0 {
            thread::sleep(tick);
        } else if rx.recv_timeout(tick).is_ok() {
            open -= 1;
        }
    }
    // CLI çıkmış olsa da SIGTERM'i yok sayan torun süreç kalmasın.
    if timed_out {
        signal_group(child, libc::SIGKILL);
    }
    let status = child.wait()?;
    let text = |b: &Buffer| String::from_utf8_lossy(&b.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
    Ok(Run { status, timed_out, stdout: text(&stdout), stderr: text(&stderr) })
}

fn interpret(run: Run) -> Result<Value> {
    // Sinyalle ölen süreçte çıkış kodu yoktur.
    let Some(code) = run.status.code().filter(|_| !run.timed_out) else {
        return Err(AppError::new(504, "ocr_timeout", "OCR zaman aşımına uğradı"));
    };
    let message = run.stderr.trim().split('\n').rfind(|l| !l.is_empty()).unwrap_or("");
    if code != 0 {
        let lower = message.to_lowercase();
        let cancelled = ["seçilmedi", "oluşmadı", "iptal"].iter().any(|w| lower.contains(w));
        let (status, kind) = if cancelled { (400, "ocr_cancelled") } else { (422, "ocr_failed") };
        let message = if message.is_empty() { format!("OCR başarısız (çıkış kodu {code})") } else { message.to_string() };
        return Err(AppError::new(status, kind, message));
    }
    let line = run.stdout.trim().split('\n').next_back().unwrap_or("");
    let parsed: Value = serde_json::from_str(line).map_err(|_| {
        let message = if message.is_empty() { "OCR geçerli bir sonuç döndürmedi" } else { message };
        AppError::new(422, "ocr_failed", message)
    })?;
    // CLI'ın kendi çeviri isteği zaten geçmişe yazıldı; burada yalnız kaynağı işaretliyoruz.
    let mut result = match parsed {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    result.insert("source".into(), "ocr".into());
    Ok(result.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    const ENTRY: &str = "cli.sh";

    /// Kendi binary yerine /bin/sh; "CLI" bir kabuk betiğidir ($1 = ocr-cli).
    fn bridge(script: &str) -> (tempfile::TempDir, OcrBridge) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(ENTRY), script).unwrap();
        let bridge = OcrBridge {
            enabled: Box::new(|| true),
            port: 4242,
            program: "/bin/sh".into(),
            prefix: vec![dir.path().join(ENTRY).into()],
            timeout: Duration::from_secs(10),
            slot: Slot::default(),
        };
        (dir, bridge)
    }

    fn failure(script: &str) -> (u16, String, String) {
        let (_dir, bridge) = bridge(script);
        let e = bridge.translate(&json!({}), &|| false).unwrap_err();
        (e.status, e.code, e.message)
    }

    #[test]
    fn tesseract_languages() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("tesseract");
        let run = |body: &str, selected: &str| {
            crate::platform::write_script(&tool, body);
            languages_view(tool.to_str().unwrap(), selected, Duration::from_millis(500)).to_string()
        };
        assert_eq!(
            run("printf 'List of available languages in \"/x/\" (5):\\neng\\nosd\\nequ\\ntur\\nscript/Latin\\n'", "eng+tur"),
            r#"{"installed":["eng","tur","script/Latin"],"selected":["eng","tur"],"tesseract":true}"#
        );
        assert_eq!(run("printf 'List (1):\\neng\\n' >&2", ""), r#"{"installed":["eng"],"selected":[],"tesseract":true}"#);
        let none = r#"{"installed":[],"selected":["eng"],"tesseract":false}"#;
        assert_eq!(run("exit 1", "eng"), none);
        assert_eq!(run("exec /bin/sleep 5", "eng"), none);
        std::fs::remove_file(&tool).unwrap();
        assert_eq!(languages_view(tool.to_str().unwrap(), "eng", Duration::from_secs(1)).to_string(), none);
    }

    #[test]
    fn success_passes_arguments_port_and_marks_source() {
        let (_dir, bridge) = bridge(r#"echo gürültü; printf '{"source":"cli","args":"%s","port":"%s","x":1}\n' "$*" "$TRANSLATE_APP_PORT""#);
        let result = bridge.translate(&json!({ "from": "en", "to": "tr", "engine": "x" }), &|| false).unwrap();
        assert_eq!(result.to_string(), r#"{"source":"ocr","args":"ocr-cli --from en --to tr","port":"4242","x":1}"#);
        let result = bridge.translate(&json!({ "from": "auto", "to": "zh-Hans" }), &|| false).unwrap();
        assert_eq!(result["args"], "ocr-cli --to zh-Hans");
    }

    #[test]
    fn language_filter() {
        assert!(language_args(&json!({ "from": "--x", "to": "TR" })).is_empty());
        assert!(language_args(&json!({ "from": 5, "to": "abcd" })).is_empty());
        assert!(language_args(&Value::Null).is_empty());
        assert_eq!(language_args(&json!({ "to": "deu" })), ["--to", "deu"]);
        assert_eq!(language_args(&json!({ "from": "pt-BR" })), ["--from", "pt-BR"]);
        for bad in ["zh-", "zh-H", "zh-Hansx", "zh-Hans-CN", "zh_Hans", "-Hans", "zh-12"] {
            assert!(language_args(&json!({ "to": bad })).is_empty(), "{bad}");
        }
    }

    #[test]
    fn disabled_and_unstartable() {
        let (_dir, mut b) = bridge("exit 0");
        b.program = "/yok/translate-cli".into();
        let e = b.translate(&json!({}), &|| false).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (500, "ocr_failed"));
        assert!(e.message.starts_with("OCR başlatılamadı: "));
        // Hata sonrası meşgul bayrağı kalmaz.
        assert_eq!(b.translate(&json!({}), &|| false).unwrap_err().code, "ocr_failed");
        b.enabled = Box::new(|| false);
        let e = b.translate(&json!({}), &|| false).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (409, "plugin_disabled"));
    }

    #[test]
    fn failures_map_like_js() {
        assert_eq!(failure("echo ilk >&2; echo 'Bölge SEÇİLMEDİ' >&2; echo >&2; exit 1").1, "ocr_failed");
        let (status, code, message) = failure("echo ilk >&2; echo 'Bölge seçilmedi.' >&2; echo >&2; exit 1");
        assert_eq!((status, code.as_str(), message.as_str()), (400, "ocr_cancelled", "Bölge seçilmedi."));
        let (status, code, message) = failure("echo 'Tesseract bulunamadı' >&2; exit 1");
        assert_eq!((status, code.as_str(), message.as_str()), (422, "ocr_failed", "Tesseract bulunamadı"));
        assert_eq!(failure("exit 7").2, "OCR başarısız (çıkış kodu 7)");
        assert_eq!(failure("exit 0"), (422, "ocr_failed".into(), "OCR geçerli bir sonuç döndürmedi".into()));
        assert_eq!(failure("echo \"Ayarlardan OCR'ı açın.\" >&2").2, "Ayarlardan OCR'ı açın.");
        assert_eq!(failure("kill -KILL $$").0, 504);
    }

    #[test]
    fn large_output_on_both_pipes_does_not_deadlock() {
        let script = "i=0; while [ $i -lt 3000 ]; do printf '%0100d\\n' $i; printf '%0100d\\n' $i >&2; i=$((i+1)); done; echo '{\"ok\":1}'";
        let (_dir, bridge) = bridge(script);
        assert_eq!(bridge.translate(&json!({}), &|| false).unwrap()["ok"], 1);
    }

    #[test]
    fn timeout_is_504_even_if_cli_traps_sigterm() {
        let (_dir, mut b) = bridge("trap 'exit 143' TERM; while :; do sleep 0.05; done");
        b.timeout = Duration::from_millis(300);
        let begun = Instant::now();
        let e = b.translate(&json!({}), &|| false).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (504, "ocr_timeout"));
        assert!(begun.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn grandchild_holding_pipes_does_not_hang() {
        let (_dir, bridge) = bridge("sleep 4 & echo '{\"ok\":1}'");
        let begun = Instant::now();
        assert_eq!(bridge.translate(&json!({}), &|| false).unwrap()["ok"], 1);
        assert!(begun.elapsed() < Duration::from_secs(3));
    }

    fn gone(pid_file: &Path) -> bool {
        let pid = fs::read_to_string(pid_file).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            // Yok ya da yalnız toplanmayı bekleyen zombi.
            match fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
                Err(_) => return true,
                Ok(stat) if stat.rsplit(") ").next().is_some_and(|s| s.starts_with('Z')) => return true,
                Ok(_) if Instant::now() >= end => return false,
                Ok(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    #[test]
    fn timeout_kills_grandchildren() {
        // İlki: CLI SIGTERM ile çıkar, torun yok sayar. İkincisi: ikisi de yok sayar.
        for trap in ["trap 'exit 143' TERM", "trap '' TERM"] {
            let (dir, mut b) = bridge("");
            let pid = dir.path().join("pid");
            let script = format!(
                "{trap}; sh -c 'trap \"\" TERM; exec sleep 30' & echo $! > '{}'; while :; do sleep 0.05; done",
                pid.display()
            );
            fs::write(dir.path().join(ENTRY), script).unwrap();
            b.timeout = Duration::from_millis(500);
            assert_eq!(b.translate(&json!({}), &|| false).unwrap_err().code, "ocr_timeout");
            assert!(gone(&pid), "{trap}");
        }
    }

    #[test]
    fn only_one_at_a_time() {
        let (dir, bridge) = bridge("");
        let started = dir.path().join("basladi");
        let go = dir.path().join("devam");
        let script = format!(
            "touch '{}'; while [ ! -e '{}' ]; do sleep 0.02; done; echo '{{}}'",
            started.display(),
            go.display()
        );
        fs::write(dir.path().join(ENTRY), script).unwrap();
        thread::scope(|s| {
            let first = s.spawn(|| bridge.translate(&json!({}), &|| false));
            let end = Instant::now() + Duration::from_secs(5);
            while !started.exists() {
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(10));
            }
            let e = bridge.translate(&json!({}), &|| false).unwrap_err();
            assert_eq!((e.status, e.code.as_str()), (409, "ocr_busy"));
            fs::write(&go, "").unwrap();
            assert_eq!(first.join().unwrap().unwrap(), json!({ "source": "ocr" }));
        });
        assert!(bridge.translate(&json!({}), &|| false).is_ok());
    }

    #[test]
    fn shortcut_repeats() {
        let press = json!({ "shortcut": true, "textOnly": true });
        let (dir, bridge) = bridge(r#"printf '{"args":"%s"}\n' "$*""#);
        assert_eq!(bridge.translate(&press, &|| false).unwrap()["args"], "ocr-cli --text-only");
        // Birikip seçimden hemen sonra gelen basış yeni seçim açmaz; düğme ve sonraki basış açar.
        assert_eq!(bridge.translate(&press, &|| false).unwrap_err().code, "ocr_busy");
        assert!(bridge.translate(&json!({}), &|| false).is_ok());
        bridge.slot.lock().ended = Instant::now().checked_sub(COOLDOWN);
        assert!(bridge.translate(&press, &|| false).is_ok());

        // Takılan seçim: taze iken basış yok sayılır, RESTART_AFTER sonrası yerine yenisi açılır.
        bridge.slot.lock().ended = None;
        fs::write(dir.path().join(ENTRY), format!("if mkdir '{0}/ilk'; then exec sleep 30; fi; echo '{{}}'", dir.path().display())).unwrap();
        thread::scope(|s| {
            let first = s.spawn(|| bridge.translate(&press, &|| false));
            let end = Instant::now() + Duration::from_secs(5);
            while !dir.path().join("ilk").exists() {
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(bridge.translate(&press, &|| false).unwrap_err().code, "ocr_busy");
            bridge.slot.lock().active.as_mut().unwrap().0 = Instant::now().checked_sub(RESTART_AFTER).unwrap();
            assert!(bridge.translate(&press, &|| false).is_ok());
            assert_eq!(first.join().unwrap().unwrap_err().code, "ocr_cancelled");
        });
    }
}
