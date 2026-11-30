//! `translate-cli setup`: kullanıcıya özel kurulum (systemd kullanıcı servisi, kısayol, KWin kuralı).
//! Paket kullanıcı dizinine yazmadığı için bu adımlar ayrı bir komuttur. Her adım tekrar çalıştırılabilir.
//!
//! Dış komutlar yalnız `Ctx::path` içinde aranır; testler böylece gerçek araçlara hiç dokunmaz.
use crate::{
    error::{AppError, Result},
    paths::Paths,
    platform::Output,
    shortcuts::{Desk, Id, Kind, Shortcut, CHANGE, GNOME_SCHEMA, QUERY},
};
use serde_json::Value;
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const UNIT: &str = "translate.service";
const SYSTEM_UNIT: &str = "/usr/lib/systemd/user/translate.service";
/// setup'ın yazdığı servis dosyasının ilk satırı; `--remove` yalnız bunu taşıyan dosyayı siler.
const UNIT_MARKER: &str = "# translate-cli setup tarafından yazıldı";
pub(crate) const DESKTOP_MARKER: &str = "X-Translate-Setup=true";
const APP_ID: &str = "dev.berkay.translate_app.desktop";
/// Paketsiz kurulumda hicolor temasına yazılan simgeler (`packaging/assets`'ten üretilir).
const ICONS: [(&str, &[u8]); 2] = [
    ("scalable/apps/dev.berkay.translate_app.svg", include_bytes!("../assets/dev.berkay.translate_app.svg")),
    ("256x256/apps/dev.berkay.translate_app.png", include_bytes!("../assets/dev.berkay.translate_app.png")),
];
const RULE: &str = "translate-popup";
/// Eski Node kurulumundan kenara alınan dosyaların eki.
const NODE_BACKUP: &str = "node-yedek";
/// Değiştirilmeden önce kopyalanan dosyaların eki.
const BACKUP: &str = "translate-yedek";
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

const USAGE: &str = "Kullanım:
  translate-cli setup [--shortcut Alt+Q] [--ocr-shortcut Alt+Shift+Q] [--no-service] [--no-shortcut] [--dry-run]
  translate-cli setup --remove [--no-service] [--no-shortcut] [--dry-run]
";

#[derive(Debug, Clone, PartialEq)]
struct Options {
    /// Verilmezse var olan kısayol korunur, hiç atanmamışsa varsayılan atanır.
    shortcut: Option<Shortcut>,
    ocr_shortcut: Option<Shortcut>,
    service: bool,
    keys: bool,
    dry_run: bool,
    remove: bool,
}

fn fail(message: impl Into<String>) -> AppError {
    AppError::new(500, "error", message)
}

fn parse_options(args: &[&str]) -> Result<Options> {
    let mut o = Options { shortcut: None, ocr_shortcut: None, service: true, keys: true, dry_run: false, remove: false };
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        let (name, inline) = arg.split_once('=').map_or((arg, None), |(n, v)| (n, Some(v)));
        match (name, inline) {
            ("--shortcut" | "--ocr-shortcut", _) => {
                let value = inline.or_else(|| it.next().copied());
                let value = value.ok_or_else(|| fail(format!("{name} bir değer ister (ör. Alt+Q)")))?;
                let parsed = Some(Shortcut::parse(value)?.validate()?);
                if name == "--shortcut" {
                    o.shortcut = parsed;
                } else {
                    o.ocr_shortcut = parsed;
                }
            }
            ("--no-service", None) => o.service = false,
            ("--no-shortcut", None) => o.keys = false,
            ("--dry-run", None) => o.dry_run = true,
            ("--remove", None) => o.remove = true,
            _ => return Err(fail(format!("Bilinmeyen seçenek: setup {arg}\n{USAGE}"))),
        }
    }
    Ok(o)
}

/// APPIMAGE başka bir AppImage'dan (ör. uçbirim) miras kalmış olabilir: exe onun bağlama dizininde olmalı.
fn own_appimage<'a>(exe: &Path, appimage: Option<&'a (PathBuf, PathBuf)>) -> Option<&'a Path> {
    let (image, dir) = appimage?;
    exe.starts_with(dir).then_some(image.as_path())
}

