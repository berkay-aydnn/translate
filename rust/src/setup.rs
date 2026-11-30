//! `translate-cli setup`: kullanıcıya özel kurulum (systemd kullanıcı servisi, kısayol, KWin kuralı).
//! Paket kullanıcı dizinine yazmadığı için bu adımlar ayrı bir komuttur. Her adım tekrar çalıştırılabilir.
//!
//! Dış komutlar yalnız `Ctx::path` içinde aranır; testler böylece gerçek araçlara hiç dokunmaz.
use crate::{
    error::{AppError, Result},
    paths::Paths,
    platform::{self, Output},
};
use serde_json::Value;
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const UNIT: &str = "translate.service";
const SYSTEM_UNIT: &str = "/usr/lib/systemd/user/translate.service";
/// setup'ın yazdığı servis dosyasının ilk satırı; `--remove` yalnız bunu taşıyan dosyayı siler.
const UNIT_MARKER: &str = "# translate-cli setup tarafından yazıldı";
const DESKTOP_MARKER: &str = "X-Translate-Setup=true";
const POPUP_ID: &str = "dev.berkay.translate-popup.desktop";
const APP_ID: &str = "dev.berkay.translate_app.desktop";
const ACTION: &str = "Seçimi Çevir";
const RULE: &str = "translate-popup";
/// Eski Node kurulumundan kenara alınan dosyaların eki.
const NODE_BACKUP: &str = "node-yedek";
/// Değiştirilmeden önce kopyalanan dosyaların eki.
const BACKUP: &str = "translate-yedek";
const GNOME_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const GNOME_KEY: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/translate/";
const KWIN_KEYS: [(&str, &str); 15] = [
    ("Description", "Çeviri Popup"),
    ("title", "Çeviri Popup"),
    ("titlematch", "1"),
    ("wmclass", "translate_app"),
    ("wmclassmatch", "2"),
    ("placement", "7"), // UnderMouse
    ("placementrule", "2"), // Force
    ("above", "true"),
    ("aboverule", "2"),
    ("skiptaskbar", "true"),
    ("skiptaskbarrule", "2"),
    ("skipswitcher", "true"),
    ("skipswitcherrule", "2"),
    ("noborder", "true"), // başlık çubuğu yok
    ("noborderrule", "2"),
];

const QUERY: Duration = Duration::from_secs(10);
const CHANGE: Duration = Duration::from_secs(20);

const USAGE: &str = "Kullanım:
  translate-cli setup [--shortcut Alt+Q] [--no-service] [--no-shortcut] [--dry-run]
  translate-cli setup --remove [--no-service] [--no-shortcut] [--dry-run]
";

#[derive(Debug, Clone, PartialEq)]
struct Options {
    shortcut: Shortcut,
    service: bool,
    keys: bool,
    dry_run: bool,
    remove: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Shortcut {
    text: String,
    /// Qt tuş kodu (değiştiriciler | tuş).
    qt: u32,
    /// GNOME biçimi, ör. `<Super><Alt>t`.
    gnome: String,
}

fn fail(message: impl Into<String>) -> AppError {
    AppError::new(500, "error", message)
}

fn parse_shortcut(text: &str) -> Result<Shortcut> {
    let invalid = || fail(format!("Geçersiz kısayol: {text} (ör. Alt+Q, Ctrl+Alt+Y, Meta+F2)"));
    let (mut qt, mut gnome, mut key) = (0u32, String::new(), None);
    for part in text.split('+') {
        let lower = part.to_lowercase();
        let modifier = match lower.as_str() {
            "meta" | "super" | "win" => Some((0x1000_0000, "<Super>")),
            "ctrl" | "control" => Some((0x0400_0000, "<Control>")),
            "alt" => Some((0x0800_0000, "<Alt>")),
            "shift" => Some((0x0200_0000, "<Shift>")),
            _ => None,
        };
        if let Some((bit, name)) = modifier {
            qt |= bit;
            gnome.push_str(name);
            continue;
        }
        if key.is_some() {
            return Err(invalid());
        }
        let function = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=12).contains(n));
        let mut chars = part.chars();
        key = Some(match (lower.as_str(), function, chars.next(), chars.next()) {
            ("space", ..) => (0x20, "space".to_string()),
            (_, Some(n), ..) => (0x0100_0030 + n - 1, format!("F{n}")),
            (_, None, Some(c), None) if c.is_ascii_graphic() => (u32::from(c.to_ascii_uppercase()), lower.clone()),
            _ => return Err(invalid()),
        });
    }
    let (code, name) = key.ok_or_else(invalid)?;
    gnome.push_str(&name);
    Ok(Shortcut { text: text.to_string(), qt: qt | code, gnome })
}

fn parse_options(args: &[&str]) -> Result<Options> {
    let mut shortcut = None;
    let mut o = Options { shortcut: parse_shortcut("Alt+Q")?, service: true, keys: true, dry_run: false, remove: false };
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--shortcut" => shortcut = Some(*it.next().ok_or_else(|| fail("--shortcut bir değer ister (ör. Alt+Q)"))?),
            "--no-service" => o.service = false,
            "--no-shortcut" => o.keys = false,
            "--dry-run" => o.dry_run = true,
            "--remove" => o.remove = true,
            other => match other.strip_prefix("--shortcut=") {
                Some(v) => shortcut = Some(v),
                None => return Err(fail(format!("Bilinmeyen seçenek: setup {other}\n{USAGE}"))),
            },
        }
    }
    if let Some(s) = shortcut {
        o.shortcut = parse_shortcut(s)?;
    }
    Ok(o)
}

/// Kurulumun dış dünyası.
pub(crate) struct Ctx<'a> {
    home: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    paths: Paths,
    path: OsString,
    desktop: String,
    wayland: bool,
    exe: PathBuf,
    /// `(APPIMAGE, APPDIR)`.
    appimage: Option<(PathBuf, PathBuf)>,
    system_unit: PathBuf,
    wait_step: Duration,
    daemon_running: &'a dyn Fn() -> bool,
    stop_daemon: &'a dyn Fn(),
}

impl<'a> Ctx<'a> {
    pub(crate) fn from_process(
        paths: Paths,
        daemon_running: &'a dyn Fn() -> bool,
        stop_daemon: &'a dyn Fn(),
    ) -> Result<Self> {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = var("HOME").map(PathBuf::from).filter(|p| p.is_absolute()).ok_or_else(|| fail("HOME ayarlı değil"))?;
        // XDG: göreli yollar yok sayılır.
        let xdg = |name: &str, default: &str| {
            var(name).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(default))
        };
        Ok(Self {
            config_home: xdg("XDG_CONFIG_HOME", ".config"),
            data_home: xdg("XDG_DATA_HOME", ".local/share"),
            paths,
            path: var("PATH").unwrap_or_default(),
            desktop: var("XDG_CURRENT_DESKTOP").map(|v| v.to_string_lossy().into_owned()).unwrap_or_default(),
            wayland: var("WAYLAND_DISPLAY").is_some(),
            exe: std::env::current_exe()?,
            appimage: var("APPIMAGE").zip(var("APPDIR")).map(|(i, d)| (i.into(), d.into())),
            system_unit: SYSTEM_UNIT.into(),
            wait_step: Duration::from_millis(200),
            daemon_running,
            stop_daemon,
            home,
        })
    }
}

