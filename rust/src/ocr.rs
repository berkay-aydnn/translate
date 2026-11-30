//! Karşılığı: daemon/src/ocr.js
//!
//! OCR eklentisi köprüsü. Asıl iş plugins/ocr/bin/translate-ocr.js'tedir (bölge seçimi → tesseract → POST /v1/translate).
//! Daemon bu CLI'ı yalnızca istek geldiğinde ve eklenti açıksa başlatır; kapalıyken hiçbir şey yüklenmez.
use crate::{
    error::{AppError, Result},
    plugin_host::{find_entry, node_command, plugin_roots},
    plugins::PluginManager,
};
use serde_json::{Map, Value};
use std::{
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const ENTRY: &str = "ocr/bin/translate-ocr.js";
/// Kullanıcı bölge seçerken bekleyebilir.
const TIMEOUT: Duration = Duration::from_secs(120);
/// SIGTERM sonrası temizlik için tanınan süre.
const KILL_GRACE: Duration = Duration::from_secs(3);
/// Süreç bittiği halde borular (ör. torun süreç yüzünden) kapanmazsa beklenecek süre.
const DRAIN_GRACE: Duration = Duration::from_secs(1);
const MAX_OUTPUT: usize = 4 << 20;

pub struct OcrBridge {
    enabled: Box<dyn Fn() -> bool + Send + Sync>,
    port: u16,
    roots: Vec<PathBuf>,
    node: OsString,
    timeout: Duration,
    running: AtomicBool,
}

/// Aynı anda tek bölge seçimi; her çıkış yolunda bırakılır.
struct Busy<'a>(&'a AtomicBool);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl OcrBridge {
    pub fn new(plugins: Arc<PluginManager>, port: u16) -> Self {
        Self {
            enabled: Box::new(move || plugins.is_enabled("ocr")),
            port,
            roots: plugin_roots(),
            node: node_command(),
            timeout: TIMEOUT,
            running: AtomicBool::new(false),
        }
    }

    pub fn translate(&self, body: &Value) -> Result<Value> {
        if !(self.enabled)() {
            return Err(AppError::new(409, "plugin_disabled", "Ekrandan çeviri eklentisi kapalı. Ayarlar → Eklentiler bölümünden açın."));
        }
        let cli = find_entry(&self.roots, ENTRY)
            .map_err(|p| AppError::new(500, "plugin_missing", format!("OCR eklentisi bulunamadı: {}", p.display())))?;
        if self.running.swap(true, Ordering::SeqCst) {
            return Err(AppError::new(409, "ocr_busy", "Ekrandan çeviri zaten sürüyor"));
        }
        let _busy = Busy(&self.running);

        let run = self
            .run_cli(&cli, &language_args(body))
            .map_err(|e| AppError::new(500, "ocr_failed", format!("OCR başlatılamadı: {e}")))?;
        interpret(run)
    }