/// Çalışan daemon'un masaüstü; ortam değişkenleri setup ile aynı yorumlanır.
pub(crate) fn daemon_desk(paths: &Paths) -> Desk {
    let no = || false;
    let mut desk = match Ctx::from_process(paths.clone(), &no, &|| {}) {
        Ok(ctx) => ctx.desk(),
        // HOME yoksa kısayollar yönetilemez.
        Err(_) => Desk {
            path: OsString::new(),
            desktop: String::new(),
            config_home: PathBuf::new(),
            data_home: PathBuf::new(),
            cli: "translate-cli".into(),
            state_file: paths.config_dir.join("shortcuts.json"),
        },
    };
    // Paket güncellenince çalışan ikilinin yolu "… (deleted)" olur; kısayol yeni dosyayı çalıştırmalı.
    if let Some(path) = desk.cli.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        desk.cli = path.into();
    }
    desk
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
    /// Servisin ve kısayolun çalıştıracağı kalıcı yol.
    fn cli_path(&self) -> PathBuf {
        own_appimage(&self.exe, self.appimage.as_ref()).unwrap_or(&self.exe).to_path_buf()
    }

    fn desk(&self) -> Desk {
        Desk {
            path: self.path.clone(),
            desktop: self.desktop.clone(),
            config_home: self.config_home.clone(),
            data_home: self.data_home.clone(),
            cli: self.cli_path(),
            state_file: self.paths.config_dir.join("shortcuts.json"),
        }
    }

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
    let mut setup = Setup { desk: ctx.desk(), ctx, options, pending: false, out };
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
pub(crate) fn desktop_quote(path: &Path) -> Result<String> {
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

pub(crate) fn shell_quote(path: &Path) -> Result<String> {
    let s = path_text(path)?;
    Ok(if plain(s) { s.to_string() } else { format!("'{}'", s.replace('\'', "'\\''")) })
}

/// `gsettings get` çıktısındaki dize tırnaklarını soyar.
pub(crate) fn unquote(s: &str) -> &str {
    let s = s.trim();
    ['\'', '"'].iter().find_map(|&q| s.strip_prefix(q)?.strip_suffix(q)).unwrap_or(s)
}

/// GVariant dize listesi (`@as []`, `['a', 'b']`).
pub(crate) fn gnome_list(s: &str) -> Vec<&str> {
    let s = s.trim().trim_start_matches("@as").trim();
    let s = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(s);
    s.split(',').map(unquote).filter(|s| !s.is_empty()).collect()
}

pub(crate) fn gnome_value(list: &[&str]) -> String {
    format!("[{}]", list.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", "))
}