pub(crate) fn run(args: &[&str], ctx: Ctx<'_>, out: &mut dyn Write) -> Result<i32> {
    if args.iter().any(|a| matches!(*a, "-h" | "--help")) {
        let _ = out.write_all(USAGE.as_bytes());
        return Ok(0);
    }
    let options = parse_options(args)?;
    let mut setup = Setup { ctx, options, out };
    if setup.options.remove {
        setup.remove_all()?;
    } else {
        setup.install()?;
    }
    Ok(0)
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// `<yol>.<ek>`, `<yol>.<ek>.2`, …
fn backup_path(path: &Path, suffix: &str, n: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    if n > 1 {
        name.push(format!(".{n}"));
    }
    name.into()
}

/// (en yeni yedek, sıradaki boş ad)
fn backups(path: &Path, suffix: &str) -> (Option<PathBuf>, PathBuf) {
    let (mut latest, mut n) = (None, 1);
    loop {
        let candidate = backup_path(path, suffix, n);
        if !exists(&candidate) {
            return (latest, candidate);
        }
        latest = Some(candidate);
        n += 1;
    }
}

fn read(path: &Path) -> String {
    fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

fn exec_start(unit: &str) -> Option<&str> {
    unit.lines().find_map(|l| l.trim().strip_prefix("ExecStart=")).map(str::trim)
}

fn is_node_unit(path: &Path) -> bool {
    exec_start(&read(path)).is_some_and(|cmd| cmd.contains("translate-cli.js"))
}

/// Eski kurulumun `~/.local/bin/translate-cli` dosyası: Node betiğini çalıştıran kabuk sarmalayıcısı ya da bağlantı.
fn is_node_cli(path: &Path) -> bool {
    if let Ok(target) = fs::read_link(path) {
        return target.extension() == Some(OsStr::new("js"));
    }
    let small = path.metadata().is_ok_and(|m| m.is_file() && m.len() < 64 * 1024);
    small && {
        let text = read(path);
        text.starts_with("#!") && text.contains("translate-cli.js")
    }
}

/// Satır sonu içeren yol birim ya da .desktop dosyasına satır ekleyebilir.
fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| fail(format!("Yol servis/kısayol dosyasına yazılamıyor: {}", path.display())))
}

fn plain(s: &str) -> bool {
    s.chars().all(|c| c.is_alphanumeric() || "/._-+@:,".contains(c))
}

fn systemd_quote(path: &Path) -> Result<String> {
    let s = path_text(path)?;
    if s.contains('$') {
        return Err(fail(format!("Servis dosyasında '$' içeren yol kullanılamaz: {s}")));
    }
    let escaped = s.replace('%', "%%");
    Ok(if plain(&escaped.replace('%', "")) {
        escaped
    } else {
        format!("\"{}\"", escaped.replace('\\', "\\\\").replace('"', "\\\""))
    })
}

