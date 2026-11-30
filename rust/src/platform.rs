//! Eski Node karşılığı (git b324596): daemon/src/platform/{linux,run}.js (yalnız Linux)
use crate::{
    error::{AppError, Result},
    paths::Paths,
};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const RUN_TIMEOUT: Duration = Duration::from_millis(3000);
/// Yakalanan çıktı sınırı: panodaki dev veri (ör. görüntü) daemon belleğini şişirmesin.
const MAX_OUTPUT: usize = 4 << 20;
const SELECTION_TIMEOUT: Duration = Duration::from_millis(1500);

pub struct Output { pub code: Option<i32>, pub stdout: String, pub stderr: String }

/// Alt süreç ortamı; testler gerçek araçlara dokunmamak için PATH'i değiştirir.
#[derive(Default)]
struct Env {
    path: Option<OsString>,
    wayland: bool,
}

impl Env {
    fn current() -> Self {
        Self { path: None, wayland: std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) }
    }

    fn command(&self, cmd: &str, args: &[&str]) -> Command {
        let mut c = Command::new(cmd);
        c.args(args);
        if let Some(path) = &self.path {
            c.env("PATH", path);
        }
        c
    }
}

/// Komut yoksa Ok(None). Süre aşılırsa süreç öldürülür (code None).
pub fn run(cmd: &str, args: &[&str], timeout: Duration, input: Option<&str>) -> Result<Option<Output>> {
    exec(Env::default().command(cmd, args), timeout, input, true)
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fd, bu fonksiyon süresince açık olan bir boruya ait.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Bloklamayan borudan eldekini okur; EOF ya da hatada boruyu kapatır.
fn drain<R: Read>(pipe: &mut Option<R>, buf: &mut Vec<u8>) {
    let Some(p) = pipe else { return };
    let mut chunk = [0u8; 16 * 1024];
    // Sürekli yazan bir süreç zaman aşımı denetimini engellemesin diye tur sayısı sınırlı.
    for _ in 0..64 {
        match p.read(&mut chunk) {
            // Sınır aşılırsa okumaya devam et (süreç tıkanmasın), fazlasını at.
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n.min(MAX_OUTPUT.saturating_sub(buf.len()))]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            _ => {
                *pipe = None;
                return;
            }
        }
    }
}

/// stdin/stdout/stderr tek döngüde işlenir. `capture` kapalıysa çıktı /dev/null'a gider ve yalnız
/// doğrudan çocuk beklenir. Süre sınırı, boruyu açık tutan torun süreçler için de geçerlidir.
fn exec(mut command: Command, timeout: Duration, input: Option<&str>, capture: bool) -> Result<Option<Output>> {
    let out_stdio = || if capture { Stdio::piped() } else { Stdio::null() };
    command.stdin(Stdio::piped()).stdout(out_stdio()).stderr(out_stdio());
    let deadline = Instant::now() + timeout;
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let fds = [
        stdin.as_ref().map(AsRawFd::as_raw_fd),
        stdout.as_ref().map(AsRawFd::as_raw_fd),
        stderr.as_ref().map(AsRawFd::as_raw_fd),
    ];
    for fd in fds.into_iter().flatten() {
        if let Err(e) = set_nonblocking(fd) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
    }

    let mut pending = input.unwrap_or("").as_bytes();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut status = None;
    loop {
        if let Some(pipe) = &mut stdin {
            let done = loop {
                if pending.is_empty() {
                    break true;
                }
                match pipe.write(pending) {
                    Ok(0) => break true,
                    Ok(n) => pending = &pending[n..],
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break false,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break true, // alıcı stdin'i kapattı
                }
            };
            if done {
                stdin = None;
            }
        }
        // Çıkış durumu okumadan önce alınır: çıkmışsa yazdığı her şey bu turda boruda hazırdır.
        if status.is_none() {
            status = child.try_wait()?;
        }
        drain(&mut stdout, &mut out);
        drain(&mut stderr, &mut err);
        if status.is_some() && stdout.is_none() && stderr.is_none() {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            if status.is_none() {
                let _ = child.kill();
                status = Some(child.wait()?);
                drain(&mut stdout, &mut out);
                drain(&mut stderr, &mut err);
            }
            break;
        }
        let pollfd = |fd: Option<RawFd>, events| libc::pollfd { fd: fd.unwrap_or(-1), events, revents: 0 };
        let mut polled = [
            pollfd(stdin.as_ref().map(AsRawFd::as_raw_fd), libc::POLLOUT),
            pollfd(stdout.as_ref().map(AsRawFd::as_raw_fd), libc::POLLIN),
            pollfd(stderr.as_ref().map(AsRawFd::as_raw_fd), libc::POLLIN),
        ];
        // Çocuğun çıkışı poll'u uyandırmaz; bu yüzden bekleme kısa tutulur.
        let wait_ms = (deadline - now).as_millis().clamp(1, 5) as libc::c_int;
        // SAFETY: dizi geçerli ve uzunluğu doğru; -1 olan fd'ler yok sayılır.
        unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, wait_ms) };
    }
    let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
    Ok(Some(Output { code: status.and_then(|s| s.code()), stdout: text(out), stderr: text(err) }))
}

