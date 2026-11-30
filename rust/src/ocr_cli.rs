//! Eski Node karşılığı (git b324596): plugins/ocr. Ayrı süreç: `translate-cli ocr-cli [--notify] [--from X] [--to Y]`
//!
//! Bölge seçimi → tesseract → daemon'a POST /v1/translate → sonuç JSON'u stdout'a.
use crate::paths::Paths;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::{
    ffi::{CString, OsStr, OsString},
    fs,
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{symlink, DirBuilderExt, MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicI32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const USAGE: &str = "Kullanım: translate-cli ocr-cli [--notify] [--capture-only | --image <ad>] [--text-only] [--from <dil>] [--to <dil>]";
const INSTALL_TESSERACT: &str = "Fedora: sudo dnf install tesseract tesseract-langpack-eng tesseract-langpack-tur";
const DISABLED: &str = "Ayarlardan OCR'ı açın.";
const DEFAULT_PORT: u64 = 47321;
const TRANSLATE_TIMEOUT: Duration = Duration::from_secs(30);
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);
/// Alt sürece SIGTERM sonrası SIGKILL'e kadar tanınan süre.
const KILL_GRACE: Duration = Duration::from_secs(1);
/// Süreç bittiği halde borular (ör. torun süreç yüzünden) kapanmazsa beklenecek süre.
const DRAIN_GRACE: Duration = Duration::from_secs(1);
const TICK: Duration = Duration::from_millis(20);
const MAX_OUTPUT: u64 = 1 << 20;
const MAX_RESPONSE: u64 = 8 << 20;

/// Yakalanan sinyal numarası; 0 = yok.
static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(signal: libc::c_int) {
    SIGNAL.store(signal, Ordering::SeqCst);
}

fn install_signal_handlers() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: işleyici yalnız atomik yazar (sinyal güvenli); yapı sıfırlanıp dolduruluyor.
        // exec sırasında yakalanan sinyaller alt süreçte varsayılana döner.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

fn interrupted() -> bool {
    SIGNAL.load(Ordering::SeqCst) != 0
}

#[derive(Debug)]
enum Fail {
    Interrupted,
    Message(String),
}
impl From<String> for Fail {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}
impl From<&str> for Fail {
    fn from(message: &str) -> Self {
        Self::Message(message.into())
    }
}
impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Self::Message(e.to_string())
    }
}
type Step<T> = std::result::Result<T, Fail>;

fn check_signal() -> Step<()> {
    if interrupted() {
        Err(Fail::Interrupted)
    } else {
        Ok(())
    }
}

fn say(mut stream: impl Write, text: &str) {
    // Kapanmış boru yüzünden panik olmasın.
    let _ = writeln!(stream, "{text}");
}

#[derive(Debug, Default)]
struct Options {
    help: bool,
    notify: bool,
    text_only: bool,
    capture_only: bool,
    image: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

/// Node `parseArgs` (strict) davranışı ve hata mesajları.
fn parse_args(args: &[String]) -> std::result::Result<Options, String> {
    let unknown = |name: &str| {
        format!("Unknown option '{name}'. To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- \"{name}\"")
    };
    let positional = |name: &str| format!("Unexpected argument '{name}'. This command does not take positional arguments");
    let mut options = Options::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            if let Some(next) = rest.next() {
                return Err(positional(next));
            }
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            match name {
                "help" | "notify" | "text-only" | "capture-only" => {
                    if inline.is_some() {
                        let shown = if name == "help" { "-h, --help".into() } else { format!("--{name}") };
                        return Err(format!("Option '{shown}' does not take an argument"));
                    }
                    match name {
                        "help" => options.help = true,
                        "notify" => options.notify = true,
                        "capture-only" => options.capture_only = true,
                        _ => options.text_only = true,
                    }
                }
                "from" | "to" | "image" => {
                    let value = match inline {
                        Some(value) => value.to_string(),
                        None => {
                            let value = rest.next().ok_or_else(|| format!("Option '--{name} <value>' argument missing"))?;
                            if value.len() > 1 && value.starts_with('-') {
                                return Err(format!("Option '--{name}' argument is ambiguous.\nDid you forget to specify the option argument for '--{name}'?\nTo specify an option argument starting with a dash use '--{name}=-XYZ'."));
                            }
                            value.clone()
                        }
                    };
                    match name {
                        "from" => options.from = Some(value),
                        "to" => options.to = Some(value),
                        _ => options.image = Some(value),
                    }
                }
                _ => return Err(unknown(&format!("--{name}"))),
            }
        } else if arg.len() > 1 && arg.starts_with('-') {
            for short in arg.chars().skip(1) {
                if short != 'h' {
                    return Err(unknown(&format!("-{short}")));
                }
                options.help = true;
            }
        } else {
            return Err(positional(arg));
        }
    }
    Ok(options)
}