/// .desktop `Exec` alanındaki program yolu (önce Exec tırnaklaması, sonra dize kaçışı).
fn desktop_quote(path: &Path) -> Result<String> {
    let s = path_text(path)?.replace('%', "%%");
    if plain(&s.replace('%', "")) {
        return Ok(s);
    }
    let mut quoted = String::from("\"");
    for c in s.chars() {
        if "\"`$\\".contains(c) {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    Ok(quoted.replace('\\', "\\\\"))
}

fn shell_quote(path: &Path) -> Result<String> {
    let s = path_text(path)?;
    Ok(if plain(s) { s.to_string() } else { format!("'{}'", s.replace('\'', "'\\''")) })
}

/// `gsettings get` çıktısındaki dize tırnaklarını soyar.
fn unquote(s: &str) -> &str {
    let s = s.trim();
    ['\'', '"'].iter().find_map(|&q| s.strip_prefix(q)?.strip_suffix(q)).unwrap_or(s)
}

/// GVariant dize listesi (`@as []`, `['a', 'b']`).
fn gnome_list(s: &str) -> Vec<&str> {
    let s = s.trim().trim_start_matches("@as").trim();
    let s = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(s);
    s.split(',').map(unquote).filter(|s| !s.is_empty()).collect()
}

fn gnome_value(list: &[&str]) -> String {
    format!("[{}]", list.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", "))
}

struct Setup<'a, 'o> {
    ctx: Ctx<'a>,
    options: Options,
    out: &'o mut dyn Write,
}

impl Setup<'_, '_> {
    fn emit(&mut self, text: &str) {
        let _ = writeln!(self.out, "{text}");
    }

    fn say(&mut self, text: &str) {
        self.emit(&format!("==> {text}"));
    }

    fn warn(&mut self, text: &str) {
        self.emit(&format!("[!] {text}"));
    }

    /// Dry-run ise yapılacak işi yazar ve `true` döner.
    fn skip(&mut self, what: &str) -> bool {
        if self.options.dry_run {
            self.emit(&format!("[dry-run] {what}"));
        }
        self.options.dry_run
    }

    // ── komutlar ──

    fn tool(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(&self.ctx.path)
            .filter(|d| d.is_absolute())
            .map(|d| d.join(name))
            .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
    }

    /// Salt okunur ya da başarısızlığı önemsiz çağrı. Araç yoksa `None`.
    fn call(&self, name: &str, args: &[&str], timeout: Duration) -> Option<Output> {
        let tool = self.tool(name)?;
        platform::run(tool.to_str()?, args, timeout, None).ok().flatten()
    }

    fn ok(&self, name: &str, args: &[&str]) -> bool {
        self.call(name, args, QUERY).is_some_and(|o| o.code == Some(0))
    }

    fn output(&self, name: &str, args: &[&str]) -> Result<String> {
        match self.call(name, args, QUERY) {
            Some(o) if o.code == Some(0) => Ok(o.stdout.trim_end_matches('\n').to_string()),
            _ => Err(fail(format!("Komut başarısız: {name} {}", args.join(" ")))),
        }
    }

    /// Durum değiştiren çağrı; dry-run'da çalışmaz.
    fn change(&mut self, name: &str, args: &[&str]) -> Result<()> {
        let line = format!("{name} {}", args.join(" "));
        if self.skip(&line) {
            return Ok(());
        }
        match self.call(name, args, CHANGE) {
            Some(o) if o.code == Some(0) => Ok(()),
            Some(o) if o.code.is_none() => Err(fail(format!("Komut zaman aşımına uğradı: {line}"))),
            Some(o) => Err(fail(format!("Komut başarısız: {line} {}", o.stderr.trim()))),
            None => Err(fail(format!("Komut bulunamadı: {name}"))),
        }
    }

    /// Başarısızlığı yalnız uyarı olan değişiklik (kaldırma adımları).
    fn try_change(&mut self, name: &str, args: &[&str]) {
        if let Err(e) = self.change(name, args) {
            self.warn(&e.message);
        }
    }

    // ── dosyalar ──

    fn mkdir(&self, file: &Path) -> Result<()> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// İçerik aynıysa dokunmaz; değiştiyse (ya da dry-run'da değişecekse) `true`.
    fn write(&mut self, file: &Path, content: &str) -> Result<bool> {
        if fs::read(file).is_ok_and(|old| old == content.as_bytes()) {
            return Ok(false);
        }
        if !self.skip(&format!("yazılacak: {}", file.display())) {
            self.mkdir(file)?;
            let tmp = backup_path(file, "tmp", 1);
            fs::write(&tmp, content)?;
            fs::rename(&tmp, file)?;
        }
        Ok(true)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        if !self.skip(&format!("taşınacak: {} → {}", from.display(), to.display())) {
            fs::rename(from, to)?;
            self.say(&format!("Taşındı: {} → {}", from.display(), to.display()));
        }
        Ok(())
    }

    fn delete(&mut self, file: &Path) -> Result<()> {
        if exists(file) && !self.skip(&format!("silinecek: {}", file.display())) {
            fs::remove_file(file)?;
            self.say(&format!("Silindi: {}", file.display()));
        }
        Ok(())
    }

    /// Değiştirilecek dosyanın kopyasını alır; son yedek zaten aynıysa yenisini açmaz.
    fn back_up(&mut self, file: &Path) -> Result<()> {
        let Ok(content) = fs::read(file) else { return Ok(()) };
        let (latest, next) = backups(file, BACKUP);
        if latest.is_some_and(|p| fs::read(p).is_ok_and(|old| old == content)) {
            return Ok(());
        }
        if !self.skip(&format!("yedeklenecek: {} → {}", file.display(), next.display())) {
            fs::copy(file, &next)?;
            self.say(&format!("Yedek: {}", next.display()));
        }
        Ok(())
    }

    fn set_aside(&mut self, file: &Path) -> Result<()> {
        let to = backups(file, NODE_BACKUP).1;
        self.rename(file, &to)
    }

    // ── yollar ──

    fn user_unit(&self) -> PathBuf {
        self.ctx.config_home.join("systemd/user").join(UNIT)
    }

    fn local_cli(&self) -> PathBuf {
        self.ctx.home.join(".local/bin/translate-cli")
    }

    fn desktop_file(&self, id: &str) -> PathBuf {
        self.ctx.data_home.join("applications").join(id)
    }

    fn appimage(&self) -> Option<&Path> {
        // APPIMAGE başka bir AppImage'dan (ör. uçbirim) miras kalmış olabilir: exe onun bağlama dizininde olmalı.
        let (image, dir) = self.ctx.appimage.as_ref()?;
        self.ctx.exe.starts_with(dir).then_some(image.as_path())
    }

    /// Servisin ve kısayolun çalıştıracağı kalıcı yol.
    fn cli_path(&self) -> PathBuf {
        self.appimage().unwrap_or(&self.ctx.exe).to_path_buf()
    }

    fn packaged(&self) -> bool {
        self.appimage().is_none()
            && exec_start(&read(&self.ctx.system_unit))
                .and_then(|cmd| cmd.split_whitespace().next())
                .is_some_and(|program| Path::new(program) == self.ctx.exe)
    }

    // ── kurulum ──

    fn install(&mut self) -> Result<()> {
        let cli = self.cli_path();
        path_text(&cli)?;
        self.requirements();
        let packaged = self.packaged();
        self.migrate_node(packaged)?;
        if self.options.service {
            self.install_service(&cli, packaged)?;
        } else if is_node_unit(&self.user_unit()) {
            self.warn("--no-service: eski Node servisi yerinde duruyor ve yeni sürümü gölgeliyor.");
        }
        self.install_launcher(&cli, packaged)?;
        if self.options.keys {
            self.install_shortcut(&cli)?;
        }
        if self.options.dry_run {
            self.say("Dry-run: hiçbir şey değiştirilmedi.");
            return Ok(());
        }
        self.say("Kurulum tamam.");
        if self.options.keys {
            self.emit(&format!("   Kısayol: {}  →  bir metin seçip basın", self.options.shortcut.text));
        }
        self.emit("   Durum:   translate-cli status   ·   Günlük: journalctl --user -u translate -f");
        if !self.has_packs() {
            self.warn("Çevrimdışı paket kurulu değil: translate-cli packs install en-tr tr-en ya da uygulamayı açın");
        }
        Ok(())
    }

    fn requirements(&mut self) {
        if self.ctx.wayland {
            if self.tool("wl-paste").is_none() {
                self.warn("wl-clipboard kurulu değil (Fedora: sudo dnf install wl-clipboard)");
            }
        } else if self.tool("xclip").is_none() && self.tool("xsel").is_none() {
            self.warn("xclip/xsel kurulu değil (Fedora: sudo dnf install xclip)");
        }
        if self.tool("notify-send").is_none() {
            self.warn("notify-send yok (libnotify); arayüz yoksa bildirim gösterilemez.");
        }
    }

    fn has_packs(&self) -> bool {
        let recorded = serde_json::from_str::<Value>(&read(&self.ctx.paths.packs_file))
            .ok()
            .and_then(|v| v.get("packs")?.as_array().map(|a| !a.is_empty()))
            .unwrap_or(false);
        recorded
            || fs::read_dir(&self.ctx.paths.packs_dir)
                .is_ok_and(|dir| dir.flatten().any(|e| e.path().join("pack.json").is_file()))
    }

    /// Eski Node kurulumunun yeni sürümü gölgeleyen dosyalarını silmeden kenara alır.
    /// Servis dosyası `install_service` içinde taşınır.
    fn migrate_node(&mut self, packaged: bool) -> Result<()> {
        let cli = self.local_cli();
        let node_cli = is_node_cli(&cli);
        if !node_cli && !is_node_unit(&self.user_unit()) {
            if packaged && exists(&cli) {
                self.warn(&format!("{} PATH'te paketteki /usr/bin/translate-cli'dan önce gelebilir.", cli.display()));
            }
            return Ok(());
        }
        self.say("Eski Node kurulumu bulundu; dosyaları silinmeden .node-yedek adıyla taşınıyor");
        if node_cli {
            self.set_aside(&cli)?;
        }
        // Eski kurulumun başlatıcıları taşınan CLI'ı çağırır.
        let old_cli = cli.to_string_lossy().into_owned();
        for id in [POPUP_ID, APP_ID] {
            let file = self.desktop_file(id);
            let text = read(&file);
            if text.contains(&old_cli) && !text.contains(DESKTOP_MARKER) {
                self.set_aside(&file)?;
            }
        }
        // Kullanıcı dizinindeki eski arayüz, paketteki ya da AppImage içindeki arayüzden önce gelir.
        if (packaged || self.appimage().is_some()) && self.ctx.paths.app_dir.join("translate_app").is_file() {
            self.set_aside(&self.ctx.paths.app_dir.clone())?;
        }
        Ok(())
    }

    fn install_service(&mut self, cli: &Path, packaged: bool) -> Result<()> {
        if self.tool("systemctl").is_none() {
            return Err(fail("systemctl bulunamadı. systemd kullanmıyorsanız: translate-cli setup --no-service"));
        }
        self.say("systemd kullanıcı servisi kuruluyor");
        let unit = self.user_unit();
        let current = read(&unit);
        let ours = current.starts_with(UNIT_MARKER);
        let mut changed = false;
        if is_node_unit(&unit) {
            self.set_aside(&unit)?;
            changed = true;
        }
        let expected = if packaged {
            if !current.is_empty() && !ours && !changed {
                self.warn(&format!("{} paketteki servisi gölgeliyor; elle yazılmış olduğu için dokunulmadı.", unit.display()));
                unit.clone()
            } else {
                if ours {
                    self.delete(&unit)?;
                    changed = true;
                }
                self.ctx.system_unit.clone()
            }
        } else {
            let content = format!(
                "{UNIT_MARKER}\n[Unit]\nDescription=Çeviri daemon'u (çevrimiçi/çevrimdışı)\n\
                 Documentation=https://github.com/berkay-aydnn/translate\n\
                 After=graphical-session.target\nPartOf=graphical-session.target\n\n\
                 [Service]\nExecStart={} daemon\nRestart=on-failure\nRestartSec=2\nNice=5\n\n\
                 [Install]\nWantedBy=graphical-session.target\n",
                systemd_quote(cli)?
            );
            if !current.is_empty() && !ours && current != content && !changed {
                self.back_up(&unit)?;
            }
            changed |= self.write(&unit, &content)?;
            unit.clone()
        };
        // `daemon-reload` sonrasında kullanıcı iş kuyruğunun takılabildiği görüldü: yalnız gerekiyorsa çalışır,
        // tüm çağrılar zaman aşımlıdır, yeniden başlatma engellemesizdir.
        let loaded = self.call("systemctl", &["--user", "show", "--property=FragmentPath", "--value", UNIT], QUERY);
        let stale = loaded.is_none_or(|o| Path::new(o.stdout.trim()) != expected);
        if changed || stale {
            self.change("systemctl", &["--user", "daemon-reload"])?;
        }
        if !self.ok("systemctl", &["--user", "is-active", "--quiet", UNIT]) && !self.options.dry_run {
            (self.ctx.stop_daemon)(); // systemd dışında (CLI'ın) başlattığı daemon varsa
        }
        if changed {
            // Eski dosyayı gösteren etkinleştirme bağlantıları da yenilenir.
            self.change("systemctl", &["--user", "reenable", UNIT])?;
        } else if !self.ok("systemctl", &["--user", "is-enabled", "--quiet", UNIT]) {
            self.change("systemctl", &["--user", "enable", UNIT])?;
        }
        self.change("systemctl", &["--user", "restart", "--no-block", UNIT])?;
        if self.options.dry_run {
            return Ok(());
        }
        let active = |s: &Self| s.ok("systemctl", &["--user", "is-active", "--quiet", UNIT]);
        for _ in 0..75 {
            if active(self) && (self.ctx.daemon_running)() {
                break;
            }
            thread::sleep(self.ctx.wait_step);
        }
        let jobs = self.call("systemctl", &["--user", "list-jobs", "--no-legend"], QUERY);
        if jobs.is_some_and(|o| o.stdout.contains(UNIT)) {
            self.warn("systemd kullanıcı iş kuyruğu ilerlemiyor (servis başlatma işi bekliyor).");
            self.warn("Çözmek için: systemctl --user daemon-reexec  (çalışan uygulamaları kapatmaz)");
        } else if !active(self) {
            return Err(fail("Daemon başlamadı: journalctl --user -u translate -n 50"));
        }
        Ok(())
    }

    /// Paket kendi uygulama menüsü girdisini getirir; diğer kurulumlarda arayüz varsa burada yazılır.
    fn install_launcher(&mut self, cli: &Path, packaged: bool) -> Result<()> {
        if packaged {
            return Ok(());
        }
        if self.appimage().is_none() && !self.ctx.paths.app_dir.join("translate_app").is_file() {
            self.warn("Flutter arayüzü kurulu değil. Popup yerine bildirim kullanılacak.");
            return Ok(());
        }
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Çeviri\nComment=Çeviri ayarları, dil paketleri ve geçmiş\n\
             Exec={} open\nIcon=accessories-dictionary\nCategories=Utility;Office;\n\
             StartupWMClass=dev.berkay.translate_app\n{DESKTOP_MARKER}\n",
            desktop_quote(cli)?
        );
        self.write(&self.desktop_file(APP_ID), &content)?;
        Ok(())
    }

    fn install_shortcut(&mut self, cli: &Path) -> Result<()> {
        let popup = format!(
            "[Desktop Entry]\nType=Application\nName={ACTION}\nComment=Seçili metni çevirip popup gösterir\n\
             Exec={} popup\nIcon=accessories-dictionary\nNoDisplay=true\nStartupNotify=false\n\
             X-KDE-GlobalAccel-CommandShortcut=true\n{DESKTOP_MARKER}\n",
            desktop_quote(cli)?
        );
        self.write(&self.desktop_file(POPUP_ID), &popup)?;
        if self.ctx.desktop.contains("KDE") && self.tool("kwriteconfig6").is_some() {
            self.kde_shortcut()?;
            self.kwin_rule()
        } else if self.ctx.desktop.contains("GNOME") && self.tool("gsettings").is_some() {
            self.gnome_shortcut(cli)
        } else {
            let command = format!("{} popup", shell_quote(cli)?);
            self.warn(&format!("Masaüstü tanınmadı. Kısayolu elle ekleyin; komut: {command}"));
            Ok(())
        }
    }

    fn kglobalaccel(&self, method: &[&str]) -> Option<Output> {
        let mut args = vec!["--user", "call", "org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel"];
        args.extend_from_slice(method);
        self.call("busctl", &args, QUERY)
    }

    fn kde_shortcut(&mut self) -> Result<()> {
        let shortcut = self.options.shortcut.clone();
        self.say(&format!("KDE kısayolu atanıyor: {}", shortcut.text));
        // kglobalaccel, .desktop servisini KService önbelleğinde görmeden kısayolu kabul etmez.
        if !self.skip("kbuildsycoca6") {
            self.call("kbuildsycoca6", &[], CHANGE);
        }
        let rc = self.ctx.config_home.join("kglobalshortcutsrc");
        // Kaydımız zaten içindeyse dosya özgün hâlinde değildir.
        if !read(&rc).contains(POPUP_ID) {
            self.back_up(&rc)?;
        }
        if self.skip(&format!("kglobalaccel: {POPUP_ID} → {}", shortcut.text)) {
            return Ok(());
        }
        let code = shortcut.qt.to_string();
        let done = |o: Option<Output>| o.filter(|o| o.code == Some(0));
        let registered = done(self.kglobalaccel(&["doRegister", "as", "4", POPUP_ID, "_launch", ACTION, ACTION])).is_some()
            && done(self.kglobalaccel(&[
                "setShortcutKeys", "asa(ai)u", "4", POPUP_ID, "_launch", ACTION, ACTION, "1", "1", &code, "2",
            ]))
            .is_some_and(|o| format!(" {} ", o.stdout.trim()).contains(&format!(" {code} ")));
        if !registered {
            let args = ["--file", "kglobalshortcutsrc", "--group", "services", "--group", POPUP_ID, "--key", "_launch"];
            let mut args = args.to_vec();
            args.push(&shortcut.text);
            self.change("kwriteconfig6", &args)?;
            self.warn("Kısayol hemen etkinleşmedi (başka bir eylem kullanıyor olabilir). Oturumu yeniden açın ya da");
            self.warn("Sistem Ayarları → Klavye → Kısayollar → 'Seçimi Çevir' altından atayın.");
        }
        Ok(())
    }

    fn kwin_read(&self, group: &str, key: &str) -> Result<String> {
        self.output("kreadconfig6", &["--file", "kwinrulesrc", "--group", group, "--key", key])
    }

    fn kwin_reconfigure(&mut self) {
        if self.tool("dbus-send").is_some() {
            self.try_change(
                "dbus-send",
                &["--session", "--type=method_call", "--dest=org.kde.KWin", "/KWin", "org.kde.KWin.reconfigure"],
            );
        }
    }

    fn kwin_rule(&mut self) -> Result<()> {
        self.say("KWin kuralı ekleniyor (popup imlecin altında, her zaman üstte)");
        let mut writes: Vec<(&str, &str, String)> = Vec::new();
        for (key, value) in KWIN_KEYS {
            if self.kwin_read(RULE, key)? != value {
                writes.push((RULE, key, value.to_string()));
            }
        }
        // Plasma 6.x yeni biçim: [General] Order=a,b  ·  eski biçim: rules=a,b + count=N
        let order = self.kwin_read("General", "Order")?;
        let rules = self.kwin_read("General", "rules")?;
        let listed = |list: &str| list.split(',').any(|r| r == RULE);
        if !order.is_empty() || rules.is_empty() {
            if !listed(&order) {
                let sep = if order.is_empty() { "" } else { "," };
                writes.push(("General", "Order", format!("{order}{sep}{RULE}")));
            }
        } else if !listed(&rules) {
            let rules = format!("{rules},{RULE}");
            let count = rules.split(',').count().to_string();
            writes.push(("General", "rules", rules));
            writes.push(("General", "count", count));
        }
        if !writes.is_empty() {
            self.back_up(&self.ctx.config_home.join("kwinrulesrc"))?;
        }
        for (group, key, value) in writes {
            self.change("kwriteconfig6", &["--file", "kwinrulesrc", "--group", group, "--key", key, &value])?;
        }
        self.kwin_reconfigure();
        Ok(())
    }

    fn gnome_shortcut(&mut self, cli: &Path) -> Result<()> {
        let binding = self.options.shortcut.gnome.clone();
        self.say(&format!("GNOME kısayolu atanıyor: {binding}"));
        let list_text = self.output("gsettings", &["get", GNOME_SCHEMA, "custom-keybindings"])?;
        let mut list = gnome_list(&list_text);
        let schema = format!("{GNOME_SCHEMA}.custom-keybinding:{GNOME_KEY}");
        let command = format!("{} popup", shell_quote(cli)?);
        let mut writes: Vec<(&str, &str, String)> = Vec::new();
        let mut previous = format!("custom-keybindings={list_text}\n");
        if !list.contains(&GNOME_KEY) {
            list.push(GNOME_KEY);
            writes.push((GNOME_SCHEMA, "custom-keybindings", gnome_value(&list)));
        }
        for (key, value) in [("name", "Seçimi çevir"), ("command", command.as_str()), ("binding", binding.as_str())] {
            let old = self.output("gsettings", &["get", &schema, key])?;
            previous.push_str(&format!("{key}={old}\n"));
            if unquote(&old) != value {
                writes.push((&schema, key, value.to_string()));
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        // dconf veritabanı ikili olduğu için değiştirilen değerler metin olarak saklanır.
        let file = self.ctx.paths.config_dir.join("gnome-kisayol");
        let next = backups(&file, BACKUP).1;
        self.write(&next, &previous)?;
        for (schema, key, value) in writes {
            self.change("gsettings", &["set", schema, key, &value])?;
        }
        Ok(())
    }

    // ── kaldırma ──

    /// Kenara alınmış en yeni Node dosyasını geri koyar.
    fn restore(&mut self, file: &Path) -> Result<bool> {
        let Some(backup) = backups(file, NODE_BACKUP).0 else { return Ok(false) };
        if exists(file) {
            self.warn(&format!("{} dolu; {} geri konmadı.", file.display(), backup.display()));
            return Ok(false);
        }
        self.rename(&backup, file)?;
        Ok(true)
    }

    fn remove_all(&mut self) -> Result<()> {
        let unit = self.user_unit();
        let cli = self.local_cli();
        // Node kurulumu zaten yerindeyse (ikinci çalıştırma) ona dokunulmaz.
        if self.options.service && !is_node_unit(&unit) {
            self.remove_service(&unit)?;
        }

        // `install-linux.sh` bağlantısı Node sarmalayıcısının yerini tutuyor olabilir.
        let own_link = fs::read_link(&cli).is_ok_and(|t| t.starts_with(self.ctx.home.join(".local/lib/translate")));
        if backups(&cli, NODE_BACKUP).0.is_some() {
            if own_link {
                self.delete(&cli)?;
            }
            if !self.options.dry_run || !own_link {
                self.restore(&cli)?;
            }
        }
        for id in [POPUP_ID, APP_ID] {
            let file = self.desktop_file(id);
            if id == POPUP_ID && !self.options.keys {
                continue;
            }
            let ours = read(&file).contains(DESKTOP_MARKER);
            let has_backup = backups(&file, NODE_BACKUP).0.is_some();
            if ours {
                self.delete(&file)?;
            }
            if has_backup && !(ours && self.options.dry_run) {
                self.restore(&file)?;
            }
        }
        let app = self.ctx.paths.app_dir.clone();
        if backups(&app, NODE_BACKUP).0.is_some() {
            self.restore(&app)?;
        }

        let node_back = is_node_unit(&unit)
            || is_node_cli(&cli)
            || (self.options.dry_run
                && [&unit, &cli].iter().any(|f| backups(f, NODE_BACKUP).0.is_some()));
        if self.options.keys {
            if node_back {
                self.say("Eski Node kurulumu geri kondu; kısayol ve KWin kuralı onun için korunuyor.");
            } else {
                self.remove_shortcut()?;
            }
        }
        if self.options.dry_run {
            self.say("Dry-run: hiçbir şey değiştirilmedi.");
        } else {
            self.say("Kullanıcı kurulumu kaldırıldı. Ayarlar, dil paketleri ve geçmiş korundu.");
        }
        Ok(())
    }

    fn remove_service(&mut self, unit: &Path) -> Result<()> {
        let systemd = self.tool("systemctl").is_some();
        if !systemd {
            self.warn("systemctl bulunamadı; servis durdurulamadı.");
        } else if self.ok("systemctl", &["--user", "is-enabled", "--quiet", UNIT])
            || self.ok("systemctl", &["--user", "is-active", "--quiet", UNIT])
        {
            self.try_change("systemctl", &["--user", "--no-block", "disable", "--now", UNIT]);
        }
        let mut changed = false;
        if read(unit).starts_with(UNIT_MARKER) {
            self.delete(unit)?;
            changed = true;
        } else if exists(unit) {
            self.warn(&format!("{} setup tarafından yazılmamış; silinmedi.", unit.display()));
        }
        let mut restored = false;
        if backups(unit, NODE_BACKUP).0.is_some() {
            if changed && self.options.dry_run {
                restored = true;
                self.skip(&format!("geri konacak: {}", unit.display()));
            } else {
                restored = self.restore(unit)?;
            }
        }
        if systemd && (changed || restored) {
            self.try_change("systemctl", &["--user", "daemon-reload"]);
            if restored {
                self.try_change("systemctl", &["--user", "reenable", UNIT]);
                self.try_change("systemctl", &["--user", "restart", "--no-block", UNIT]);
            }
        }
        Ok(())
    }

    fn remove_shortcut(&mut self) -> Result<()> {
        if self.tool("kwriteconfig6").is_some() && self.tool("kreadconfig6").is_some() {
            let shortcuts = self.ctx.config_home.join("kglobalshortcutsrc");
            let recorded = read(&shortcuts).contains(POPUP_ID);
            if recorded {
                self.back_up(&shortcuts)?;
            }
            // kglobalaccel kaydı dosyaya gecikmeli yazabilir; kayıt her durumda kaldırılır.
            if !self.skip(&format!("kglobalaccel: {POPUP_ID} kaldırılacak")) {
                self.kglobalaccel(&["setShortcutKeys", "asa(ai)u", "4", POPUP_ID, "_launch", ACTION, ACTION, "0", "2"]);
                self.kglobalaccel(&["unregister", "ss", POPUP_ID, "_launch"]);
                self.call("kbuildsycoca6", &[], CHANGE);
            }
            if recorded {
                self.try_change(
                    "kwriteconfig6",
                    &["--file", "kglobalshortcutsrc", "--group", "services", "--group", POPUP_ID, "--key", "_launch", "--delete"],
                );
            }
            self.remove_kwin_rule()?;
        }
        if self.tool("gsettings").is_some() {
            let list_text = self.call("gsettings", &["get", GNOME_SCHEMA, "custom-keybindings"], QUERY);
            if let Some(o) = list_text.filter(|o| o.code == Some(0)) {
                let mut list = gnome_list(&o.stdout);
                if list.contains(&GNOME_KEY) {
                    let file = self.ctx.paths.config_dir.join("gnome-kisayol");
                    let next = backups(&file, BACKUP).1;
                    self.write(&next, &format!("custom-keybindings={}\n", o.stdout.trim()))?;
                    list.retain(|k| *k != GNOME_KEY);
                    self.try_change("gsettings", &["set", GNOME_SCHEMA, "custom-keybindings", &gnome_value(&list)]);
                }
            }
        }
        Ok(())
    }

    fn remove_kwin_rule(&mut self) -> Result<()> {
        let mut writes: Vec<Vec<String>> = Vec::new();
        let args = |group: &str, key: &str, value: &str| {
            ["--file", "kwinrulesrc", "--group", group, "--key", key, value].map(String::from).to_vec()
        };
        for key in ["Order", "rules"] {
            let current = self.kwin_read("General", key)?;
            if !current.split(',').any(|r| r == RULE) {
                continue;
            }
            let rest: Vec<&str> = current.split(',').filter(|r| *r != RULE).collect();
            writes.push(args("General", key, &rest.join(",")));
            if key == "rules" {
                writes.push(args("General", "count", &rest.len().to_string()));
            }
        }
        for (key, _) in KWIN_KEYS {
            if !self.kwin_read(RULE, key)?.is_empty() {
                writes.push(args(RULE, key, "--delete"));
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.back_up(&self.ctx.config_home.join("kwinrulesrc"))?;
        for write in writes {
            self.try_change("kwriteconfig6", &write.iter().map(String::as_str).collect::<Vec<_>>());
        }
        self.kwin_reconfigure();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::write_script;
    use std::{cell::Cell, collections::BTreeMap};

    /// `kreadconfig6`/`kwriteconfig6` için küçük INI taklidi: `anahtar=değer`, `[grup]` ya da `[a][b]`.
    const KCONFIG: &str = r#"
PATH=/usr/bin:/bin
file=; group=; key=; value=; delete=0
while [ $# -gt 0 ]; do
  case "$1" in
    --file) file="$CONF/$2"; shift 2 ;;
    --group) group="$group[$2]"; shift 2 ;;
    --key) key=$2; shift 2 ;;
    --delete) delete=1; shift ;;
    *) value=$1; shift ;;
  esac
done
[ -f "$file" ] || { [ "$MODE" = read ] && exit 0; : > "$file"; }
if [ "$MODE" = read ]; then
  G="$group" K="$key" awk '/^\[/{g=$0;next} g==ENVIRON["G"] && index($0,ENVIRON["K"]"=")==1{print substr($0,length(ENVIRON["K"])+2)}' "$file"
  exit 0
fi
G="$group" K="$key" V="$value" D="$delete" awk '
  function add() { if (!done && ENVIRON["D"]=="0") print ENVIRON["K"]"="ENVIRON["V"]; done=1 }
  /^\[/ { if (g==ENVIRON["G"]) add(); g=$0; print; next }
  g==ENVIRON["G"] && index($0,ENVIRON["K"]"=")==1 { add(); next }
  { print }
  END { if (g==ENVIRON["G"]) add(); else if (!done && ENVIRON["D"]=="0") { print ENVIRON["G"]; add() } }
' "$file" > "$file.new" && mv "$file.new" "$file""#;

    struct World {
        dir: tempfile::TempDir,
        desktop: &'static str,
        appimage: Option<(PathBuf, PathBuf)>,
        exe: PathBuf,
        stops: Cell<u32>,
    }

    impl World {
        fn new(desktop: &'static str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            for sub in ["bin", "state", "home/.config", "home/.local/share"] {
                fs::create_dir_all(root.join(sub)).unwrap();
            }
            let w = Self { dir, desktop, appimage: None, exe: root.join("opt/translate-cli"), stops: Cell::new(0) };
            let (log, state, conf) = (w.at("log"), w.at("state"), w.at("home/.config"));
            let (log, state, conf) = (log.display(), state.display(), conf.display());
            let logged = format!("echo \"$(/usr/bin/basename \"$0\") $*\" >> '{log}'");
            w.fake(
                "systemctl",
                &format!(
                    "{logged}\ncase \"$*\" in\n\
                     *is-active*) [ -e '{state}/active' ] ;;\n\
                     *is-enabled*) [ -e '{state}/enabled' ] ;;\n\
                     *FragmentPath*) /bin/cat '{state}/fragment' 2>/dev/null; true ;;\n\
                     *list-jobs*) true ;;\n\
                     *disable*) /bin/rm -f '{state}/active' '{state}/enabled' ;;\n\
                     *enable*) : > '{state}/enabled' ;;\n\
                     *restart*) : > '{state}/active' ;;\n\
                     esac"
                ),
            );
            let config = |mode: &str| format!("CONF='{conf}'; MODE={mode}\n{KCONFIG}");
            w.fake("kreadconfig6", &config("read"));
            w.fake("kwriteconfig6", &format!("{logged}\n{}", config("write")));
            w.fake("busctl", &format!("{logged}\ncase \"$*\" in *setShortcutKeys*) echo \"a(ai) 1 1 {} 0\";; esac", 0x0800_0051));
            for name in ["kbuildsycoca6", "dbus-send", "qdbus6", "notify-send", "xclip"] {
                w.fake(name, &logged);
            }
            w.fake(
                "gsettings",
                &format!(
                    "f='{state}/gs'\"$(printf '%s %s' \"$2\" \"$3\" | /usr/bin/tr '/' '_')\"\n\
                     if [ \"$1\" = get ]; then /bin/cat \"$f\" 2>/dev/null || {{ [ \"$3\" = custom-keybindings ] && echo '@as []' || echo \"''\"; }}\n\
                     else {logged}; printf '%s\\n' \"$4\" > \"$f\"; fi"
                ),
            );
            w
        }

        fn at(&self, rel: &str) -> PathBuf {
            self.dir.path().join(rel)
        }

        fn fake(&self, name: &str, body: &str) {
            write_script(&self.at("bin").join(name), body);
        }

        fn put(&self, rel: &str, content: &str) {
            let file = self.at(rel);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }

        fn get(&self, rel: &str) -> String {
            fs::read_to_string(self.at(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
        }

        fn has(&self, rel: &str) -> bool {
            exists(&self.at(rel))
        }

        fn log(&self) -> String {
            let text = read(&self.at("log"));
            let _ = fs::remove_file(self.at("log"));
            text
        }

        fn run(&self, args: &[&str]) -> (Result<i32>, String) {
            let running = || true;
            let stop = || self.stops.set(self.stops.get() + 1);
            let ctx = Ctx {
                home: self.at("home"),
                config_home: self.at("home/.config"),
                data_home: self.at("home/.local/share"),
                paths: Paths::from_dirs(self.at("home/.config/translate"), self.at("home/.local/share/translate")),
                path: self.at("bin").into(),
                desktop: self.desktop.into(),
                wayland: false,
                exe: self.exe.clone(),
                appimage: self.appimage.clone(),
                system_unit: self.at("usr/translate.service"),
                wait_step: Duration::from_millis(1),
                daemon_running: &running,
                stop_daemon: &stop,
            };
            let mut out = Vec::new();
            let result = run(args, ctx, &mut out);
            (result, String::from_utf8(out).unwrap())
        }

        fn ok(&self, args: &[&str]) -> String {
            let (result, out) = self.run(args);
            assert_eq!(result.unwrap_or_else(|e| panic!("{e}\n{out}")), 0, "{out}");
            out
        }

        /// Ev dizinindeki tüm dosyalar ve içerikleri.
        fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            fn walk(dir: &Path, map: &mut BTreeMap<PathBuf, Vec<u8>>) {
                for entry in fs::read_dir(dir).unwrap().flatten() {
                    let path = entry.path();
                    if entry.file_type().unwrap().is_dir() {
                        map.insert(path.clone(), Vec::new());
                        walk(&path, map);
                    } else {
                        map.insert(path.clone(), fs::read(&path).unwrap_or_default());
                    }
                }
            }
            let mut map = BTreeMap::new();
            walk(&self.at("home"), &mut map);
            walk(&self.at("state"), &mut map);
            map
        }

        fn node_install(&self) {
            let home = self.at("home");
            let cli = home.join(".local/bin/translate-cli");
            self.put(UNIT_REL, "[Service]\nExecStart=/usr/bin/node --jitless /x/daemon/bin/translate-cli.js daemon\n");
            self.put("home/.local/bin/translate-cli", "#!/bin/sh\nexec node /x/daemon/bin/translate-cli.js \"$@\"\n");
            for rel in [POPUP_REL, APP_REL] {
                self.put(rel, &format!("[Desktop Entry]\nExec={} popup\n", cli.display()));
            }
            self.put("home/.local/share/translate/app/translate_app", "eski arayüz");
            self.put("home/.local/share/translate/history.json", "[]");
        }
    }

    const UNIT_REL: &str = "home/.config/systemd/user/translate.service";
    const POPUP_REL: &str = "home/.local/share/applications/dev.berkay.translate-popup.desktop";
    const APP_REL: &str = "home/.local/share/applications/dev.berkay.translate_app.desktop";
    const KWIN_REL: &str = "home/.config/kwinrulesrc";
    const OTHER_RULES: &str = "[General]\nOrder=abc,def\ncount=2\n[abc]\nDescription=Başka kural\nabove=true\n[def]\ntitle=x\n";

    #[test]
    fn options_and_shortcuts() {
        let o = parse_options(&["--shortcut", "Ctrl+Alt+y", "--no-service", "--dry-run"]).unwrap();
        assert_eq!((o.service, o.keys, o.dry_run, o.remove), (false, true, true, false));
        assert_eq!((o.shortcut.qt, o.shortcut.gnome.as_str()), (0x0C00_0059, "<Control><Alt>y"));
        assert_eq!(parse_shortcut("Alt+Q").unwrap().qt, 0x0800_0051);
        assert_eq!(parse_shortcut("Meta+F12").unwrap().qt, 0x1100_003B);
        assert_eq!(parse_shortcut("Meta+F12").unwrap().gnome, "<Super>F12");
        assert_eq!(parse_shortcut("Shift+Space").unwrap().qt, 0x0200_0020);
        assert_eq!(parse_shortcut("Alt+F").unwrap().gnome, "<Alt>f");
        for bad in ["", "Alt", "Alt+", "Alt+Q+W", "Alt+F13", "Alt+ş", "Hyper+Q"] {
            assert!(parse_shortcut(bad).is_err(), "{bad}");
        }
        assert!(parse_options(&["--shortcut"]).is_err());
        assert!(parse_options(&["--yanlis"]).is_err());
    }

    #[test]
    fn quoting() {
        let p = Path::new("/a b/100%/x$y\"z");
        assert!(systemd_quote(p).is_err());
        assert_eq!(systemd_quote(Path::new("/a b/%")).unwrap(), "\"/a b/%%\"");
        assert_eq!(systemd_quote(Path::new("/usr/bin/translate-cli")).unwrap(), "/usr/bin/translate-cli");
        assert_eq!(desktop_quote(p).unwrap(), "\"/a b/100%%/x\\\\$y\\\\\"z\"");
        assert_eq!(shell_quote(Path::new("/a'b")).unwrap(), "'/a'\\''b'");
        assert!(path_text(Path::new("/a\nExec=x")).is_err());
        assert_eq!(gnome_list("@as []\n"), Vec::<&str>::new());
        assert_eq!(gnome_value(&gnome_list("['/a/', '/b/']")), "['/a/', '/b/']");
    }

    #[test]
    fn kde_install_is_idempotent_and_keeps_other_rules() {
        let w = World::new("KDE");
        w.put(KWIN_REL, OTHER_RULES);
        w.put("home/.config/kglobalshortcutsrc", "[kwin]\nx=y\n");
        let out = w.ok(&[]);
        assert!(out.contains("translate-cli packs install en-tr tr-en ya da uygulamayı açın"), "{out}");
        let unit = w.get(UNIT_REL);
        assert!(unit.starts_with(UNIT_MARKER));
        assert!(unit.contains(&format!("\nExecStart={} daemon\n", w.exe.display())));
        assert!(w.get(POPUP_REL).contains(&format!("\nExec={} popup\n", w.exe.display())));
        assert!(!w.has(APP_REL), "arayüz yokken menü girdisi yazılmaz");
        let rules = w.get(KWIN_REL);
        assert!(rules.contains("[General]\nOrder=abc,def,translate-popup\ncount=2\n[abc]\nDescription=Başka kural\nabove=true\n[def]\ntitle=x\n"), "{rules}");
        assert!(rules.contains("[translate-popup]\nDescription=Çeviri Popup\n") && rules.contains("noborderrule=2"));
        assert_eq!(w.get("home/.config/kwinrulesrc.translate-yedek"), OTHER_RULES);
        assert_eq!(w.get("home/.config/kglobalshortcutsrc.translate-yedek"), "[kwin]\nx=y\n");
        let log = w.log();
        for call in ["daemon-reload", "reenable translate.service", "restart --no-block translate.service", "setShortcutKeys", "dbus-send"] {
            assert!(log.contains(call), "{call}\n{log}");
        }
        assert!(!log.contains("kwriteconfig6 --file kglobalshortcutsrc"), "{log}");
        assert_eq!(w.stops.get(), 1);

        w.put("state/fragment", &w.at(UNIT_REL).display().to_string());
        let before = w.snapshot();
        w.ok(&[]);
        assert_eq!(w.snapshot(), before);
        let log = w.log();
        for call in ["daemon-reload", "--user enable", "reenable", "kwriteconfig6"] {
            assert!(!log.contains(call), "{call}\n{log}");
        }
        assert_eq!(w.stops.get(), 1, "çalışan servis durdurulmaz");

        w.ok(&["--remove"]);
        assert!(!w.has(UNIT_REL) && !w.has(POPUP_REL));
        let rules = w.get(KWIN_REL);
        assert!(rules.contains("Order=abc,def\n") && rules.contains("Description=Başka kural"), "{rules}");
        assert!(!rules.contains("Çeviri Popup") && !rules.contains("noborder"), "{rules}");
        let log = w.log();
        assert!(log.contains("disable --now translate.service") && log.contains("unregister"), "{log}");
        w.ok(&["--remove"]);
        assert!(!w.log().contains("kwriteconfig6"));
    }

    #[test]
    fn old_kwin_format_and_shortcut_fallback() {
        let w = World::new("KDE");
        w.put(KWIN_REL, "[General]\ncount=1\nrules=abc\n");
        w.fake("busctl", "exit 1");
        let out = w.ok(&["--no-service", "--shortcut=Meta+T"]);
        assert!(out.contains("Kısayol hemen etkinleşmedi"), "{out}");
        assert!(w.get(KWIN_REL).contains("count=2\nrules=abc,translate-popup\n"), "{}", w.get(KWIN_REL));
        assert!(!w.get(KWIN_REL).contains("Order="));
        assert!(w.get("home/.config/kglobalshortcutsrc").contains("[services][dev.berkay.translate-popup.desktop]\n_launch=Meta+T"));
        assert!(!w.has(UNIT_REL) && !w.log().contains("systemctl"));
        w.ok(&["--remove", "--no-service"]);
        assert!(w.get(KWIN_REL).contains("count=1\nrules=abc\n"), "{}", w.get(KWIN_REL));
    }

    #[test]
    fn gnome_keeps_other_bindings() {
        let w = World::new("ubuntu:GNOME");
        let list = format!("state/gs{GNOME_SCHEMA} custom-keybindings");
        w.put(&list, "['/baska/']\n");
        w.ok(&["--no-service"]);
        assert_eq!(w.get(&list), format!("['/baska/', '{GNOME_KEY}']\n"));
        let log = w.log();
        assert!(log.contains("binding <Alt>q") && log.contains(&format!("command {} popup", w.exe.display())), "{log}");
        assert!(w.get("home/.config/translate/gnome-kisayol.translate-yedek").contains("custom-keybindings=['/baska/']"));
        let before = w.snapshot();
        w.ok(&["--no-service"]);
        assert_eq!(w.snapshot(), before);
        assert!(!w.log().contains("gsettings set"));
        w.ok(&["--remove", "--no-service"]);
        assert_eq!(w.get(&list), "['/baska/']\n");
    }

    #[test]
    fn node_install_is_set_aside_and_restored() {
        let w = World::new("KDE");
        w.node_install();
        w.put("usr/translate.service", &format!("[Service]\nExecStart={} daemon\n", w.exe.display()));
        let originals: Vec<_> = [UNIT_REL, "home/.local/bin/translate-cli", POPUP_REL, APP_REL].map(|r| (r, w.get(r))).into();
        let app = "home/.local/share/translate/app";

        let out = w.ok(&[]);
        assert!(out.contains("Eski Node kurulumu bulundu"), "{out}");
        for (rel, content) in &originals {
            assert_eq!(&w.get(&format!("{rel}.node-yedek")), content, "{rel}");
        }
        assert!(!w.has(UNIT_REL), "paketli kurulumda kullanıcı servisi yazılmaz");
        assert!(!w.has("home/.local/bin/translate-cli") && !w.has(APP_REL) && !w.has(app));
        assert!(w.has(&format!("{app}.node-yedek/translate_app")));
        assert!(w.get(POPUP_REL).contains(DESKTOP_MARKER));
        assert!(w.log().contains("reenable"));
        w.put("state/fragment", &w.at("usr/translate.service").display().to_string());
        let before = w.snapshot();
        w.ok(&[]);
        assert_eq!(w.snapshot(), before);
        w.log();

        let out = w.ok(&["--remove"]);
        assert!(out.contains("kısayol ve KWin kuralı onun için korunuyor"), "{out}");
        for (rel, content) in &originals {
            assert_eq!(&w.get(rel), content, "{rel}");
            assert!(!w.has(&format!("{rel}.node-yedek")), "{rel}");
        }
        assert_eq!(w.get(&format!("{app}/translate_app")), "eski arayüz");
        assert_eq!(w.get("home/.local/share/translate/history.json"), "[]");
        assert!(w.get(KWIN_REL).contains("translate-popup"));
        let log = w.log();
        assert!(log.contains("reenable") && log.contains("restart --no-block"), "{log}");
        let before = w.snapshot();
        w.ok(&["--remove"]);
        assert_eq!(w.snapshot(), before);
        let log = w.log();
        assert!(!log.contains("disable") && !log.contains("kwriteconfig6"), "{log}");
    }

    #[test]
    fn script_install_replaces_node_unit_and_restores_over_own_link() {
        let mut w = World::new("");
        w.exe = w.at("home/.local/lib/translate/translate-cli");
        w.node_install();
        let unit = w.get(UNIT_REL);
        w.ok(&[]);
        assert!(w.get(UNIT_REL).starts_with(UNIT_MARKER));
        assert_eq!(w.get(&format!("{UNIT_REL}.node-yedek")), unit);
        assert!(w.has("home/.local/share/translate/app/translate_app"), "paketsiz kurulumda arayüz yerinde kalır");
        assert!(w.get(APP_REL).contains(DESKTOP_MARKER));
        std::os::unix::fs::symlink(&w.exe, w.at("home/.local/bin/translate-cli")).unwrap();
        w.ok(&["--remove"]);
        assert_eq!(w.get(UNIT_REL), unit);
        assert!(w.get("home/.local/bin/translate-cli").contains("translate-cli.js"));
        assert!(w.get(APP_REL).contains("popup") && !w.get(APP_REL).contains(DESKTOP_MARKER));
    }

    #[test]
    fn dry_run_writes_nothing() {
        for desktop in ["KDE", "GNOME"] {
            let w = World::new(desktop);
            w.node_install();
            w.put(KWIN_REL, OTHER_RULES);
            let before = w.snapshot();
            let out = w.ok(&["--dry-run"]);
            assert!(out.contains("[dry-run] taşınacak") && out.contains("[dry-run] systemctl --user restart"), "{out}");
            w.ok(&["--remove", "--dry-run"]);
            assert_eq!(w.snapshot(), before);
            let log = w.log();
            let writes = ["daemon-reload", "enable translate", "restart", "disable", "kwriteconfig6", "gsettings", "busctl", "dbus-send", "kbuildsycoca6"];
            for call in writes {
                assert!(!log.contains(call), "{desktop} {call}\n{log}");
            }
            assert_eq!(w.stops.get(), 0);

            w.ok(&[]);
            w.log();
            let before = w.snapshot();
            w.ok(&["--remove", "--dry-run"]);
            assert_eq!(w.snapshot(), before);
            let log = w.log();
            for call in writes {
                assert!(!log.contains(call), "{desktop} {call}\n{log}");
            }
        }
    }

    #[test]
    fn appimage_path_is_used_only_for_own_mount() {
        let mut w = World::new("");
        let image = w.at("Uygulamalar/Translate x86_64.AppImage");
        w.appimage = Some((image.clone(), w.at("mount")));
        w.exe = w.at("mount/usr/bin/translate-cli");
        w.ok(&[]);
        assert!(w.get(UNIT_REL).contains(&format!("ExecStart=\"{}\" daemon", image.display())));
        assert!(w.get(APP_REL).contains(&format!("Exec=\"{}\" open", image.display())));
        w.exe = w.at("opt/translate-cli");
        w.ok(&["--no-shortcut"]);
        assert!(w.get(UNIT_REL).contains(&format!("ExecStart={} daemon", w.exe.display())));

        w.node_install();
        w.exe = w.at("mount/usr/bin/translate-cli");
        w.ok(&[]);
        assert!(w.has("home/.local/share/translate/app.node-yedek/translate_app"));
        assert!(w.has("home/.local/bin/translate-cli.node-yedek"));
    }

    #[test]
    fn hand_written_unit_is_backed_up_or_left_alone() {
        let w = World::new("");
        w.put(UNIT_REL, "[Service]\nExecStart=/elle/translate-cli daemon\n");
        w.ok(&["--no-shortcut"]);
        assert!(w.get(&format!("{UNIT_REL}.translate-yedek")).contains("/elle/"));
        w.put(UNIT_REL, "[Service]\nExecStart=/elle/iki daemon\n");
        w.put("usr/translate.service", &format!("[Service]\nExecStart={} daemon\n", w.exe.display()));
        let out = w.ok(&["--no-shortcut"]);
        assert!(out.contains("dokunulmadı"), "{out}");
        w.ok(&["--remove"]);
        assert!(w.get(UNIT_REL).contains("/elle/iki"));
    }

    #[test]
    fn service_failures() {
        let w = World::new("");
        w.fake("systemctl", "case \"$*\" in *daemon-reload*) echo bozuk >&2; exit 1;; esac; exit 1");
        let e = w.run(&[]).0.unwrap_err();
        assert!(e.message.contains("daemon-reload") && e.message.contains("bozuk"), "{e}");
        w.fake("systemctl", "case \"$*\" in *is-active*) exit 1;; esac");
        assert!(w.run(&[]).0.unwrap_err().message.starts_with("Daemon başlamadı"));
        w.fake("systemctl", "case \"$*\" in *list-jobs*) echo '1 translate.service start waiting';; *is-active*) exit 1;; esac");
        assert!(w.ok(&[]).contains("daemon-reexec"));
        fs::remove_file(w.at("bin/systemctl")).unwrap();
        assert!(w.run(&[]).0.unwrap_err().message.contains("--no-service"));
        assert!(w.ok(&["--no-service"]).contains("Kurulum tamam"));
    }

    #[test]
    fn pack_hint_disappears_when_installed() {
        let w = World::new("");
        w.put("home/.config/translate/packs.json", r#"{"packs":[{"id":"en-tr"}]}"#);
        assert!(!w.ok(&["--no-service"]).contains("packs install"));
    }
}