/// Ana iş parçacığının (görev yöneticisinde sürecin) adı; çekirdek 15 bayttan sonrasını atar.
pub fn set_process_name(name: &std::ffi::CStr) {
    // SAFETY: PR_SET_NAME yalnız verilen NUL sonlu dizgeyi okur.
    unsafe { libc::prctl(libc::PR_SET_NAME, name.as_ptr()) };
}

/// Pencere sürecini (popup, ana pencere) başlatır. Süreç açıldıktan sonra, beklemeden, kendi systemd
/// scope'una taşınır: KDE Sistem İzleyici uygulamayı scope adındaki kimlikle adı ve simgesiyle gösterir.
/// `systemd-run --scope` yerine D-Bus çağrısı: popup'ı geciktirmez, systemd yanıt vermese de pencere açılır.
pub fn spawn_window(cmd: &Path, args: &[String]) -> Result<u32> {
    let pid = spawn_detached(cmd, args)?;
    // busctl yoksa pencere olduğu yerde kalır.
    let _ = spawn_detached(Path::new("busctl"), &scope_args(pid));
    Ok(pid)
}

fn scope_args(pid: u32) -> Vec<String> {
    let nanos = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    let unit = format!("app-dev.berkay.translate_app-{pid}{:x}.scope", nanos as u32);
    let pid = pid.to_string();
    let call = [
        "--user", "--quiet", "--auto-start=no", "--timeout=5", "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager", "StartTransientUnit", "ssa(sv)a(sa(sv))", &unit, "fail",
        "4", "Description", "s", "Çeviri", "PIDs", "au", "1", &pid, "Slice", "s", "app.slice",
        "CollectMode", "s", "inactive-or-failed", "0",
    ];
    call.map(String::from).to_vec()
}

/// Arka planda, ebeveynden bağımsız bir süreç başlatır (popup gibi).
pub fn spawn_detached(cmd: &Path, args: &[String]) -> Result<u32> {
    let mut command = Command::new(cmd);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: setsid async-signal-safe'tir; fork sonrası başka bir iş yapılmaz.
    unsafe {
        command.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut child = command.spawn().map_err(|e| {
        let reason = match e.raw_os_error() {
            Some(libc::ENOENT) => "ENOENT".to_string(),
            Some(libc::EACCES) => "EACCES".to_string(),
            _ => e.to_string(),
        };
        AppError::new(500, "error", format!("spawn {} {reason}", cmd.display()))
    })?;
    let pid = child.id();
    // Uzun ömürlü süreçte zombi kalmasın; kısa ömürlü CLI çıkınca iş parçacığı da biter.
    let _ = thread::Builder::new().name("reaper".into()).stack_size(64 * 1024).spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// JavaScript'in `String.prototype.trim` davranışı.
pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
}

pub fn read_selection() -> Result<String> {
    selection_from(&Env::current())
}

/// Linux'ta fareyle seçilen metin PRIMARY seçimindedir; boşsa CLIPBOARD'a bakılır.
fn selection_from(env: &Env) -> Result<String> {
    let wayland: &[(&str, &[&str])] = &[("wl-paste", &["--primary", "--no-newline"]), ("wl-paste", &["--no-newline"])];
    let x11: &[(&str, &[&str])] = &[
        ("xclip", &["-o", "-selection", "primary"]),
        ("xsel", &["--primary", "--output"]),
        ("xclip", &["-o", "-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--output"]),
    ];
    let wayland = if env.wayland { wayland } else { &[] };
    let mut any_tool = false;
    for (cmd, args) in wayland.iter().chain(x11) {
        let Some(r) = exec(env.command(cmd, args), SELECTION_TIMEOUT, None, true)? else { continue };
        any_tool = true;
        let text = if r.code == Some(0) { js_trim(&r.stdout) } else { "" };
        if !text.is_empty() {
            return Ok(text.to_string());
        }
    }
    if !any_tool {
        return Err(AppError::new(
            500,
            "no_clipboard_tool",
            "Seçili metni okumak için wl-clipboard (Wayland) ya da xclip/xsel (X11) kurulu olmalı.",
        ));
    }
    Ok(String::new())
}

pub fn copy_to_clipboard(text: &str) -> bool {
    copy_with(&Env::default(), text)
}

fn copy_with(env: &Env, text: &str) -> bool {
    let tools: [(&str, &[&str]); 3] =
        [("wl-copy", &[]), ("xclip", &["-selection", "clipboard"]), ("xsel", &["--clipboard", "--input"])];
    // Bu araçlar arka plana çatallanır; çıktı borusu verilmez, yalnız doğrudan çocuk beklenir.
    tools.iter().any(|(cmd, args)| {
        matches!(exec(env.command(cmd, args), RUN_TIMEOUT, Some(text), false), Ok(Some(r)) if r.code == Some(0))
    })
}

pub fn notify(title: &str, body: &str) {
    if let Some(fallback) = notify_with(&Env::default(), title, body) {
        // Kapalı boru (`| head`) panik üretmesin.
        let _ = writeln!(io::stdout(), "{fallback}");
    }
}

/// İlk `max` UTF-16 birimi (JS `slice`); vekil çifti bölünmez.
fn truncate_utf16(s: &str, max: usize) -> &str {
    let mut units = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &s[..i];
        }
    }
    s
}