/// None: OCR kapalı. Some: tesseract dil ayarı.
fn read_settings(file: &Path) -> std::result::Result<Option<String>, String> {
    let contents = match fs::read(file) {
        Ok(contents) => contents,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("OCR ayarları okunamadı ({}): {e}", file.display())),
    };
    let settings: Value = serde_json::from_str(&String::from_utf8_lossy(&contents))
        .map_err(|_| format!("OCR ayarları geçerli JSON içermiyor ({}). {DISABLED}", file.display()))?;
    let ocr = &settings["ocr"];
    if ocr["enabled"] != Value::Bool(true) {
        return Ok(None);
    }
    let valid = |language: &str| {
        let name = language.strip_prefix("script/").unwrap_or(language);
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    match ocr.get("languages") {
        None => Ok(Some("eng+tur".into())),
        Some(Value::String(languages)) if languages.split('+').all(valid) => Ok(Some(languages.clone())),
        Some(_) => Err(format!("OCR dil ayarı geçersiz ({}). eng+tur gibi Tesseract dil kodları girin.", file.display())),
    }
}

/// Daemon portu: TRANSLATE_APP_PORT → config.json içindeki port → 47321.
fn daemon_port(env: Option<&str>, config_file: &Path) -> u64 {
    let integer = |n: f64| (n.fract() == 0.0 && n > 0.0).then_some(n as u64);
    env.and_then(|v| v.trim().parse().ok())
        .and_then(integer)
        .or_else(|| {
            let config: Value = serde_json::from_slice(&fs::read(config_file).ok()?).ok()?;
            config["port"].as_f64().and_then(integer)
        })
        .unwrap_or(DEFAULT_PORT)
}

/// JavaScript'in `\s` / `trim` boşluk tanımı (U+0085 hariç, U+FEFF dahil).
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// Tesseract çıktısını okunur hâle getirir:
/// - Satır sonunda tireyle bölünmüş sözcükleri birleştirir.
/// - Aynı paragraftaki satırları tek satıra çeker (OCR satır kırılımları anlamsızdır).
/// - Boş satırla ayrılmış paragrafları korur.
fn clean_text(text: &str) -> String {
    // Satır içi boşluk (CR/LF dışındaki JS boşlukları) ve bütün JS boşlukları.
    const H: &str = r"[\t\x0B\x0C \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";
    const S: &str = r"[\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";
    let compile = |pattern: String| Regex::new(&pattern).expect("sabit regex");
    let hyphen = compile(format!(r"(\p{{L}})[-\u{{ad}}\u{{2010}}]{H}*\r?\n{H}*(\p{{L}})"));
    let paragraph = compile(format!(r"\r?\n{H}*\r?\n{S}*"));
    let spaces = compile(format!("{S}+"));

    let text = text.replace('\u{c}', "\n\n");
    // Lookahead yok: sonraki eşleşme, ikinci harften başlar ("a-\nb-\nc" zinciri).
    let mut joined = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 0);
    while let Some(found) = hyphen.captures_at(&text, at) {
        let (Some(before), Some(after)) = (found.get(1), found.get(2)) else { break };
        joined.push_str(&text[copied..before.end()]);
        copied = after.start();
        at = after.start();
    }
    joined.push_str(&text[copied..]);

    paragraph
        .split(&joined)
        .map(|p| spaces.replace_all(p, " ").trim_matches(is_js_space).to_string())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

enum ExecError {
    NotFound,
    Spawn(io::Error),
    Interrupted,
    TimedOut,
}

fn drain(pipe: Option<impl Read + Send + 'static>, index: usize, done: mpsc::Sender<(usize, Vec<u8>)>) {
    thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = (&mut pipe).take(MAX_OUTPUT).read_to_end(&mut buffer);
            // Sınır aşılırsa okumaya devam et (süreç tıkanmasın), fazlasını at.
            let _ = io::copy(&mut pipe, &mut io::sink());
        }
        let _ = done.send((index, buffer));
    });
}