    fn run_cli(&self, cli: &Path, args: &[String]) -> io::Result<Run> {
        let mut command = Command::new(&self.node);
        command.arg(cli).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // CLI çeviri isteğini doğru porta göndersin.
        if self.port != 0 {
            command.env("TRANSLATE_APP_PORT", self.port.to_string());
        }
        let mut child = command.spawn()?;
        let result = collect(&mut child, self.timeout);
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

fn language_args(body: &Value) -> Vec<String> {
    // ^[a-z]{2,3}$
    let lang = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .filter(|l| (2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase()))
    };
    let mut args = Vec::new();
    for key in ["from", "to"] {
        if let Some(value) = lang(key) {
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

/// stdout/stderr'i eşzamanlı okur, süre aşılırsa süreci sonlandırır ve her durumda toplar.
fn collect(child: &mut Child, timeout: Duration) -> io::Result<Run> {
    let (tx, rx) = mpsc::channel();
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(io::Error::other("çıktı borusu açılamadı"));
    };
    let stdout = reader(stdout, tx.clone())?;
    let stderr = reader(stderr, tx)?;

    let deadline = Instant::now() + timeout;
    let mut open = 2;
    let mut exited: Option<(ExitStatus, Instant)> = None;
    let mut timed_out = false;
    let mut killed = false;
    let status = loop {
        if exited.is_none() {
            exited = child.try_wait()?.map(|s| (s, Instant::now()));
        }
        if let Some((status, at)) = exited {
            if open == 0 || at.elapsed() >= DRAIN_GRACE {
                break status;
            }
        } else if Instant::now() >= deadline {
            // Yalnız toplanmamış sürece sinyal gider: toplayan tek yer yukarıdaki try_wait.
            if !timed_out {
                timed_out = true;
                // SAFETY: child henüz toplanmadı, pid ona ait.
                unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
            } else if !killed && Instant::now() >= deadline + KILL_GRACE {
                killed = true;
                child.kill()?;
            }
        }
        let tick = Duration::from_millis(30);
        if open == 0 {
            thread::sleep(tick);
        } else if rx.recv_timeout(tick).is_ok() {
            open -= 1;
        }
    };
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
    use serde_json::json;
    use std::fs;

    /// "node" yerine /bin/sh; CLI dosyası bir kabuk betiğidir.
    fn bridge(script: &str) -> (tempfile::TempDir, OcrBridge) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("ocr/bin")).unwrap();
        fs::write(dir.path().join(ENTRY), script).unwrap();
        let bridge = OcrBridge {
            enabled: Box::new(|| true),
            port: 4242,
            roots: vec![dir.path().into()],
            node: "/bin/sh".into(),
            timeout: Duration::from_secs(10),
            running: AtomicBool::new(false),
        };
        (dir, bridge)
    }

    fn failure(script: &str) -> (u16, String, String) {
        let (_dir, bridge) = bridge(script);
        let e = bridge.translate(&json!({})).unwrap_err();
        (e.status, e.code, e.message)
    }

    #[test]
    fn success_passes_arguments_port_and_marks_source() {
        let (_dir, bridge) = bridge(r#"echo gürültü; printf '{"source":"cli","args":"%s","port":"%s","x":1}\n' "$*" "$TRANSLATE_APP_PORT""#);
        let result = bridge.translate(&json!({ "from": "en", "to": "tr", "engine": "x" })).unwrap();
        assert_eq!(result.to_string(), r#"{"source":"ocr","args":"--from en --to tr","port":"4242","x":1}"#);
        let result = bridge.translate(&json!({ "from": "auto", "to": "zh-Hans" })).unwrap();
        assert_eq!(result["args"], "");
    }

    #[test]
    fn language_filter() {
        assert!(language_args(&json!({ "from": "--x", "to": "TR" })).is_empty());
        assert!(language_args(&json!({ "from": 5, "to": "abcd" })).is_empty());
        assert!(language_args(&Value::Null).is_empty());
        assert_eq!(language_args(&json!({ "to": "deu" })), ["--to", "deu"]);
    }

    #[test]
    fn disabled_missing_and_unstartable() {
        let (dir, mut b) = bridge("exit 0");
        b.node = "/yok/node".into();
        let e = b.translate(&json!({})).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (500, "ocr_failed"));
        assert!(e.message.starts_with("OCR başlatılamadı: "));
        // Hata sonrası meşgul bayrağı kalmaz.
        assert_eq!(b.translate(&json!({})).unwrap_err().code, "ocr_failed");
        fs::remove_file(dir.path().join(ENTRY)).unwrap();
        let e = b.translate(&json!({})).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (500, "plugin_missing"));
        b.enabled = Box::new(|| false);
        let e = b.translate(&json!({})).unwrap_err();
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
        assert_eq!(bridge.translate(&json!({})).unwrap()["ok"], 1);
    }

    #[test]
    fn timeout_is_504_even_if_cli_traps_sigterm() {
        let (_dir, mut b) = bridge("trap 'exit 143' TERM; while :; do sleep 0.05; done");
        b.timeout = Duration::from_millis(300);
        let begun = Instant::now();
        let e = b.translate(&json!({})).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (504, "ocr_timeout"));
        assert!(begun.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn grandchild_holding_pipes_does_not_hang() {
        let (_dir, bridge) = bridge("sleep 4 & echo '{\"ok\":1}'");
        let begun = Instant::now();
        assert_eq!(bridge.translate(&json!({})).unwrap()["ok"], 1);
        assert!(begun.elapsed() < Duration::from_secs(3));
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
            let first = s.spawn(|| bridge.translate(&json!({})));
            let end = Instant::now() + Duration::from_secs(5);
            while !started.exists() {
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(10));
            }
            let e = bridge.translate(&json!({})).unwrap_err();
            assert_eq!((e.status, e.code.as_str()), (409, "ocr_busy"));
            fs::write(&go, "").unwrap();
            assert_eq!(first.join().unwrap().unwrap(), json!({ "source": "ocr" }));
        });
        assert!(bridge.translate(&json!({})).is_ok());
    }
}