/// notify-send yoksa stdout'a yazılacak metni döndürür.
fn notify_with(env: &Env, title: &str, body: &str) -> Option<String> {
    let args = [
        "--app-name=Translate",
        "--icon=dev.berkay.translate_app",
        "--expire-time=8000",
        title,
        truncate_utf16(body, 1500),
    ];
    match exec(env.command("notify-send", &args), RUN_TIMEOUT, None, true) {
        Ok(None) => Some(format!("{title}\n{body}")),
        _ => None,
    }
}

pub fn popup_candidates(paths: &Paths) -> Vec<PathBuf> {
    candidates_for(paths, std::env::current_exe().ok().as_deref())
}

fn candidates_for(paths: &Paths, exe: Option<&Path>) -> Vec<PathBuf> {
    const BIN: &str = "translate_app";
    let exe_dir = exe.and_then(Path::parent);
    let mut list = vec![paths.app_dir.join(BIN)];
    if let Some(prefix) = exe_dir.and_then(Path::parent) {
        list.push(prefix.join("lib/translate/app").join(BIN));
    }
    list.push(Path::new("/usr/lib/translate/app").join(BIN));
    // Geliştirme: <depo>/rust/target/<profil>/translate-cli
    if let Some(repo) = exe_dir.and_then(|d| d.ancestors().nth(3)) {
        for profile in ["release", "debug"] {
            list.push(repo.join("app/build/linux/x64").join(profile).join("bundle").join(BIN));
        }
    }
    list.dedup();
    list
}