fn terminate(child: &mut Child) {
    if matches!(child.try_wait(), Ok(None)) {
        // SAFETY: child henüz toplanmadı, pid ona ait.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        let end = Instant::now() + KILL_GRACE;
        while Instant::now() < end {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(TICK);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Komutu çalıştırır; sinyal gelirse ya da süre aşılırsa alt süreci öldürür.
fn exec(command: &mut Command, timeout: Option<Duration>) -> std::result::Result<Output, ExecError> {
    if interrupted() {
        return Err(ExecError::Interrupted);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| if e.kind() == io::ErrorKind::NotFound { ExecError::NotFound } else { ExecError::Spawn(e) })?;
    let (tx, rx) = mpsc::channel();
    drain(child.stdout.take(), 0, tx.clone());
    drain(child.stderr.take(), 1, tx);

    let begun = Instant::now();
    let mut buffers = [Vec::new(), Vec::new()];
    let mut open = 2;
    let mut exited: Option<(ExitStatus, Instant)> = None;
    loop {
        if interrupted() {
            terminate(&mut child);
            return Err(ExecError::Interrupted);
        }
        if exited.is_none() {
            exited = child.try_wait().map_err(ExecError::Spawn)?.map(|s| (s, Instant::now()));
        }
        if let Some((status, at)) = exited {
            if open == 0 || at.elapsed() >= DRAIN_GRACE {
                let [stdout, stderr] = buffers;
                return Ok(Output { status, stdout, stderr });
            }
        } else if timeout.is_some_and(|t| begun.elapsed() >= t) {
            terminate(&mut child);
            return Err(ExecError::TimedOut);
        }
        if open == 0 {
            thread::sleep(TICK);
        } else if let Ok((index, buffer)) = rx.recv_timeout(TICK) {
            buffers[index] = buffer;
            open -= 1;
        }
    }
}

fn tesseract<S: AsRef<OsStr>>(args: &[S]) -> Step<String> {
    let broken = |detail: &str| {
        Fail::Message(format!("Tesseract çalıştırılamadı. OCR dil paketlerini kontrol edin. {INSTALL_TESSERACT}\n{detail}"))
    };
    let mut command = Command::new("tesseract");
    command.args(args);
    match exec(&mut command, None) {
        Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(out) => {
            check_signal()?;
            let stderr = String::from_utf8_lossy(&out.stderr);
            let detail = stderr.trim_matches(is_js_space);
            if detail.is_empty() {
                let args: Vec<_> = args.iter().map(|a| a.as_ref().to_string_lossy()).collect();
                Err(broken(&format!("Command failed: tesseract {}\n", args.join(" "))))
            } else {
                Err(broken(detail))
            }
        }
        Err(ExecError::NotFound) => Err(format!("Tesseract bulunamadı. {INSTALL_TESSERACT}").into()),
        Err(ExecError::Interrupted) => Err(Fail::Interrupted),
        Err(ExecError::Spawn(e)) => Err(broken(&format!("spawn tesseract: {e}"))),
        Err(ExecError::TimedOut) => Err(broken("zaman aşımı")),
    }
}

/// Araç kurulu değilse None; başarısızsa hata.
fn run_if_installed(name: &str, command: &mut Command) -> Step<Option<Output>> {
    let failed = |detail: &str| {
        let space = if detail.is_empty() { "" } else { " " };
        Fail::Message(format!("Ekran bölgesi alınamadı ({name}).{space}{detail}"))
    };
    match exec(command, None) {
        Ok(out) if out.status.success() => Ok(Some(out)),
        Ok(out) => {
            check_signal()?;
            Err(failed(String::from_utf8_lossy(&out.stderr).trim_matches(is_js_space)))
        }
        Err(ExecError::NotFound) => Ok(None),
        Err(ExecError::Interrupted) => Err(Fail::Interrupted),
        Err(ExecError::Spawn(_) | ExecError::TimedOut) => Err(failed("")),
    }
}

fn env_value(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

/// Spectacle'ı kullanıcının kendi ayarlarına dokunmadan, yalnızca bu çağrı için
/// "fareyi bırakınca yakala" moduyla çalıştırır. Böylece Enter/onay gerekmez ve
/// kullanıcının spectaclerc dosyasına son kayıt konumu gibi şeyler yazılmaz.
/// Dönen yol, o çağrının XDG_CONFIG_HOME değeridir.
fn spectacle_config(output: &Path) -> io::Result<PathBuf> {
    let config = output.with_file_name("spectacle-config");
    fs::create_dir_all(&config)?;
    fs::write(
        config.join("spectaclerc"),
        "[General]\nuseReleaseToCapture=true\nshowMagnifier=ShowMagnifierNever\nrememberSelectionRect=Never\n",
    )?;
    // Tema/renkler kaybolmasın diye kdeglobals'ı bağla.
    let user = env_value("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env_value("HOME").unwrap_or_default()).join(".config"));
    let _ = symlink(user.join("kdeglobals"), config.join("kdeglobals"));
    Ok(config)
}

fn has_grim() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    std::env::split_paths(&path).any(|dir| {
        let candidate = if dir.as_os_str().is_empty() { PathBuf::from("grim") } else { dir.join("grim") };
        CString::new(candidate.as_os_str().as_bytes())
            // SAFETY: NUL ile biten geçerli bir C dizgisi.
            .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0)
    })
}

fn verify_capture(output: &Path) -> Step<()> {
    match fs::metadata(output) {
        Ok(file) if file.is_file() && file.len() > 0 => Ok(()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Err("Ekran görüntüsü oluşmadı. Bir bölge seçip tekrar deneyin.".into()),
    }
}

fn capture_region(output: &Path) -> Step<()> {
    let mut spectacle = Command::new("spectacle");
    spectacle
        .args(["-r", "-b", "-n", "-o"])
        .arg(output)
        .env("XDG_CONFIG_HOME", spectacle_config(output)?);
    if run_if_installed("spectacle", &mut spectacle)?.is_some() {
        return verify_capture(output);
    }

    let session = env_value("XDG_SESSION_TYPE");
    let session = session.as_deref().and_then(OsStr::to_str);
    let wayland = session == Some("wayland") || (session != Some("x11") && env_value("WAYLAND_DISPLAY").is_some());
    if wayland {
        if has_grim() {
            if let Some(selection) = run_if_installed("slurp", &mut Command::new("slurp"))? {
                let stdout = String::from_utf8_lossy(&selection.stdout);
                let geometry = stdout.trim_matches(is_js_space);
                if geometry.is_empty() {
                    return Err("Ekran bölgesi seçilmedi.".into());
                }
                if run_if_installed("grim", Command::new("grim").args(["-g", geometry]).arg(output))?.is_some() {
                    return verify_capture(output);
                }
            }
        }
        return Err("Wayland ekran görüntüsü aracı bulunamadı. Fedora: sudo dnf install spectacle (grim destekli oturumlarda: sudo dnf install grim slurp).".into());
    }

    if run_if_installed("maim", Command::new("maim").arg("-s").arg(output))?.is_some()
        || run_if_installed("import", Command::new("import").arg(output))?.is_some()
    {
        return verify_capture(output);
    }
    Err("X11 ekran görüntüsü aracı bulunamadı. Fedora: sudo dnf install maim (veya sudo dnf install ImageMagick).".into())
}

const IMAGE: &str = "region.png";
const TEMP_PREFIX: &str = "translate-ocr-";
/// Panel görüntüyü hemen okur; bundan eski klasör, panel açılamadan kapandığı için sahipsizdir.
const STALE: Duration = Duration::from_secs(10 * 60);

/// `--capture-only` ile bırakılıp hiç okunmamış görüntüleri siler.
fn remove_stale() {
    // SAFETY: geteuid her zaman başarılıdır.
    let uid = unsafe { libc::geteuid() };
    for entry in fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_str().is_some_and(|n| n.starts_with(TEMP_PREFIX));
        let Ok(meta) = entry.metadata() else { continue };
        let old = meta.modified().is_ok_and(|t| t.elapsed().is_ok_and(|age| age > STALE));
        if ours && old && meta.is_dir() && meta.uid() == uid {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// `--capture-only` çıktısındaki klasör; okunduktan sonra silinir.
fn open_capture(name: &str) -> Step<TempDir> {
    let plain = name.strip_prefix(TEMP_PREFIX).is_some_and(|n| n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let path = std::env::temp_dir().join(name);
    // SAFETY: geteuid her zaman başarılıdır.
    let uid = unsafe { libc::geteuid() };
    if !plain || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && m.uid() == uid) {
        return Err("Ekran görüntüsü bulunamadı. Bölgeyi yeniden seçin.".into());
    }
    Ok(TempDir(path))
}

/// Yalnız sahibinin okuyabildiği geçici klasör; her çıkış yolunda silinir.
struct TempDir(PathBuf);
impl TempDir {
    fn new() -> io::Result<Self> {
        let base = std::env::temp_dir();
        let mut attempt = 0u32;
        loop {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let path = base.join(format!("{TEMP_PREFIX}{}-{nanos:x}-{attempt}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let dir = Self(path);
                    // Kısıtlayıcı umask izinleri daraltmış olabilir.
                    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700))?;
                    return Ok(dir);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => attempt += 1,
                Err(e) => return Err(e),
            }
        }
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn capture() -> Step<TempDir> {
    remove_stale();
    tesseract(&["--version"])?;
    let dir = TempDir::new()?;
    capture_region(&dir.0.join(IMAGE))?;
    Ok(dir)
}

fn recognize(dir: &TempDir, languages: &str) -> Step<String> {
    let png = dir.0.join(IMAGE);
    let args = [png.as_os_str(), OsStr::new("-"), OsStr::new("-l"), OsStr::new(languages)];
    Ok(clean_text(&tesseract(&args)?))
}

fn refused(error: &ureq::Transport) -> bool {
    let mut source = std::error::Error::source(error);
    while let Some(e) = source {
        if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::ConnectionRefused) {
            return true;
        }
        source = e.source();
    }
    false
}

fn request(address: &str, body: &str, timeout: Duration) -> std::result::Result<Value, String> {
    let unreachable = || format!("Çeviri daemon’una bağlanılamadı ({address}).");
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        // Süre sınırını çağıran uygular; bu yalnız arkada kalan iş parçacığı için emniyet.
        .timeout(timeout + Duration::from_secs(1))
        .build();
    let sent = agent
        .post(&format!("http://{address}/v1/translate"))
        .set("Content-Type", "application/json")
        .send_string(body);
    let response = match sent {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(e)) if refused(&e) => {
            return Err(format!("Çeviri daemon’u çalışmıyor ({address}). Translate uygulamasını veya daemon’u başlatın."));
        }
        Err(ureq::Error::Transport(_)) => return Err(unreachable()),
    };
    let status = response.status();
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        return Err(unreachable());
    }
    let invalid = || format!("Çeviri daemon’u geçerli JSON döndürmedi (HTTP {status}).");
    let mut raw = Vec::new();
    response.into_reader().take(MAX_RESPONSE).read_to_end(&mut raw).map_err(|_| invalid())?;
    let data: Value = serde_json::from_str(&String::from_utf8_lossy(&raw)).map_err(|_| invalid())?;
    if !(200..300).contains(&status) {
        return Err(match data["error"]["message"].as_str() {
            Some(message) if !message.is_empty() => message.to_string(),
            _ => format!("Çeviri başarısız (HTTP {status})."),
        });
    }
    if !data["translation"].is_string() {
        return Err("Daemon yanıtında çeviri metni eksik.".into());
    }
    Ok(data)
}

/// İsteği ayrı iş parçacığında yapar; böylece sinyal ve süre sınırı beklemeyi keser.
fn translate(port: u64, payload: Value, timeout: Duration) -> Step<Value> {
    let address = format!("127.0.0.1:{port}");
    let body = payload.to_string();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(request(&address, &body, timeout));
    });
    let deadline = Instant::now() + timeout;
    loop {
        check_signal()?;
        match rx.recv_timeout(TICK) {
            Ok(result) => return Ok(result?),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err("Çeviri daemon’u 30 saniye içinde yanıt vermedi.".into());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Çeviri isteği yarıda kaldı.".into()),
        }
    }
}

/// Tam sayı değerli ondalıkları JSON.stringify gibi yazar (1.0 → 1).
fn normalize_numbers(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_f64() => {
            if let Some(f) = n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9.2e18) {
                *value = json!(f as i64);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_numbers),
        Value::Object(map) => map.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Uzunluk JS gibi UTF-16 birimiyle ölçülür; karakter ortadan bölünmez.
fn shorten(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    let mut units = 0;
    let head: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units < max
        })
        .collect();
    format!("{}…", head.trim_end_matches(is_js_space))
}

fn notify(message: &str, title: &str, original: Option<&str>) {
    // Çeviri üstte, okunan özgün metin altta italik ve kısaltılmış olarak gösterilir.
    let mut body = escape_markup(message);
    if let Some(original) = original.filter(|o| !o.is_empty()) {
        body.push_str(&format!("\n\n<i>{}</i>", escape_markup(&shorten(original, 280))));
    }
    let mut command = Command::new("notify-send");
    command.args(["--app-name=Translate", "--icon=dev.berkay.translate_app", "--", title, &body]);
    match exec(&mut command, Some(NOTIFY_TIMEOUT)) {
        Ok(out) if out.status.success() => {}
        Err(ExecError::Interrupted) => {}
        Err(ExecError::NotFound) => say(io::stderr(), "notify-send bulunamadı. Fedora: sudo dnf install libnotify"),
        _ if interrupted() => {}
        _ => say(io::stderr(), "Masaüstü bildirimi gönderilemedi."),
    }
}

fn report(options: &Options, message: &str) {
    say(io::stderr(), message);
    if options.notify {
        notify(message, "Ekrandan çeviri", None);
    }
}

fn execute(options: &Options) -> Step<()> {
    let paths = Paths::resolve();
    let languages = read_settings(&paths.plugins_file)?;
    check_signal()?;
    let Some(languages) = languages else {
        report(options, DISABLED);
        return Ok(());
    };
    if !cfg!(target_os = "linux") {
        return Err("Ekrandan OCR şu anda yalnızca Linux'ta destekleniyor.".into());
    }
    let dir = match &options.image {
        Some(name) => open_capture(name)?,
        None => capture()?,
    };
    check_signal()?;
    if options.capture_only {
        // Klasör bırakılır: panel `--image` ile okutup sildirir.
        let path = std::mem::ManuallyDrop::new(dir);
        let name = path.0.file_name().unwrap_or_default().to_string_lossy();
        say(io::stdout(), &json!({ "image": name }).to_string());
        return Ok(());
    }
    let text = recognize(&dir, &languages)?;
    drop(dir);
    check_signal()?;
    if text.is_empty() {
        return Err("Seçilen bölgede metin bulunamadı.".into());
    }

    // Çeviriyi açılan panel kendisi ister.
    if options.text_only {
        say(io::stdout(), &json!({ "text": text }).to_string());
        return Ok(());
    }

    let mut payload = Map::new();
    payload.insert("text".into(), text.clone().into());
    for (key, value) in [("from", &options.from), ("to", &options.to)] {
        if let Some(value) = value {
            payload.insert(key.into(), value.clone().into());
        }
    }
    payload.insert("source".into(), "ocr".into());
    let env_port = std::env::var("TRANSLATE_APP_PORT").ok();
    let port = daemon_port(env_port.as_deref(), &paths.config_file);
    let mut result = translate(port, payload.into(), TRANSLATE_TIMEOUT)?;
    check_signal()?;
    normalize_numbers(&mut result);
    say(io::stdout(), &result.to_string());
    if options.notify {
        let lang = |key: &str| result[key].as_str().filter(|l| !l.is_empty());
        let langs = match (lang("from"), lang("to")) {
            (Some(from), Some(to)) => format!(" ({from} → {to})"),
            _ => String::new(),
        };
        let translation = result["translation"].as_str().unwrap_or_default();
        notify(translation, &format!("Ekrandan çeviri{langs}"), Some(&text));
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    let options = match parse_args(args) {
        Ok(options) => options,
        Err(message) => {
            say(io::stderr(), &message);
            return 1;
        }
    };
    if options.help {
        say(io::stdout(), USAGE);
        return 0;
    }
    install_signal_handlers();
    let mut code = 0;
    if let Err(Fail::Message(message)) = execute(&options) {
        if !interrupted() {
            code = 1;
            report(&options, &message);
        }
    }
    match SIGNAL.load(Ordering::SeqCst) {
        0 => code,
        signal => 128 + signal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::TcpListener,
        sync::{Arc, Mutex},
    };

    const CHILD: &str = "TRANSLATE_OCR_TEST_ARGS";
    const MARK: &str = "<<ocr-cli>>\n";

    /// Alt süreç girişi: gerçek `run`ı ayrı süreçte, kendi ortamıyla çalıştırır.
    #[test]
    fn child_entry() {
        let Ok(args) = std::env::var(CHILD) else { return };
        let args: Vec<String> = serde_json::from_str(&args).unwrap();
        io::stdout().write_all(MARK.as_bytes()).unwrap();
        std::process::exit(run(&args));
    }

    struct Fixture {
        dir: tempfile::TempDir,
        port: u16,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for sub in ["bin", "tmp", "home/config", "xdg"] {
                fs::create_dir_all(dir.path().join(sub)).unwrap();
            }
            let f = Self { dir, port: 1 };
            f.settings(r#"{"ocr":{"enabled":true}}"#);
            f.tool("tesseract", r#"echo "tesseract $*" >> "$LOG"; [ "$1" = --version ] || printf 'Hel-\nlo   <wor\nld>\n\f'"#);
            f.tool("notify-send", r#"for a in "$@"; do printf '[%s]' "$a"; done >> "$LOG.notify""#);
            f
        }
        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }
        fn settings(&self, text: &str) {
            fs::write(self.path("home/config/plugins.json"), text).unwrap();
        }
        fn tool(&self, name: &str, body: &str) {
            let file = self.path("bin").join(name);
            fs::write(&file, format!("#!/bin/sh\nPATH=/usr/bin:/bin\n{body}\n")).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fn log(&self, name: &str) -> String {
            fs::read_to_string(self.path(name)).unwrap_or_default()
        }
        fn command(&self, args: &[&str], session: &str) -> Command {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "ocr_cli::tests::child_entry", "--nocapture", "--test-threads=1"])
                .env_clear()
                // Yalnız sahte araçlar: gerçek ekran yakalama/bildirim mümkün değil.
                .env("PATH", self.path("bin"))
                .env("HOME", self.path("home"))
                .env("TMPDIR", self.path("tmp"))
                .env("TRANSLATE_APP_HOME", self.path("home"))
                .env("TRANSLATE_APP_PORT", self.port.to_string())
                .env("XDG_CONFIG_HOME", self.path("xdg"))
                .env("XDG_SESSION_TYPE", session)
                .env("LOG", self.path("log"))
                .env(CHILD, serde_json::to_string(args).unwrap())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command
        }
        fn run(&self, args: &[&str], session: &str) -> (i32, String, String) {
            finish(self.command(args, session).spawn().unwrap())
        }
        fn temp_is_empty(&self) -> bool {
            fs::read_dir(self.path("tmp")).unwrap().next().is_none()
        }
    }

    fn finish(child: Child) -> (i32, String, String) {
        let out = child.wait_with_output().unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stdout = stdout.split_once(MARK).map_or("", |(_, rest)| rest).to_string();
        (out.status.code().unwrap_or(-1), stdout, String::from_utf8(out.stderr).unwrap())
    }

    /// Tek istek karşılayan sahte daemon.
    fn daemon(status: u16, body: &'static str) -> (u16, Arc<Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(String::new()));
        let record = seen.clone();
        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut raw = Vec::new();
            let mut chunk = [0; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                raw.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    head.to_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok())
                        .is_some_and(|len| body.len() >= len)
                });
                if n == 0 || complete {
                    *record.lock().unwrap() = text;
                    break;
                }
            }
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
        (port, seen)
    }

    const SPECTACLE: &str = r#"echo "spectacle $1 $2 $3 $4" >> "$LOG"