struct Setup<'a, 'o> {
    ctx: Ctx<'a>,
    desk: Desk,
    options: Options,
    /// Servis başlatma işi systemd kuyruğunda kaldı.
    pending: bool,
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
        self.desk.tool(name)
    }

    /// Salt okunur ya da başarısızlığı önemsiz çağrı. Araç yoksa `None`.
    fn call(&self, name: &str, args: &[&str], timeout: Duration) -> Option<Output> {
        self.desk.call(name, args, timeout)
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
    fn write(&mut self, file: &Path, content: impl AsRef<[u8]>) -> Result<bool> {
        let content = content.as_ref();
        if fs::read(file).is_ok_and(|old| old == content) {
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
        own_appimage(&self.ctx.exe, self.ctx.appimage.as_ref())
    }

    fn packaged(&self) -> bool {
        self.appimage().is_none()
            && exec_start(&read(&self.ctx.system_unit))
                .and_then(|cmd| cmd.split_whitespace().next())
                .is_some_and(|program| Path::new(program) == self.ctx.exe)
    }

    // ── kurulum ──

    fn install(&mut self) -> Result<()> {
        let cli = self.desk.cli.clone();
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
            self.install_shortcuts(&cli)?;
        }
        if self.options.dry_run {
            self.say("Dry-run: hiçbir şey değiştirilmedi.");
            return Ok(());
        }
        self.say(if self.pending { "Dosyalar kuruldu; yeni sürüm systemd işi bitince başlayacak (translate-cli status ile bakın)." } else { "Kurulum tamam." });
        self.emit("   Açık Çeviri pencereleri varsa kapatıp yeniden açın.");
        if self.options.keys {
            for id in Id::ALL {
                let keys = self.desk.keys(id).unwrap_or_default();
                if keys.is_empty() {
                    continue;
                }
                self.emit(&match id {
                    Id::Popup => format!("   Kısayol: {keys}  →  bir metin seçip basın"),
                    Id::Ocr => format!("   Ekrandan çeviri: {keys}  (uygulamada Eklentiler'den açılır)"),
                });
            }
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
        for id in [Id::Popup.desktop_id(), APP_ID] {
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
                "{UNIT_MARKER}\n[Unit]\nDescription=Çeviri\n\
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
        for i in 0..300 {
            if i == 25 && !active(self) {
                self.say("Yeni sürümün başlaması bekleniyor (en çok 1 dakika)...");
            }
            if active(self) && (self.ctx.daemon_running)() {
                break;
            }
            thread::sleep(self.ctx.wait_step);
        }
        let jobs = self.call("systemctl", &["--user", "list-jobs", "--no-legend"], QUERY);
        if jobs.is_some_and(|o| o.stdout.contains(UNIT)) {
            self.pending = true;
            self.warn("Yeni sürüm HENÜZ BAŞLAMADI: systemd kullanıcı iş kuyruğu ilerlemiyor (servis başlatma işi bekliyor).");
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
        self.install_icons()?;
        if self.appimage().is_none() && !self.ctx.paths.app_dir.join("translate_app").is_file() {
            self.warn("Flutter arayüzü kurulu değil. Popup yerine bildirim kullanılacak.");
            return Ok(());
        }
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Çeviri\nComment=Çeviri ayarları, dil paketleri ve geçmiş\n\
             Exec={} open\nIcon=dev.berkay.translate_app\nCategories=Utility;Office;\n\
             StartupWMClass=dev.berkay.translate_app\n{DESKTOP_MARKER}\n",
            desktop_quote(cli)?
        );
        self.write(&self.desktop_file(APP_ID), &content)?;
        Ok(())
    }

    fn icon_dir(&self) -> PathBuf {
        self.ctx.data_home.join("icons/hicolor")
    }

    fn install_icons(&mut self) -> Result<()> {
        let mut changed = false;
        for (rel, data) in ICONS {
            changed |= self.write(&self.icon_dir().join(rel), data)?;
        }
        if changed {
            self.refresh_icon_cache();
        }
        Ok(())
    }

    /// GTK önbelleği varsa yeni simge ancak yenilenince görünür; yoksa oluşturulmaz.
    fn refresh_icon_cache(&mut self) {
        let dir = self.icon_dir();
        if !self.options.dry_run && dir.join("icon-theme.cache").is_file() {
            if let Some(dir) = dir.to_str() {
                self.call("gtk-update-icon-cache", &["-q", "-t", "-f", dir], CHANGE);
            }
        }
    }

    fn install_shortcuts(&mut self, cli: &Path) -> Result<()> {
        let kind = self.desk.kind();
        for id in Id::ALL {
            let file = self.desk.desktop_file(id);
            let changed = self.write(&file, id.desktop_entry(cli)?)?;
            if changed && kind == Kind::Kde && !self.options.dry_run && self.desk.unsupported().is_none() {
                self.reload_kde_command(id, &file)?;
            }
        }
        if let Some(reason) = self.desk.unsupported() {
            self.warn(if kind == Kind::Other { "Masaüstü tanınmadı." } else { &reason });
            for id in Id::ALL {
                let hint = self.desk.manual_hint(id);
                self.warn(&format!("{} kısayolunu elle ekleyin; komut: {hint}", id.label()));
            }
        } else {
            if kind == Kind::Kde {
                // kglobalaccel, .desktop servisini KService önbelleğinde görmeden kısayolu kabul etmez.
                if !self.skip("kbuildsycoca6") {
                    self.call("kbuildsycoca6", &[], CHANGE);
                }
            }
            for id in Id::ALL {
                self.install_shortcut(id)?;
            }
        }
        if kind == Kind::Kde && self.tool("kwriteconfig6").is_some() {
            self.kwin_rule()?;
        }
        Ok(())
    }

    /// KWin, kayıtlı kısayolun komutunu bellekte tutar; .desktop içeriği değişse de eskisini çalıştırır.
    /// Dosya kaybolunca kaydı bırakır; kayıt ve tuş sonra yeniden verilir.
    fn reload_kde_command(&mut self, id: Id, file: &Path) -> Result<()> {
        let keys = self.desk.keys(id).unwrap_or_default();
        if keys.is_empty() {
            return Ok(());
        }
        let content = fs::read(file)?;
        fs::remove_file(file)?;
        self.call("kbuildsycoca6", &[], CHANGE);
        thread::sleep(self.ctx.wait_step * 8);
        let written = self.write(file, &content);
        self.call("kbuildsycoca6", &[], CHANGE);
        written?;
        let result = Shortcut::parse(&keys).and_then(|s| self.desk.assign(id, Some(&s)));
        if let Err(e) = result {
            self.warn(&format!("{} kısayolu ({keys}) yenilenemedi: {}", id.label(), e.message));
            self.warn("Uygulamada Ayarlar → Kısayollar'dan yeniden atayın.");
        }
        Ok(())
    }

    fn install_shortcut(&mut self, id: Id) -> Result<()> {
        let explicit = match id {
            Id::Popup => self.options.shortcut.clone(),
            Id::Ocr => self.options.ocr_shortcut.clone(),
        };
        let kde = self.desk.kind() == Kind::Kde;
        let live = self.desk.keys(id);
        let mut current = live.clone().unwrap_or_default();
        if kde && current.is_empty() && (live.is_err() || !self.desk.remembered(id)) {
            current = self.desk.kde_saved_keys(id).unwrap_or_default();
        }
        let shortcut = match explicit {
            Some(s) => s,
            // Kullanıcı kısayolu arayüzden ya da masaüstü ayarlarından kaldırmış.
            None if current.is_empty() && self.desk.remembered(id) => return Ok(()),
            None if current.is_empty() => Shortcut::parse(id.default_keys())?,
            None => {
                // Kullanıcının seçtiği kısayol korunur; yalnız GNOME'daki komut yolu yenilenir.
                if !self.options.dry_run {
                    self.desk.remember(id);
                }
                return if kde { Ok(()) } else { self.refresh_gnome(id) };
            }
        };
        self.say(&format!("{} kısayolu atanıyor: {}", id.label(), shortcut.text));
        let conflict = match self.desk.conflict(id, &shortcut) {
            Err(_) if kde => self.desk.rc_conflict(id, &shortcut, &[]),
            other => other?,
        };
        if let Some(c) = conflict {
            self.warn(&c.message(&shortcut.text));
            self.warn(&format!("{} kısayolu değiştirilmedi; uygulamanın ayarlarından atayabilirsiniz.", id.label()));
            return Ok(());
        }
        if let Some(w) = shortcut.warning() {
            self.warn(&w);
        }
        if kde {
            self.kde_shortcut(id, &shortcut, live.is_ok())
        } else {
            self.gnome_shortcut(id, &shortcut)
        }
    }

    fn kde_shortcut(&mut self, id: Id, shortcut: &Shortcut, live: bool) -> Result<()> {
        let rc = self.ctx.config_home.join("kglobalshortcutsrc");
        // Kaydımız zaten içindeyse dosya özgün hâlinde değildir.
        if !Id::ALL.iter().any(|i| read(&rc).contains(i.desktop_id())) {
            self.back_up(&rc)?;
        }
        if self.skip(&format!("kglobalaccel: {} → {}", id.desktop_id(), shortcut.text)) {
            return Ok(());
        }
        if live {
            if let Err(e) = self.desk.assign(id, Some(shortcut)) {
                self.warn(&e.message);
                self.warn(&format!("{} kısayolunu uygulamanın ayarlarından atayabilirsiniz.", id.label()));
            }
            return Ok(());
        }
        // Kısayol hizmetine ulaşılamıyor: sonraki oturumda okunacak dosyaya yazılır.
        let group = id.desktop_id();
        let args = ["--file", "kglobalshortcutsrc", "--group", "services", "--group", group, "--key", "_launch"];
        let mut args = args.to_vec();
        args.push(&shortcut.text);
        self.change("kwriteconfig6", &args)?;
        self.desk.remember(id);
        self.warn("Kısayol hemen etkinleşmedi. Oturumu yeniden açın ya da");
        self.warn(&format!("Sistem Ayarları → Klavye → Kısayollar → '{}' altından atayın.", id.action()));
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

    fn gnome_shortcut(&mut self, id: Id, shortcut: &Shortcut) -> Result<()> {
        let (writes, previous) = self.desk.gnome_plan(id, &shortcut.gnome)?;
        if writes.is_empty() {
            return Ok(());
        }
        for (schema, key, _, value) in &writes {
            self.skip(&format!("gsettings set {schema} {key} {value}"));
        }
        self.gnome_backup(&previous)?;
        if !self.options.dry_run {
            self.desk.gnome_commit(id, Some(shortcut), &writes)?;
            self.desk.remember(id);
        }
        Ok(())
    }

    /// dconf veritabanı ikili olduğu için değiştirilen değerler metin olarak saklanır.
    fn gnome_backup(&mut self, previous: &str) -> Result<()> {
        let next = backups(&self.ctx.paths.config_dir.join("gnome-kisayol"), BACKUP).1;
        self.write(&next, previous).map(drop)
    }

    /// Tuş birleşimine dokunmadan ad ve komutu günceller.
    fn refresh_gnome(&mut self, id: Id) -> Result<()> {
        let (mut writes, previous) = self.desk.gnome_plan(id, "")?;
        writes.retain(|(_, key, ..)| matches!(*key, "name" | "command"));
        if writes.is_empty() {
            return Ok(());
        }
        self.gnome_backup(&previous)?;
        for (schema, key, _, value) in writes {
            self.change("gsettings", &["set", &schema, key, &value])?;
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
        for id in [Id::Popup.desktop_id(), Id::Ocr.desktop_id(), APP_ID] {
            let file = self.desktop_file(id);
            if id != APP_ID && !self.options.keys {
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
        for (rel, _) in ICONS {
            self.delete(&self.icon_dir().join(rel))?;
        }
        self.refresh_icon_cache();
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
                self.remove_shortcuts(&[Id::Ocr])?; // eski sürümde yoktu
            } else {
                self.remove_shortcuts(&Id::ALL)?;
                self.remove_kwin_rule()?;
            }
            self.delete(&self.desk.state_file.clone())?;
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

    fn remove_shortcuts(&mut self, ids: &[Id]) -> Result<()> {
        if self.tool("kwriteconfig6").is_some() && self.tool("kreadconfig6").is_some() {
            let shortcuts = self.ctx.config_home.join("kglobalshortcutsrc");
            let recorded: Vec<Id> = ids.iter().copied().filter(|i| read(&shortcuts).contains(i.desktop_id())).collect();
            if !recorded.is_empty() {
                self.back_up(&shortcuts)?;
            }
            for id in ids {
                // kglobalaccel kaydı dosyaya gecikmeli yazabilir; kayıt her durumda kaldırılır.
                if !self.skip(&format!("kglobalaccel: {} kaldırılacak", id.desktop_id())) {
                    self.desk.kde_forget(*id);
                }
            }
            if !self.options.dry_run {
                self.call("kbuildsycoca6", &[], CHANGE);
            }
            for id in recorded {
                let group = id.desktop_id();
                self.try_change(
                    "kwriteconfig6",
                    &["--file", "kglobalshortcutsrc", "--group", "services", "--group", group, "--key", "_launch", "--delete"],
                );
            }
        }
        if self.tool("gsettings").is_some() {
            let list_text = self.call("gsettings", &["get", GNOME_SCHEMA, "custom-keybindings"], QUERY);
            if let Some(o) = list_text.filter(|o| o.code == Some(0)) {
                let mut list = gnome_list(&o.stdout);
                let ours = |k: &&str| ids.iter().any(|i| i.gnome_key() == *k);
                if list.iter().any(ours) {
                    self.gnome_backup(&format!("custom-keybindings={}\n", o.stdout.trim()))?;
                    list.retain(|k| !ours(k));
                    self.try_change("gsettings", &["set", GNOME_SCHEMA, "custom-keybindings", &gnome_value(&list)]);
                }
            }
        }
        Ok(())
    }

    fn remove_kwin_rule(&mut self) -> Result<()> {
        if self.tool("kwriteconfig6").is_none() || self.tool("kreadconfig6").is_none() {
            return Ok(());
        }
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
            for sub in ["bin", "state/kga", "home/.config", "home/.local/share"] {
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
            let state_dir = format!("S='{state}'\n");
            w.fake("busctl", &(state_dir.clone() + include_str!("../tests/data/fake-busctl.sh")));
            w.fake("gsettings", &(state_dir + include_str!("../tests/data/fake-gsettings.sh")));
            std::os::unix::fs::symlink(w.at("state/log"), w.at("log")).unwrap();
            for name in ["kbuildsycoca6", "dbus-send", "qdbus6", "notify-send", "xclip"] {
                w.fake(name, &logged);
            }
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
            let _ = fs::remove_file(self.at("state/log"));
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
                    } else if path.file_name() != Some(OsStr::new("log")) {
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
    const SVG_REL: &str = "home/.local/share/icons/hicolor/scalable/apps/dev.berkay.translate_app.svg";
    const PNG_REL: &str = "home/.local/share/icons/hicolor/256x256/apps/dev.berkay.translate_app.png";
    const OCR_REL: &str = "home/.local/share/applications/dev.berkay.translate-ocr.desktop";
    const POPUP_KEYS: &str = "state/kga/dev.berkay.translate-popup.desktop";
    const OCR_KEYS: &str = "state/kga/dev.berkay.translate-ocr.desktop";
    const APP_REL: &str = "home/.local/share/applications/dev.berkay.translate_app.desktop";
    const KWIN_REL: &str = "home/.config/kwinrulesrc";
    const OTHER_RULES: &str = "[General]\nOrder=abc,def\ncount=2\n[abc]\nDescription=Başka kural\nabove=true\n[def]\ntitle=x\n";

    #[test]
    fn options_and_shortcuts() {
        let o = parse_options(&["--shortcut", "Ctrl+Alt+y", "--no-service", "--dry-run"]).unwrap();
        assert_eq!((o.service, o.keys, o.dry_run, o.remove), (false, true, true, false));
        assert_eq!((o.shortcut.unwrap().text.as_str(), o.ocr_shortcut), ("Ctrl+Alt+Y", None));
        let o = parse_options(&["--ocr-shortcut=Meta+F2"]).unwrap();
        assert_eq!((o.shortcut, o.ocr_shortcut.unwrap().text.as_str()), (None, "Meta+F2"));
        assert!(parse_options(&["--shortcut", "Shift+Q"]).is_err() && parse_options(&["--dry-run=1"]).is_err());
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
        for icon in [SVG_REL, PNG_REL] {
            assert!(w.has(icon), "{icon}");
        }
        assert!(w.get(POPUP_REL).contains("\nIcon=dev.berkay.translate_app\n"));
        assert!(!w.has(APP_REL), "arayüz yokken menü girdisi yazılmaz");
        let rules = w.get(KWIN_REL);
        assert!(rules.contains("[General]\nOrder=abc,def,translate-popup\ncount=2\n[abc]\nDescription=Başka kural\nabove=true\n[def]\ntitle=x\n"), "{rules}");
        assert!(rules.contains("[translate-popup]\nDescription=Çeviri Popup\n") && rules.contains("noborderrule=2"));
        assert_eq!(w.get("home/.config/kwinrulesrc.translate-yedek"), OTHER_RULES);
        assert_eq!(w.get("home/.config/kglobalshortcutsrc.translate-yedek"), "[kwin]\nx=y\n");
        let log = w.log();
        for call in ["daemon-reload", "reenable translate.service", "restart --no-block translate.service", "4 dev.berkay.translate-popup.desktop _launch Seçimi Çevir Seçimi Çevir 1 1 134217809 6",
            "4 dev.berkay.translate-ocr.desktop _launch Ekrandan Çevir Ekrandan Çevir 1 1 167772241 6", "dbus-send"] {
            assert!(log.contains(call), "{call}\n{log}");
        }
        assert!(!log.contains("kwriteconfig6 --file kglobalshortcutsrc"), "{log}");
        assert_eq!(w.stops.get(), 1);

        w.put("state/fragment", &w.at(UNIT_REL).display().to_string());
        let before = w.snapshot();
        w.ok(&[]);
        assert_eq!(w.snapshot(), before);
        let log = w.log();
        for call in ["daemon-reload", "--user enable", "reenable", "kwriteconfig6", "setShortcutKeys"] {
            assert!(!log.contains(call), "{call}\n{log}");
        }
        assert_eq!(w.stops.get(), 1, "çalışan servis durdurulmaz");

        w.ok(&["--remove"]);
        assert!(!w.has(UNIT_REL) && !w.has(POPUP_REL) && !w.has(OCR_REL));
        assert!(!w.has(SVG_REL) && !w.has(PNG_REL));
        assert!(!w.has(POPUP_KEYS) && !w.has(OCR_KEYS) && !w.has("home/.config/translate/shortcuts.json"));
        let rules = w.get(KWIN_REL);
        assert!(rules.contains("Order=abc,def\n") && rules.contains("Description=Başka kural"), "{rules}");
        assert!(!rules.contains("Çeviri Popup") && !rules.contains("noborder"), "{rules}");
        let log = w.log();
        assert!(log.contains("disable --now translate.service") && log.contains("unregister"), "{log}");
        w.ok(&["--remove"]);
        assert!(!w.log().contains("kwriteconfig6"));
    }

    #[test]
    fn rerun_keeps_user_choice_and_taken_shortcuts_are_left_alone() {
        let w = World::new("KDE");
        w.put("state/foreign", "167772241|Yakala|spectacle|Spectacle\n"); // Alt+Shift+Q
        let out = w.ok(&["--no-service"]);
        assert!(out.contains("Alt+Shift+Q kısayolunu “Spectacle” kullanıyor (Yakala)"), "{out}");
        assert!(w.has(OCR_REL) && !w.has(OCR_KEYS) && w.get("state/foreign").contains("Spectacle"));
        assert_eq!(w.get(POPUP_KEYS).trim(), "134217809");

        // Arayüzden değişen ve silinen kısayollar varsayılana dönmez.
        w.put(POPUP_KEYS, "201326681\n");
        w.ok(&["--no-service"]);
        assert_eq!(w.get(POPUP_KEYS).trim(), "201326681");
        w.put(POPUP_KEYS, "\n");
        w.ok(&["--no-service"]);
        assert_eq!(w.get(POPUP_KEYS).trim(), "");
        // Çakışma yüzünden atanamamış olan, tuş boşalınca atanır.
        w.put("state/foreign", "134217815|Aç|baska|Başka\n"); // Alt+W
        w.ok(&["--no-service"]);
        assert_eq!(w.get(OCR_KEYS).trim(), "167772241");
        // Açıkça verilen seçenek uygulanır; doluysa eskisi korunur.
        w.ok(&["--no-service", "--shortcut", "Meta+T", "--ocr-shortcut=Alt+W"]);
        assert_eq!((w.get(POPUP_KEYS).trim(), w.get(OCR_KEYS).trim()), ("268435540", "167772241"));
        w.ok(&["--no-service", "--shortcut=Alt+Shift+Q"]);
        assert_eq!(w.get(POPUP_KEYS).trim(), "268435540", "iki eylem aynı tuşu alamaz");
        // Eski kurulum: kayıt dosyası yokken var olan kısayol korunur.
        fs::remove_file(w.at("home/.config/translate/shortcuts.json")).unwrap();
        w.ok(&["--no-service"]);
        assert_eq!(w.get(POPUP_KEYS).trim(), "268435540");
    }

    #[test]
    fn old_kwin_format_and_shortcut_fallback() {
        let w = World::new("KDE");
        w.put(KWIN_REL, "[General]\ncount=1\nrules=abc\n");
        w.put("state/down", "");
        let out = w.ok(&["--no-service", "--shortcut=Meta+T"]);
        assert!(out.contains("Kısayol hemen etkinleşmedi"), "{out}");
        assert!(w.get(KWIN_REL).contains("count=2\nrules=abc,translate-popup\n"), "{}", w.get(KWIN_REL));
        assert!(!w.get(KWIN_REL).contains("Order="));
        assert!(w.get("home/.config/kglobalshortcutsrc").contains("[services][dev.berkay.translate-popup.desktop]\n_launch=Meta+T"));
        let rc = w.get("home/.config/kglobalshortcutsrc");
        assert!(rc.contains("[services][dev.berkay.translate-ocr.desktop]\n_launch=Alt+Shift+Q"), "{rc}");
        w.ok(&["--no-service"]);
        assert_eq!(w.get("home/.config/kglobalshortcutsrc"), rc, "yeniden çalıştırma kısayolu değiştirmez");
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
        assert_eq!(w.get(&list), format!("['/baska/', '{}', '{}']\n", Id::Popup.gnome_key(), Id::Ocr.gnome_key()));
        let log = w.log();
        assert!(log.contains("binding '<Alt>q'") && log.contains(&format!("command '{} popup'", w.exe.display())), "{log}");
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
        assert!(!w.has(SVG_REL), "simge pakettedir");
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
            let writes = ["daemon-reload", "enable translate", "restart", "disable", "kwriteconfig6", "gsettings set", "setShortcutKeys", "doRegister", "unregister", "dbus-send", "kbuildsycoca6"];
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

    /// Geçişte KWin eski komutu bellekte tutuyordu: dosya kaldırılıp yenilenmeli, kullanıcının tuşu korunmalı.
    #[test]
    fn kde_command_is_reloaded_when_it_changes() {
        let w = World::new("KDE");
        w.node_install();
        w.put("state/kga/dev.berkay.translate-popup.desktop", "134217815\n"); // Alt+W
        w.ok(&["--no-service"]);
        let log = w.log();
        let at = |needle: &str| log.find(needle).unwrap_or_else(|| panic!("{needle}\n{log}"));
        let register = at("doRegister as 4 dev.berkay.translate-popup.desktop");
        assert!(log[..register].matches("kbuildsycoca6").count() >= 2, "{log}");
        assert!(w.get(POPUP_REL).contains(&format!("Exec={} popup", w.exe.display())));
        assert_eq!(w.get("state/kga/dev.berkay.translate-popup.desktop").trim(), "134217815");
        w.ok(&["--no-service"]);
        assert!(!w.log().contains("doRegister as 4 dev.berkay.translate-popup.desktop"), "değişmeyen komut yenilenmez");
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
        let out = w.ok(&[]);
        assert!(out.contains("daemon-reexec") && out.contains("HENÜZ BAŞLAMADI") && !out.contains("Kurulum tamam"), "{out}");
        fs::remove_file(w.at("bin/systemctl")).unwrap();
        assert!(w.run(&[]).0.unwrap_err().message.contains("--no-service"));
        assert!(w.ok(&["--no-service"]).contains("Kurulum tamam"));
    }

    #[test]
    fn embedded_icon_matches_packaging() {
        assert_eq!(fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../packaging/assets/dev.berkay.translate_app.svg")).unwrap(), ICONS[0].1);
    }

    #[test]
    fn pack_hint_disappears_when_installed() {
        let w = World::new("");
        w.put("home/.config/translate/packs.json", r#"{"packs":[{"id":"en-tr"}]}"#);
        assert!(!w.ok(&["--no-service"]).contains("packs install"));
    }
}