/// Testler için sahte betik. Dosyayı ayrı bir süreç yazar: test sürecinde yazma tanıtıcısı
/// açılmadığı için paralel testlerde "Text file busy" oluşmaz.
#[cfg(test)]
pub(crate) fn write_script(path: &Path, body: &str) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "/bin/cat > \"$1\" && /bin/chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(format!("#!/bin/sh\n{body}\n").as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fake_env(dir: &Path, wayland: bool) -> Env {
        Env { path: Some(dir.into()), wayland }
    }

    fn sh(script: &str, timeout_ms: u64, input: Option<&str>) -> Output {
        run("/bin/sh", &["-c", script], Duration::from_millis(timeout_ms), input).unwrap().unwrap()
    }

    #[test]
    fn run_collects_output_and_code() {
        let r = sh("cat; echo hata >&2; exit 4", 3000, Some("merhaba"));
        assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str()), (Some(4), "merhaba", "hata\n"));
    }

    #[test]
    fn run_missing_command_is_none() {
        assert!(run("translate-yok-boyle-komut", &[], RUN_TIMEOUT, None).unwrap().is_none());
    }

    #[test]
    fn run_large_pipes_do_not_deadlock() {
        let input = "a".repeat(2 * 1024 * 1024);
        let r = sh("head -c 1000000 /dev/zero >&2; cat", 10_000, Some(&input));
        assert_eq!((r.code, r.stdout.len(), r.stderr.len()), (Some(0), input.len(), 1_000_000));
    }

    #[test]
    fn run_ignored_stdin_is_not_an_error() {
        let input = "a".repeat(1024 * 1024);
        assert_eq!(sh("exit 0", 3000, Some(&input)).code, Some(0));
    }

    #[test]
    fn run_timeout_kills() {
        let start = Instant::now();
        let r = sh("echo once; exec sleep 5", 200, None);
        assert_eq!((r.code, r.stdout.as_str()), (None, "once\n"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn run_timeout_covers_grandchild_holding_pipe() {
        let start = Instant::now();
        let r = sh("sleep 3 & echo tamam", 200, None);
        assert_eq!((r.code, r.stdout.as_str()), (Some(0), "tamam\n"));
        assert!(start.elapsed() < Duration::from_secs(2));
        let start = Instant::now();
        assert_eq!(sh("sleep 3 & sleep 3", 200, None).code, None);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn selection_order_and_trim() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let l = log.display();
        write_script(&dir.path().join("wl-paste"), &format!("echo \"wl-paste $*\" >> '{l}'; exit 1"));
        write_script(
            &dir.path().join("xclip"),
            &format!("echo \"xclip $*\" >> '{l}'; [ \"$3\" = clipboard ] && printf '  pano metni \\n'; exit 0"),
        );
        assert_eq!(selection_from(&fake_env(dir.path(), true)).unwrap(), "pano metni");
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "wl-paste --primary --no-newline\nwl-paste --no-newline\nxclip -o -selection primary\nxclip -o -selection clipboard\n"
        );
        fs::remove_file(&log).unwrap();
        selection_from(&fake_env(dir.path(), false)).unwrap();
        assert!(!fs::read_to_string(&log).unwrap().contains("wl-paste"));
    }

    #[test]
    fn selection_without_tools_or_text() {
        let dir = tempfile::tempdir().unwrap();
        let env = fake_env(dir.path(), true);
        let e = selection_from(&env).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (500, "no_clipboard_tool"));
        write_script(&dir.path().join("xsel"), "exit 0");
        assert_eq!(selection_from(&env).unwrap(), "");
    }

    #[test]
    fn copy_does_not_hang_on_forking_tool() {
        let dir = tempfile::tempdir().unwrap();
        let env = fake_env(dir.path(), true);
        assert!(!copy_with(&env, "x"));
        let got = dir.path().join("got");
        write_script(&dir.path().join("wl-copy"), "exit 1");
        write_script(&dir.path().join("xclip"), &format!("/bin/cat > '{}'; /bin/sleep 3 & exit 0", got.display()));
        let start = Instant::now();
        assert!(copy_with(&env, "kopya"));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(fs::read_to_string(got).unwrap(), "kopya");
    }

    #[test]
    fn notify_args_and_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let env = fake_env(dir.path(), false);
        assert_eq!(notify_with(&env, "Başlık", "gövde").as_deref(), Some("Başlık\ngövde"));
        let got = dir.path().join("args");
        write_script(&dir.path().join("notify-send"), &format!("printf '%s\\n' \"$@\" > '{}'", got.display()));
        assert_eq!(notify_with(&env, "Başlık", &"ş".repeat(1600)), None);
        let expected = format!(
            "--app-name=Translate\n--icon=dev.berkay.translate_app\n--expire-time=8000\nBaşlık\n{}\n",
            "ş".repeat(1500)
        );
        assert_eq!(fs::read_to_string(got).unwrap(), expected);
        assert_eq!(truncate_utf16("a😀b", 2), "a");
    }

    #[test]
    fn detached_gets_own_session_and_is_reaped() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("bg");
        write_script(&script, "exec /bin/sleep 0.3");
        let pid = spawn_detached(&script, &[]).unwrap();
        // SAFETY: yalnız sorgu.
        assert_eq!(unsafe { libc::getsid(pid as libc::pid_t) }, pid as libc::pid_t);
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let start = Instant::now();
        while proc.exists() && start.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!proc.exists());
        let e = spawn_detached(Path::new("/yok/boyle"), &[]).unwrap_err();
        assert_eq!(e.message, "spawn /yok/boyle ENOENT");
    }

    #[test]
    fn popup_candidate_order() {
        let paths = Paths::from_dirs("/c".into(), "/d".into());
        let list = candidates_for(&paths, Some(Path::new("/repo/rust/target/debug/translate-cli")));
        let expected = [
            "/d/app/translate_app",
            "/repo/rust/target/lib/translate/app/translate_app",
            "/usr/lib/translate/app/translate_app",
            "/repo/app/build/linux/x64/release/bundle/translate_app",
            "/repo/app/build/linux/x64/debug/bundle/translate_app",
        ];
        assert_eq!(list, expected.map(PathBuf::from));
    }

    #[test]
    fn captured_output_is_bounded() {
        let out = run("sh", &["-c", "head -c 20000000 /dev/zero"], Duration::from_secs(10), None).unwrap().unwrap();
        assert_eq!((out.code, out.stdout.len()), (Some(0), MAX_OUTPUT));
    }
}