cat "$XDG_CONFIG_HOME/spectaclerc" > "$LOG.rc"
stat -c %a "${5%/*}" > "$LOG.mode"
readlink "$XDG_CONFIG_HOME/kdeglobals" > "$LOG.kde"
printf PNG > "$5""#;

    #[test]
    fn full_flow_with_spectacle_and_notification() {
        let mut f = Fixture::new();
        f.tool("spectacle", SPECTACLE);
        let (port, seen) = daemon(200, r#"{"translation":"Merhaba & <dünya>","from":"en","to":"tr","ms":2.0}"#);
        f.port = port;
        let (code, stdout, stderr) = f.run(&["--notify", "--from", "en", "--to=tr"], "wayland");
        assert_eq!((code, stderr.as_str()), (0, ""));
        assert_eq!(stdout, "{\"translation\":\"Merhaba & <dünya>\",\"from\":\"en\",\"to\":\"tr\",\"ms\":2}\n");
        let request = seen.lock().unwrap().clone();
        assert!(request.starts_with("POST /v1/translate HTTP/1.1\r\n"));
        assert!(request.ends_with(r#"{"text":"Hello <wor ld>","from":"en","to":"tr","source":"ocr"}"#), "{request}");
        let log = f.log("log");
        assert!(log.starts_with("tesseract --version\nspectacle -r -b -n -o\ntesseract /"), "{log}");
        assert!(log.ends_with("/region.png - -l eng+tur\n"), "{log}");
        assert_eq!(f.log("log.mode"), "700\n");
        assert_eq!(f.log("log.rc"), "[General]\nuseReleaseToCapture=true\nshowMagnifier=ShowMagnifierNever\nrememberSelectionRect=Never\n");
        assert_eq!(f.log("log.kde"), format!("{}\n", f.path("xdg/kdeglobals").display()));
        assert_eq!(
            f.log("log.notify"),
            "[--app-name=Translate][--icon=dev.berkay.translate_app][--][Ekrandan çeviri (en → tr)][Merhaba &amp; &lt;dünya&gt;\n\n<i>Hello &lt;wor ld&gt;</i>]"
        );
        assert!(f.temp_is_empty());
    }

    #[test]
    fn capture_then_recognize() {
        let f = Fixture::new();
        f.tool("spectacle", SPECTACLE);
        let (code, out, _) = f.run(&["--capture-only"], "wayland");
        let image: Value = serde_json::from_str(&out).unwrap();
        let name = image["image"].as_str().unwrap();
        assert!(code == 0 && !f.temp_is_empty() && !f.log("log").contains("-l eng"), "{out}");
        let text = f.run(&["--image", name, "--text-only"], "wayland");
        assert_eq!((text.0, text.1.as_str()), (0, "{\"text\":\"Hello <wor ld>\"}\n"));
        assert!(f.temp_is_empty());
        for bad in [name, "../x", "translate-ocr-../x", "/etc"] {
            assert!(f.run(&["--image", bad, "--text-only"], "wayland").2.contains("bulunamadı"), "{bad}");
        }
    }

    #[test]
    fn wayland_and_x11_fallbacks() {
        let mut f = Fixture::new();
        f.tool("slurp", "echo '12,34 200x80'");
        f.tool("grim", r#"echo "grim [$1] [$2]" >> "$LOG"; printf PNG > "$3""#);
        f.port = daemon(200, r#"{"translation":"x"}"#).0;
        assert_eq!(f.run(&[], "wayland").0, 0);
        assert!(f.log("log").contains("grim [-g] [12,34 200x80]\n"));

        f.tool("slurp", "echo 'selection cancelled' >&2; exit 1");
        assert_eq!(f.run(&[], "wayland").2, "Ekran bölgesi alınamadı (slurp). selection cancelled\n");
        f.tool("slurp", "exit 0");
        assert_eq!(f.run(&[], "wayland").2, "Ekran bölgesi seçilmedi.\n");

        assert!(f.run(&[], "x11").2.starts_with("X11 ekran görüntüsü aracı bulunamadı."));
        f.tool("import", r#"echo import >> "$LOG"; printf PNG > "$1""#);
        f.port = daemon(200, r#"{"translation":"x"}"#).0;
        assert_eq!(f.run(&[], "x11").0, 0);
        f.tool("maim", r#"echo "maim $1" >> "$LOG"; printf PNG > "$2""#);
        f.port = daemon(200, r#"{"translation":"x"}"#).0;
        assert_eq!(f.run(&[], "x11").0, 0);
        assert!(f.log("log").contains("maim -s\n"));
        assert!(f.temp_is_empty());
    }

    #[test]
    fn missing_tools_and_empty_results() {
        let f = Fixture::new();
        assert!(f.run(&[], "wayland").2.starts_with("Wayland ekran görüntüsü aracı bulunamadı."));
        f.tool("spectacle", "exit 0");
        f.tool("slurp", r#"echo slurp >> "$LOG""#);
        let (code, _, stderr) = f.run(&["--notify"], "wayland");
        assert_eq!((code, stderr.as_str()), (1, "Ekran görüntüsü oluşmadı. Bir bölge seçip tekrar deneyin.\n"));
        assert!(!f.log("log").contains("slurp"));
        assert!(f.log("log.notify").contains("[Ekrandan çeviri][Ekran görüntüsü oluşmadı."));

        f.tool("spectacle", SPECTACLE);
        f.tool("tesseract", "exit 0");
        assert_eq!(f.run(&[], "wayland").2, "Seçilen bölgede metin bulunamadı.\n");
        f.tool("tesseract", "echo ' dil yok ' >&2; exit 1");
        assert!(f.run(&[], "wayland").2.ends_with(&format!("{INSTALL_TESSERACT}\ndil yok\n")));
        fs::remove_file(f.path("bin/tesseract")).unwrap();
        assert_eq!(f.run(&[], "wayland").2, format!("Tesseract bulunamadı. {INSTALL_TESSERACT}\n"));
        assert!(f.temp_is_empty());
    }

    #[test]
    fn daemon_errors() {
        let mut f = Fixture::new();
        f.tool("spectacle", SPECTACLE);
        for (status, body, expected) in [
            (422, r#"{"error":{"message":"Paket yok"}}"#, "Paket yok"),
            (500, "{}", "Çeviri başarısız (HTTP 500)."),
            (502, "bozuk", "Çeviri daemon’u geçerli JSON döndürmedi (HTTP 502)."),
            (200, r#"{"translation":1}"#, "Daemon yanıtında çeviri metni eksik."),
        ] {
            f.port = daemon(status, body).0;
            assert_eq!(f.run(&[], "wayland"), (1, String::new(), format!("{expected}\n")));
        }
        f.port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let stderr = f.run(&[], "wayland").2;
        assert!(stderr.starts_with(&format!("Çeviri daemon’u çalışmıyor (127.0.0.1:{}).", f.port)), "{stderr}");
        assert!(f.temp_is_empty());
    }

    #[test]
    fn disabled_help_and_bad_arguments() {
        let f = Fixture::new();
        f.settings(r#"{"ocr":{"enabled":"true"}}"#);
        assert_eq!(f.run(&["--notify"], "wayland"), (0, String::new(), format!("{DISABLED}\n")));
        assert!(f.log("log.notify").ends_with("[Ekrandan çeviri][Ayarlardan OCR'ı açın.]"));
        assert_eq!(f.log("log"), "");
        assert_eq!(f.run(&["-h"], "wayland"), (0, format!("{USAGE}\n"), String::new()));
        let (code, _, stderr) = f.run(&["--yok"], "wayland");
        assert!(code == 1 && stderr.starts_with("Unknown option '--yok'."), "{stderr}");
        assert!(parse_args(&["x".into()]).is_err());
        assert!(parse_args(&["--from".into()]).is_err());
        assert!(parse_args(&["--from".into(), "--notify".into()]).is_err());
    }

    #[test]
    fn signals_kill_children_remove_temp_and_exit_128_plus_n() {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let f = Fixture::new();
            // TERM'i yok sayan araç da öldürülmeli.
            f.tool("spectacle", r#"trap '' TERM; echo $$ > "$LOG.part"; mv "$LOG.part" "$LOG.pid"; exec sleep 30"#);
            let child = f.command(&["--notify"], "wayland").spawn().unwrap();
            let end = Instant::now() + Duration::from_secs(10);
            while !f.path("log.pid").exists() {
                assert!(Instant::now() < end);
                thread::sleep(TICK);
            }
            let tool: libc::pid_t = f.log("log.pid").trim().parse().unwrap();
            // SAFETY: kendi başlattığımız, henüz toplanmamış alt süreç.
            unsafe { libc::kill(child.id() as libc::pid_t, signal) };
            assert_eq!(finish(child), (128 + signal, String::new(), String::new()));
            // SAFETY: 0 sinyali yalnız varlık denetimidir.
            assert_eq!(unsafe { libc::kill(tool, 0) }, -1);
            assert!(f.temp_is_empty());
            assert_eq!(f.log("log.notify"), "");
        }
    }

    #[test]
    fn silent_daemon_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let result = translate(u64::from(port), json!({}), Duration::from_millis(200));
        assert!(matches!(result, Err(Fail::Message(m)) if m.contains("30 saniye")));
    }

    #[test]
    fn settings_and_port() {
        let f = Fixture::new();
        let file = f.path("home/config/plugins.json");
        for text in ["null", "{}", r#"{"ocr":{"enabled":false}}"#] {
            f.settings(text);
            assert_eq!(read_settings(&file), Ok(None));
        }
        f.settings(r#"{"ocr":{"enabled":true,"languages":"tur+script/Latin"}}"#);
        assert_eq!(read_settings(&file), Ok(Some("tur+script/Latin".into())));
        for bad in [r#""eng+""#, "null", r#""../x""#] {
            f.settings(&format!(r#"{{"ocr":{{"enabled":true,"languages":{bad}}}}}"#));
            assert!(read_settings(&file).unwrap_err().contains("dil ayarı geçersiz"));
        }
        f.settings("{");
        assert!(read_settings(&file).unwrap_err().contains("geçerli JSON"));
        assert_eq!(read_settings(&f.path("yok")), Ok(None));

        let config = f.path("home/config/config.json");
        assert_eq!(daemon_port(None, &config), DEFAULT_PORT);
        fs::write(&config, r#"{"port":5000}"#).unwrap();
        assert_eq!(daemon_port(Some("x"), &config), 5000);
        assert_eq!(daemon_port(Some(" 6000 "), &config), 6000);
    }

    #[test]
    fn text_cleanup() {
        assert_eq!(clean_text("çevi- \r\n  ri ve görün\u{ad}\ntü"), "çeviri ve görüntü");
        assert_eq!(clean_text("a-\nb-\nc-\nd"), "abcd");
        assert_eq!(clean_text("bir-\niki\u{2010}\nüç-\n  dört"), "birikiüçdört");
        assert_eq!(clean_text("  İngilizce-Türkçe\tçeviri\n  örneği \u{c}"), "İngilizce-Türkçe çeviri örneği");
        assert_eq!(clean_text("başlık-\n\nyeni paragraf"), "başlık-\n\nyeni paragraf");
        assert_eq!(clean_text("1-\n2"), "1- 2");
        assert_eq!(clean_text(" \n\t "), "");
        assert_eq!(clean_text("Birinci satır\nikinci satır\n \n\nYeni  paragraf\n"), "Birinci satır ikinci satır\n\nYeni paragraf");
    }

    #[test]
    fn shorten_counts_utf16() {
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("ab cd", 4), "ab…");
        assert_eq!(shorten("a😀😀", 4), "a😀…");
    }
}
