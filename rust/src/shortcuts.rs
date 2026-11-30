//! Masaüstü kısayolları: okuma, çakışma denetimi ve değiştirme (KDE KGlobalAccel, GNOME gsettings).
//! HTTP API ve `translate-cli setup` aynı kodu kullanır.
//!
//! Başka bir uygulamanın kısayolu hiçbir yolla alınmaz ya da silinmez; doluysa 409 döner.
//! Dış komutlar yalnız `Desk::path` içinde aranır; testler böylece gerçek araçlara hiç dokunmaz.
use crate::{
    error::{AppError, Result},
    events::EventBus,
    jsonfile::{read_json, write_json_atomic},
    paths::Paths,
    platform::{self, Output},
    setup::{desktop_quote, gnome_list, gnome_value, shell_quote, unquote, DESKTOP_MARKER},
};
use serde_json::{json, Map, Value};
use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub(crate) const QUERY: Duration = Duration::from_secs(10);
pub(crate) const CHANGE: Duration = Duration::from_secs(20);

const APP: &str = "Çeviri";
const META: u32 = 0x1000_0000;
const ALT: u32 = 0x0800_0000;
const CTRL: u32 = 0x0400_0000;
const SHIFT: u32 = 0x0200_0000;
/// Yazım sırası (Qt'nin taşınabilir biçimiyle aynı).
const MODIFIERS: [(u32, &str, &str); 4] =
    [(META, "Meta", "<Super>"), (CTRL, "Ctrl", "<Control>"), (ALT, "Alt", "<Alt>"), (SHIFT, "Shift", "<Shift>")];
const KEY_MASK: u32 = 0x01FF_FFFF;
const F1: u32 = 0x0100_0030;

/// (ad, Qt kodu, GNOME keysym). İlk ad gösterimde, hepsi okumada kullanılır.
const KEYS: [(&str, u32, &str); 62] = [
    ("Space", 0x20, "space"),
    ("Esc", 0x0100_0000, "Escape"),
    ("Escape", 0x0100_0000, "Escape"),
    ("Tab", 0x0100_0001, "Tab"),
    ("Backtab", 0x0100_0002, "ISO_Left_Tab"),
    ("Backspace", 0x0100_0003, "BackSpace"),
    ("Return", 0x0100_0004, "Return"),
    ("Enter", 0x0100_0005, "KP_Enter"),
    ("Ins", 0x0100_0006, "Insert"),
    ("Insert", 0x0100_0006, "Insert"),
    ("Del", 0x0100_0007, "Delete"),
    ("Delete", 0x0100_0007, "Delete"),
    ("Pause", 0x0100_0008, "Pause"),
    ("Print", 0x0100_0009, "Print"),
    ("Home", 0x0100_0010, "Home"),
    ("End", 0x0100_0011, "End"),
    ("Left", 0x0100_0012, "Left"),
    ("Up", 0x0100_0013, "Up"),
    ("Right", 0x0100_0014, "Right"),
    ("Down", 0x0100_0015, "Down"),
    ("PgUp", 0x0100_0016, "Page_Up"),
    ("PageUp", 0x0100_0016, "Page_Up"),
    ("PgDown", 0x0100_0017, "Page_Down"),
    ("PageDown", 0x0100_0017, "Page_Down"),
    ("Menu", 0x0100_0055, "Menu"),
    ("Volume Down", 0x0100_0070, "XF86AudioLowerVolume"),
    ("Volume Mute", 0x0100_0071, "XF86AudioMute"),
    ("Volume Up", 0x0100_0072, "XF86AudioRaiseVolume"),
    ("Media Play", 0x0100_0080, "XF86AudioPlay"),
    ("Plus", 0x2B, "plus"),
    ("!", 0x21, "exclam"),
    ("\"", 0x22, "quotedbl"),
    ("#", 0x23, "numbersign"),
    ("$", 0x24, "dollar"),
    ("%", 0x25, "percent"),
    ("&", 0x26, "ampersand"),
    ("'", 0x27, "apostrophe"),
    ("(", 0x28, "parenleft"),
    (")", 0x29, "parenright"),
    ("*", 0x2A, "asterisk"),
    (",", 0x2C, "comma"),
    ("-", 0x2D, "minus"),
    (".", 0x2E, "period"),
    ("/", 0x2F, "slash"),
    (":", 0x3A, "colon"),
    (";", 0x3B, "semicolon"),
    ("<", 0x3C, "less"),
    ("=", 0x3D, "equal"),
    (">", 0x3E, "greater"),
    ("?", 0x3F, "question"),
    ("@", 0x40, "at"),
    ("[", 0x5B, "bracketleft"),
    ("\\", 0x5C, "backslash"),
    ("]", 0x5D, "bracketright"),
    ("^", 0x5E, "asciicircum"),
    ("_", 0x5F, "underscore"),
    ("`", 0x60, "grave"),
    ("{", 0x7B, "braceleft"),
    ("|", 0x7C, "bar"),
    ("}", 0x7D, "braceright"),
    ("~", 0x7E, "asciitilde"),
    ("PrintScreen", 0x0100_0009, "Print"),
];

/// (büyük, küçük, GNOME keysym)
const TURKISH: [(char, char, &str); 5] =
    [('Ç', 'ç', "ccedilla"), ('Ğ', 'ğ', "gbreve"), ('Ö', 'ö', "odiaeresis"), ('Ş', 'ş', "scedilla"), ('Ü', 'ü', "udiaeresis")];

/// Pek çok uygulamanın kendi içinde kullandığı birleşimler; sistemde kayıtlı olmadıkları için ayrıca bilinmeleri gerekir.
const COMMON: [(&str, &str); 28] = [
    ("Ctrl+A", "Tümünü seç"),
    ("Ctrl+C", "Kopyala"),
    ("Ctrl+V", "Yapıştır"),
    ("Ctrl+X", "Kes"),
    ("Ctrl+Z", "Geri al"),
    ("Ctrl+Y", "Yinele"),
    ("Ctrl+Shift+Z", "Yinele"),
    ("Ctrl+Shift+C", "Kopyala (uçbirim)"),
    ("Ctrl+Shift+V", "Yapıştır (uçbirim)"),
    ("Ctrl+S", "Kaydet"),
    ("Ctrl+O", "Aç"),
    ("Ctrl+N", "Yeni"),
    ("Ctrl+P", "Yazdır"),
    ("Ctrl+F", "Bul"),
    ("Ctrl+H", "Değiştir"),
    ("Ctrl+L", "Adres çubuğu"),
    ("Ctrl+B", "Kalın"),
    ("Ctrl+I", "İtalik"),
    ("Ctrl+U", "Altı çizili"),
    ("Ctrl+R", "Yenile"),
    ("Ctrl+T", "Yeni sekme"),
    ("Ctrl+Shift+T", "Kapatılan sekmeyi aç"),
    ("Ctrl+W", "Sekmeyi kapat"),
    ("Ctrl+Q", "Uygulamadan çık"),
    ("Ctrl+Tab", "Sonraki sekme"),
    ("Alt+F4", "Pencereyi kapat"),
    ("Alt+Tab", "Pencereler arasında geçiş"),
    ("Ctrl+Alt+T", "Uçbirim aç"),
];

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(400, "invalid_shortcut", message)
}

fn taken(message: impl Into<String>) -> AppError {
    AppError::new(409, "shortcut_conflict", message)
}

fn failed(message: impl Into<String>) -> AppError {
    AppError::new(500, "shortcut_failed", message)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shortcut {
    /// Düzenlenmiş yazım, ör. `Alt+Shift+Q`.
    pub text: String,
    /// Qt tuş kodu (değiştiriciler | tuş).
    pub qt: u32,
    /// GNOME biçimi, ör. `<Super><Alt>t`.
    pub gnome: String,
}

fn key_name(code: u32) -> Option<String> {
    if (F1..F1 + 35).contains(&code) {
        return Some(format!("F{}", code - F1 + 1));
    }
    KEYS.iter()
        .find(|(_, c, _)| *c == code)
        .map(|(name, ..)| name.to_string())
        .or_else(|| char::from_u32(code).filter(|c| code > 0x20 && code < 0x0100_0000 && !c.is_control()).map(String::from))
}

fn key_sym(code: u32) -> Option<String> {
    if let Some((.., sym)) = TURKISH.iter().find(|(up, ..)| u32::from(*up) == code) {
        return Some(sym.to_string());
    }
    KEYS.iter()
        .find(|(_, c, _)| *c == code)
        .map(|(.., sym)| sym.to_string())
        .or_else(|| key_name(code).map(|n| if n.len() == 1 { n.to_ascii_lowercase() } else { n }))
}

fn qt_text(qt: u32) -> Option<String> {
    let mut text: String = MODIFIERS.iter().filter(|(bit, ..)| qt & bit != 0).map(|(_, name, _)| format!("{name}+")).collect();
    text.push_str(&key_name(qt & KEY_MASK)?);
    Some(text)
}

impl Shortcut {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let bad = || invalid(format!("Geçersiz kısayol: {text} (ör. Alt+Q, Ctrl+Alt+Y, Meta+F2)"));
        let (mut mods, mut key) = (0u32, None);
        // "Alt++" → "Alt+Plus": ayırıcıyla aynı olan tuş.
        let spelled = match text.trim().strip_suffix("++") {
            Some(head) => format!("{head}+Plus"),
            None => text.to_string(),
        };
        for part in spelled.split('+') {
            let part = part.trim();
            let lower = part.to_lowercase();
            let modifier = match lower.as_str() {
                "meta" | "super" | "win" => META,
                "ctrl" | "control" => CTRL,
                "alt" => ALT,
                "shift" => SHIFT,
                _ => 0,
            };
            if modifier != 0 {
                if mods & modifier != 0 {
                    return Err(bad());
                }
                mods |= modifier;
                continue;
            }
            if key.is_some() {
                return Err(bad());
            }
            let function = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n));
            let mut chars = part.chars();
            let code = if let Some(n) = function {
                F1 + n - 1
            } else if let Some((_, code, _)) = KEYS.iter().find(|(name, ..)| name.eq_ignore_ascii_case(part)) {
                *code
            } else {
                match (chars.next(), chars.next()) {
                    (Some(c), None) if c.is_ascii_alphanumeric() => u32::from(c.to_ascii_uppercase()),
                    // Türkçe klavye: noktalı/noktasız i tek bir "I" tuşudur; diğer harflerin Qt kodu büyük harfidir.
                    (Some('ı' | 'İ'), None) => u32::from('I'),
                    (Some(c), None) if TURKISH.iter().any(|(up, low, _)| c == *up || c == *low) => {
                        TURKISH.iter().find(|(up, low, _)| c == *up || c == *low).map_or(0, |(up, ..)| u32::from(*up))
                    }
                    _ => return Err(bad()),
                }
            };
            key = Some(code);
        }
        Self::from_qt(mods | key.ok_or_else(bad)?).ok_or_else(bad)
    }

    fn from_qt(qt: u32) -> Option<Self> {
        let mut gnome: String = MODIFIERS.iter().filter(|(bit, ..)| qt & bit != 0).map(|(.., name)| *name).collect();
        gnome.push_str(&key_sym(qt & KEY_MASK)?);
        Some(Self { text: qt_text(qt)?, qt, gnome })
    }

    /// Sistem kısayolu olmaya uygun mu? Yazı yazmayı bozacak birleşimler reddedilir.
    pub(crate) fn validate(self) -> Result<Self> {
        let typing = !(F1..F1 + 35).contains(&(self.qt & KEY_MASK));
        if self.qt & (META | CTRL | ALT) == 0 && (typing || self.qt & SHIFT == 0) {
            return Err(invalid(format!("Geçersiz kısayol: {} (Ctrl, Alt ya da Meta içermeli; ör. Alt+Q)", self.text)));
        }
        Ok(self)
    }

    pub(crate) fn warning(&self) -> Option<String> {
        let (_, what) = COMMON.iter().find(|(keys, _)| *keys == self.text)?;
        Some(format!("{} birçok uygulamada “{what}” için kullanılır; atanırsa o uygulamalarda çalışmaz.", self.text))
    }
}

/// GNOME hızlandırıcısı → (değiştiriciler, küçük harfli tuş adı).
fn parse_accel(accel: &str) -> Option<(u32, String)> {
    let (mut mods, mut rest) = (0, accel.trim());
    while let Some((name, tail)) = rest.strip_prefix('<').and_then(|r| r.split_once('>')) {
        mods |= match name.to_ascii_lowercase().as_str() {
            "super" | "mod4" | "meta" => META,
            "control" | "ctrl" | "primary" | "ctl" => CTRL,
            "alt" | "mod1" => ALT,
            "shift" | "shft" => SHIFT,
            _ => return None,
        };
        rest = tail;
    }
    (!rest.is_empty() && rest != "disabled").then(|| (mods, rest.to_lowercase()))
}

fn accel_text(accel: &str) -> String {
    let Some((mods, key)) = parse_accel(accel) else { return String::new() };
    let code = KEYS.iter().find(|(.., sym)| sym.eq_ignore_ascii_case(&key)).map(|(_, code, _)| *code);
    let parsed = code.and_then(|c| qt_text(mods | c)).or_else(|| {
        let plain = Shortcut::parse(&key).ok()?;
        qt_text(mods | plain.qt)
    });
    parsed.unwrap_or_else(|| accel.trim().to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Id {
    Popup,
    Ocr,
}

impl Id {
    pub(crate) const ALL: [Self; 2] = [Self::Popup, Self::Ocr];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Popup => "popup",
            Self::Ocr => "ocr",
        }
    }

    /// `translate-cli` alt komutu.
    pub(crate) fn command(self) -> &'static str {
        self.name()
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Popup => "Seçimi çevir",
            Self::Ocr => "Ekrandan çevir",
        }
    }

    pub(crate) fn default_keys(self) -> &'static str {
        match self {
            Self::Popup => "Alt+Q",
            Self::Ocr => "Alt+Shift+Q",
        }
    }

    /// KDE bileşeni ve .desktop dosyasının adı.
    pub(crate) fn desktop_id(self) -> &'static str {
        match self {
            Self::Popup => "dev.berkay.translate-popup.desktop",
            Self::Ocr => "dev.berkay.translate-ocr.desktop",
        }
    }

    /// KDE'de görünen eylem adı.
    pub(crate) fn action(self) -> &'static str {
        match self {
            Self::Popup => "Seçimi Çevir",
            Self::Ocr => "Ekrandan Çevir",
        }
    }

    fn comment(self) -> &'static str {
        match self {
            Self::Popup => "Seçili metni çevirip popup gösterir",
            Self::Ocr => "Ekrandan seçilen bölgedeki metni çevirir",
        }
    }

    pub(crate) fn gnome_key(self) -> &'static str {
        match self {
            Self::Popup => "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/translate/",
            Self::Ocr => "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/translate-ocr/",
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Popup => Self::Ocr,
            Self::Ocr => Self::Popup,
        }
    }

    fn from_name(name: &str) -> Result<Self> {
        Self::ALL.into_iter().find(|i| i.name() == name).ok_or_else(|| AppError::not_found("Böyle bir kısayol yok"))
    }

    pub(crate) fn desktop_entry(self, cli: &Path) -> Result<String> {
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec={} {}\nIcon=dev.berkay.translate_app\n\
             NoDisplay=true\nStartupNotify=false\nX-KDE-GlobalAccel-CommandShortcut=true\n{DESKTOP_MARKER}\n",
            self.action(),
            self.comment(),
            desktop_quote(cli)?,
            self.command(),
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Conflict {
    pub app: String,
    pub action: String,
}

impl Conflict {
    fn own(id: Id) -> Self {
        Self { app: APP.into(), action: id.label().into() }
    }

    pub(crate) fn message(&self, keys: &str) -> String {
        format!("{keys} kısayolunu “{}” kullanıyor ({}). Başka bir kısayol seçin.", self.app, self.action)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Kde,
    Gnome,
    Other,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Kde => "kde",
            Self::Gnome => "gnome",
            Self::Other => "other",
        }
    }
}

pub(crate) const GNOME_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
/// (şema, çakışmada görünen ad)
const GNOME_SCHEMAS: [(&str, &str); 5] = [
    (GNOME_SCHEMA, "GNOME"),
    ("org.gnome.desktop.wm.keybindings", "GNOME pencere yöneticisi"),
    ("org.gnome.shell.keybindings", "GNOME Shell"),
    ("org.gnome.mutter.keybindings", "Mutter"),
    ("org.gnome.mutter.wayland.keybindings", "Mutter"),
];

/// Kısayolların yaşadığı masaüstü.
#[derive(Debug, Clone)]
pub(crate) struct Desk {
    pub path: OsString,
    /// `XDG_CURRENT_DESKTOP`.
    pub desktop: String,
    pub config_home: PathBuf,
    pub data_home: PathBuf,
    /// Kısayolun çalıştıracağı kalıcı yol.
    pub cli: PathBuf,
    /// Kısayolu daha önce atanmış eylemlerin kaydı: setup, kullanıcının sildiği kısayolu geri getirmesin.
    pub state_file: PathBuf,
}

impl Desk {
    pub(crate) fn kind(&self) -> Kind {
        let named = |name| self.desktop.split(':').any(|d| d.eq_ignore_ascii_case(name));
        if named("KDE") {
            Kind::Kde
        } else if named("GNOME") || self.desktop.contains("GNOME") {
            Kind::Gnome
        } else {
            Kind::Other
        }
    }

    pub(crate) fn tool(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(&self.path)
            .filter(|d| d.is_absolute())
            .map(|d| d.join(name))
            .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
    }

    /// Araç yoksa `None`.
    pub(crate) fn call(&self, name: &str, args: &[&str], timeout: Duration) -> Option<Output> {
        let tool = self.tool(name)?;
        platform::run(tool.to_str()?, args, timeout, None).ok().flatten()
    }

    fn done(&self, name: &str, args: &[&str], timeout: Duration) -> Option<String> {
        self.call(name, args, timeout).filter(|o| o.code == Some(0)).map(|o| o.stdout)
    }

    pub(crate) fn manual_hint(&self, id: Id) -> String {
        let cli = shell_quote(&self.cli).unwrap_or_else(|_| "translate-cli".into());
        format!("{cli} {}", id.command())
    }

    /// Desteklenmiyorsa nedeni.
    pub(crate) fn unsupported(&self) -> Option<String> {
        let tool = match self.kind() {
            Kind::Kde => "busctl",
            Kind::Gnome => "gsettings",
            Kind::Other => {
                return Some(format!(
                    "Bu masaüstünde kısayollar uygulamadan yönetilemiyor. Masaüstü ayarlarından şu komutları ekleyin: {}, {}",
                    self.manual_hint(Id::Popup),
                    self.manual_hint(Id::Ocr)
                ))
            }
        };
        self.tool(tool).is_none().then(|| format!("Kısayolları yönetmek için gereken '{tool}' komutu bulunamadı."))
    }

    /// Etkin kısayolun metni; atanmamışsa boş. Okunamazsa 501.
    pub(crate) fn keys(&self, id: Id) -> Result<String> {
        match self.kind() {
            Kind::Kde => {
                let keys = self.kde_keys(id)?;
                let Some(sequence) = keys.first() else { return Ok(String::new()) };
                Ok(sequence.iter().map(|k| qt_text(*k).unwrap_or_else(|| format!("0x{k:X}"))).collect::<Vec<_>>().join(", "))
            }
            Kind::Gnome => {
                if !self.gnome_custom()?.iter().any(|k| k == id.gnome_key()) {
                    return Ok(String::new());
                }
                Ok(accel_text(&self.gnome_get(&gnome_schema(id.gnome_key()), "binding")?))
            }
            Kind::Other => Err(unreachable_desktop()),
        }
    }

    /// Kısayolu `id` dışında kullanan.
    pub(crate) fn conflict(&self, id: Id, shortcut: &Shortcut) -> Result<Option<Conflict>> {
        match self.kind() {
            Kind::Kde => self.kde_conflict(id, shortcut),
            Kind::Gnome => self.gnome_conflict(id, shortcut),
            Kind::Other => Err(unreachable_desktop()),
        }
    }

    /// Kısayolu atar (`None`: kaldırır). Başarısızlıkta eski durum geri getirilir.
    pub(crate) fn assign(&self, id: Id, shortcut: Option<&Shortcut>) -> Result<()> {
        if let Some(s) = shortcut {
            if let Some(c) = self.conflict(id, s)? {
                return Err(taken(c.message(&s.text)));
            }
        }
        match self.kind() {
            Kind::Kde => self.kde_assign(id, shortcut)?,
            Kind::Gnome => {
                let (writes, _) = self.gnome_plan(id, shortcut.map_or("", |s| s.gnome.as_str()))?;
                self.gnome_commit(id, shortcut, &writes)?;
            }
            Kind::Other => return Err(unreachable_desktop()),
        }
        self.remember(id);
        Ok(())
    }

    // ── atama kaydı ──

    fn state(&self) -> Map<String, Value> {
        match read_json(&self.state_file) {
            Ok(Some(Value::Object(m))) => m,
            _ => Map::new(),
        }
    }

    /// Bu masaüstünde kısayol daha önce atandı mı (sonradan silinmiş olsa da)?
    pub(crate) fn remembered(&self, id: Id) -> bool {
        let state = self.state();
        state.get(self.kind().name()).and_then(Value::as_array).is_some_and(|l| l.iter().any(|v| v == id.name()))
    }

    pub(crate) fn remember(&self, id: Id) {
        if self.remembered(id) {
            return;
        }
        let mut state = self.state();
        let list = state.entry(self.kind().name()).or_insert_with(|| json!([]));
        match list.as_array_mut() {
            Some(l) => l.push(id.name().into()),
            None => *list = json!([id.name()]),
        }
        if let Err(e) = write_json_atomic(&self.state_file, &state) {
            eprintln!("[kısayol] {} yazılamadı: {e}", self.state_file.display());
        }
    }

    // ── .desktop ──

    pub(crate) fn desktop_file(&self, id: Id) -> PathBuf {
        self.data_home.join("applications").join(id.desktop_id())
    }

    /// Yoksa yazar; yazdıysa `true`. Var olan dosya setup'ındır, dokunulmaz.
    fn ensure_desktop_file(&self, id: Id) -> Result<bool> {
        let file = self.desktop_file(id);
        if file.symlink_metadata().is_ok() {
            return Ok(false);
        }
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&file, id.desktop_entry(&self.cli)?)?;
        Ok(true)
    }

    // ── KDE ──

    fn kglobalaccel(&self, method: &[&str]) -> Option<Value> {
        let mut args = vec!["--user", "--json=short", "call", "org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel"];
        args.extend_from_slice(method);
        let out = self.done("busctl", &args, QUERY)?;
        if out.trim().is_empty() {
            return Some(Value::Null); // yanıtı olmayan yöntem
        }
        serde_json::from_str::<Value>(&out).ok()?.get_mut("data")?.get_mut(0).map(Value::take)
    }

    /// Etkin tuş dizileri (her biri en çok 4 vuruş).
    fn kde_keys(&self, id: Id) -> Result<Vec<Vec<u32>>> {
        let reply = self.kglobalaccel(&["shortcutKeys", "as", "4", id.desktop_id(), "_launch", id.action(), id.action()]);
        reply.as_ref().and_then(sequences).ok_or_else(unreachable_desktop)
    }

    /// D-Bus'ta kayıtlı olmayan bileşenler için yapılandırma dosyasındaki metin.
    pub(crate) fn kde_saved_keys(&self, id: Id) -> Option<String> {
        rc_entries(&self.kde_rc())
            .into_iter()
            .find(|e| e.component == id.desktop_id() && e.action == "_launch")
            .and_then(|e| e.keys.into_iter().next())
    }

    fn kde_rc(&self) -> String {
        fs::read(self.config_home.join("kglobalshortcutsrc"))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    }

    fn kde_conflict(&self, id: Id, shortcut: &Shortcut) -> Result<Option<Conflict>> {
        let code = shortcut.qt.to_string();
        // 0: aynı · 1: bununla başlayan · 2: bunun başı olan diziler
        for mode in ["0", "1", "2"] {
            let reply = self.kglobalaccel(&["globalShortcutsByKey", "(ai)(i)", "1", &code, mode]).ok_or_else(unreachable_desktop)?;
            let rows = reply.as_array().ok_or_else(unreachable_desktop)?;
            for row in rows {
                let field = |i: usize| row.get(i).and_then(Value::as_str).unwrap_or_default();
                let either = |a: usize, b: usize| if field(a).is_empty() { field(b) } else { field(a) }.to_string();
                if field(2) == id.other().desktop_id() {
                    return Ok(Some(Conflict::own(id.other())));
                }
                if field(2) != id.desktop_id() {
                    return Ok(Some(Conflict { app: either(3, 2), action: either(1, 0) }));
                }
            }
        }
        // Çalışmayan bileşenler yalnız dosyadadır. Çalışanlarınki gecikmeli yazıldığından bayat olabilir; onlar atlanır.
        let loaded = self.kglobalaccel(&["allMainComponents"]).ok_or_else(unreachable_desktop)?;
        let loaded: Vec<&str> =
            loaded.as_array().into_iter().flatten().filter_map(|c| c.get(0)?.as_str()).chain([id.desktop_id()]).collect();
        Ok(self.rc_conflict(id, shortcut, &loaded))
    }

    /// Yalnız yapılandırma dosyasına göre çakışma (`skip` bileşenleri dışında).
    pub(crate) fn rc_conflict(&self, id: Id, shortcut: &Shortcut, skip: &[&str]) -> Option<Conflict> {
        let same = |keys: &String| Shortcut::parse(keys).is_ok_and(|s| s.qt == shortcut.qt);
        let entry = rc_entries(&self.kde_rc())
            .into_iter()
            .find(|e| e.component != id.desktop_id() && !skip.contains(&e.component.as_str()) && e.keys.iter().any(same))?;
        if entry.component == id.other().desktop_id() {
            return Some(Conflict::own(id.other()));
        }
        Some(Conflict { app: entry.app, action: entry.label })
    }

    fn kde_set(&self, id: Id, keys: &[Vec<u32>]) -> Option<Vec<Vec<u32>>> {
        let count = keys.len().to_string();
        let mut args: Vec<String> =
            ["setShortcutKeys", "asa(ai)u", "4", id.desktop_id(), "_launch", id.action(), id.action(), &count].map(String::from).into();
        for sequence in keys {
            args.push(sequence.len().to_string());
            args.extend(sequence.iter().map(u32::to_string));
        }
        // SetPresent | NoAutoloading: NoAutoloading olmadan var olan kısayol değişmez.
        args.push("6".into());
        sequences(&self.kglobalaccel(&args.iter().map(String::as_str).collect::<Vec<_>>())?)
    }

    fn kde_unregister(&self, id: Id) {
        self.kglobalaccel(&["unregister", "ss", id.desktop_id(), "_launch"]);
    }

    /// Kaldırma: kısayol ve kayıt silinir.
    pub(crate) fn kde_forget(&self, id: Id) {
        self.kde_set(id, &[]);
        self.kde_unregister(id);
    }

    fn kde_assign(&self, id: Id, shortcut: Option<&Shortcut>) -> Result<()> {
        let want: Vec<Vec<u32>> = shortcut.iter().map(|s| vec![s.qt]).collect();
        let created = shortcut.is_some() && self.ensure_desktop_file(id)?;
        if created {
            // kglobalaccel, .desktop servisini KService önbelleğinde görmeden kısayolu kabul etmez.
            self.call("kbuildsycoca6", &[], CHANGE);
        }
        let undo_file = || {
            if created {
                let _ = fs::remove_file(self.desktop_file(id));
                self.call("kbuildsycoca6", &[], CHANGE);
            }
        };
        let registered = self.kglobalaccel(&["doRegister", "as", "4", id.desktop_id(), "_launch", id.action(), id.action()]);
        let old = match registered.ok_or_else(unreachable_desktop).and_then(|_| self.kde_keys(id)) {
            Ok(old) => old,
            Err(e) => {
                undo_file();
                return Err(e);
            }
        };
        if old == want {
            return Ok(());
        }
        // Yanıt zaman aşımına uğrasa da değişiklik yapılmış olabilir; gerçek durum ayrıca okunur.
        self.kde_set(id, &want);
        let error = match self.kde_keys(id) {
            Ok(now) if now == want => match shortcut.map_or(Ok(None), |s| self.kde_conflict(id, s)) {
                Ok(None) => return Ok(()),
                // Denetimle atama arasında başka uygulama aldı.
                Ok(Some(c)) => taken(c.message(shortcut.map_or("", |s| s.text.as_str()))),
                Err(e) => e,
            },
            Ok(_) => match shortcut.map_or(Ok(None), |s| self.kde_conflict(id, s).map(|c| c.map(|c| (c, &s.text)))) {
                Ok(Some((c, keys))) => taken(c.message(keys)),
                _ => failed("Masaüstü kısayolu kabul etmedi."),
            },
            Err(e) => e,
        };
        let restored = self.kde_set(id, &old).as_ref() == Some(&old) || self.kde_keys(id).is_ok_and(|now| now == old);
        // Önceden kısayolu olan eylemin kaydı ve dosyası kalır.
        if created && old.is_empty() {
            self.kde_unregister(id);
            undo_file();
        }
        if restored {
            Err(error)
        } else {
            Err(failed(format!("{} Önceki kısayol geri getirilemedi; Sistem Ayarları → Kısayollar'dan denetleyin.", error.message)))
        }
    }

    // ── GNOME ──

    fn gnome_get(&self, schema: &str, key: &str) -> Result<String> {
        let out = self.done("gsettings", &["get", schema, key], QUERY).ok_or_else(unreachable_desktop)?;
        Ok(unquote(&out).to_string())
    }

    fn gnome_list_text(&self) -> Result<String> {
        let out = self.done("gsettings", &["get", GNOME_SCHEMA, "custom-keybindings"], QUERY).ok_or_else(unreachable_desktop)?;
        Ok(out.trim().to_string())
    }

    fn gnome_custom(&self) -> Result<Vec<String>> {
        Ok(gnome_list(&self.gnome_list_text()?).into_iter().map(String::from).collect())
    }

    fn gnome_conflict(&self, id: Id, shortcut: &Shortcut) -> Result<Option<Conflict>> {
        let wanted = parse_accel(&shortcut.gnome);
        for path in self.gnome_custom()? {
            if path == id.gnome_key() {
                continue;
            }
            let schema = gnome_schema(&path);
            if parse_accel(&self.gnome_get(&schema, "binding")?) != wanted {
                continue;
            }
            if path == id.other().gnome_key() {
                return Ok(Some(Conflict::own(id.other())));
            }
            let name = self.gnome_get(&schema, "name").unwrap_or_default();
            return Ok(Some(Conflict { app: "Özel kısayol".into(), action: if name.is_empty() { path } else { name } }));
        }
        for (schema, app) in GNOME_SCHEMAS {
            // Sürüme göre bazı şemalar kurulu olmayabilir.
            let Some(out) = self.done("gsettings", &["list-recursively", schema], QUERY) else { continue };
            for line in out.lines() {
                let Some((key, value)) = line.strip_prefix(schema).and_then(|l| l.trim_start().split_once(' ')) else { continue };
                if key != "custom-keybindings" && gnome_list(value).into_iter().any(|a| parse_accel(a) == wanted) {
                    return Ok(Some(Conflict { app: app.into(), action: key.to_string() }));
                }
            }
        }
        Ok(None)
    }

    /// Gereken yazmalar (şema, anahtar, eski, yeni) ve değişenlerin eski değerleri (yedek metni).
    pub(crate) fn gnome_plan(&self, id: Id, binding: &str) -> Result<(Vec<GnomeWrite>, String)> {
        let list_text = self.gnome_list_text()?;
        let mut list = gnome_list(&list_text);
        let mut writes = Vec::new();
        let mut previous = format!("custom-keybindings={list_text}\n");
        if !list.contains(&id.gnome_key()) {
            if binding.is_empty() {
                return Ok((writes, previous));
            }
            list.push(id.gnome_key());
            let write = (GNOME_SCHEMA.to_string(), "custom-keybindings", list_text.clone(), gnome_value(&list));
            writes.push(write);
        }
        let schema = gnome_schema(id.gnome_key());
        for (key, value) in [("name", id.label().to_string()), ("command", self.gnome_command(id)?), ("binding", binding.to_string())] {
            let old = self.done("gsettings", &["get", &schema, key], QUERY).ok_or_else(unreachable_desktop)?;
            let old = old.trim().to_string();
            previous.push_str(&format!("{key}={old}\n"));
            if unquote(&old) != value {
                writes.push((schema.clone(), key, old, gnome_string(&value)));
            }
        }
        Ok((writes, previous))
    }

    fn gnome_command(&self, id: Id) -> Result<String> {
        Ok(format!("{} {}", shell_quote(&self.cli)?, id.command()))
    }

    fn gnome_set(&self, schema: &str, key: &str, value: &str) -> bool {
        self.done("gsettings", &["set", schema, key, value], CHANGE).is_some()
    }

    pub(crate) fn gnome_commit(&self, id: Id, shortcut: Option<&Shortcut>, writes: &[GnomeWrite]) -> Result<()> {
        let mut error = None;
        let mut applied = 0;
        for (schema, key, _, value) in writes {
            applied += 1; // zaman aşımına uğrayan yazma da geri alınır
            if !self.gnome_set(schema, key, value) {
                error = Some(failed(format!("Komut başarısız: gsettings set {schema} {key}")));
                break;
            }
        }
        if error.is_none() && !writes.is_empty() {
            // Kilitli dconf yazmayı sessizce yok sayabilir; araya başka uygulama da girmiş olabilir.
            let checked = self.gnome_custom().and_then(|list| {
                let binding = self.gnome_get(&gnome_schema(id.gnome_key()), "binding")?;
                let want = shortcut.map_or("", |s| s.gnome.as_str());
                if binding != want || !list.iter().any(|k| k == id.gnome_key()) {
                    return Err(failed("Masaüstü kısayolu kabul etmedi."));
                }
                match shortcut.map_or(Ok(None), |s| self.gnome_conflict(id, s))? {
                    Some(c) => Err(taken(c.message(shortcut.map_or("", |s| s.text.as_str())))),
                    None => Ok(()),
                }
            });
            error = checked.err();
        }
        let Some(error) = error else { return Ok(()) };
        let mut restored = true;
        for (schema, key, old, _) in writes[..applied].iter().rev() {
            restored &= self.gnome_set(schema, key, old);
        }
        Err(if restored { error } else { failed(format!("{} Önceki kısayol geri getirilemedi.", error.message)) })
    }
}

/// (şema, anahtar, eski değer, yeni değer); değerler GVariant yazımındadır.
pub(crate) type GnomeWrite = (String, &'static str, String, String);

fn gnome_schema(path: &str) -> String {
    format!("{GNOME_SCHEMA}.custom-keybinding:{path}")
}

/// GVariant dize yazımı.
fn gnome_string(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn unreachable_desktop() -> AppError {
    AppError::new(501, "shortcuts_unsupported", "Masaüstünün kısayol hizmetine ulaşılamadı.")
}

/// `a(ai)` → tuş dizileri; boş diziler ve sondaki sıfırlar atılır.
fn sequences(reply: &Value) -> Option<Vec<Vec<u32>>> {
    let mut out = Vec::new();
    for sequence in reply.as_array()? {
        let keys = sequence.get(0)?.as_array()?;
        let keys: Vec<u32> = keys.iter().filter_map(|k| k.as_i64()).map(|k| k as u32).filter(|k| *k != 0).collect();
        if !keys.is_empty() {
            out.push(keys);
        }
    }
    Some(out)
}

struct RcEntry {
    component: String,
    app: String,
    action: String,
    label: String,
    keys: Vec<String>,
}

/// kglobalshortcutsrc: `[bileşen] eylem=etkin,varsayılan,ad` ve `[services][x.desktop] eylem=etkin`.
fn rc_entries(text: &str) -> Vec<RcEntry> {
    let (mut component, mut service) = (String::new(), false);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(group) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let rest = group.strip_prefix("services][");
            service = rest.is_some();
            // Alt gruplar (ör. bağlamlar) aynı bileşenindir.
            let rest = rest.unwrap_or(group);
            component = rest.split("][").next().unwrap_or(rest).to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if key == "_k_friendly_name" {
            continue;
        }
        let fields = if service { vec![value.to_string()] } else { split_escaped(value) };
        let keys: Vec<String> = fields[0]
            .replace("\\t", "\t")
            .split('\t')
            .map(|k| k.replace("\\s", " ").replace("\\\\", "\\"))
            .filter(|k| !k.is_empty() && k != "none")
            .collect();
        if keys.is_empty() {
            continue;
        }
        let label = fields.get(2).filter(|l| !l.is_empty()).map_or(key, String::as_str).to_string();
        // Dostça ad grubun sonunda da olabilir.
        let app = text_friendly(text, &component).unwrap_or_else(|| component.trim_end_matches(".desktop").to_string());
        out.push(RcEntry { component: component.clone(), app, action: key.to_string(), label, keys });
    }
    out
}

fn text_friendly(text: &str, component: &str) -> Option<String> {
    let header = format!("[{component}]");
    text.lines()
        .skip_while(|l| l.trim() != header)
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .find_map(|l| l.strip_prefix("_k_friendly_name="))
        .map(String::from)
}

/// Virgülle ayrılmış KConfig listesi (`\,` kaçışlı).
fn split_escaped(value: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut escaped = false;
    for c in value.chars() {
        match c {
            ',' if !escaped => fields.push(String::new()),
            ',' => {
                if let Some(f) = fields.last_mut() {
                    f.pop();
                    f.push(',');
                }
            }
            _ => {
                if let Some(f) = fields.last_mut() {
                    f.push(c);
                }
            }
        }
        escaped = c == '\\' && !escaped;
    }
    fields
}

/// HTTP API'nin kısayol servisi.
pub struct Shortcuts {
    desk: Desk,
    bus: Arc<EventBus>,
    /// Denetim, atama ve geri alma tek parçadır.
    lock: Mutex<()>,
}

impl Shortcuts {
    pub fn new(paths: &Paths, bus: Arc<EventBus>) -> Self {
        Self { desk: crate::setup::daemon_desk(paths), bus, lock: Mutex::new(()) }
    }

    pub fn view(&self) -> Value {
        let mut reason = self.desk.unsupported();
        let items: Vec<Value> = Id::ALL
            .into_iter()
            .map(|id| {
                let keys = match &reason {
                    Some(_) => String::new(),
                    None => self.desk.keys(id).unwrap_or_else(|e| {
                        reason = Some(e.message);
                        String::new()
                    }),
                };
                json!({ "id": id.name(), "label": id.label(), "keys": keys, "default": id.default_keys() })
            })
            .collect();
        json!({ "supported": reason.is_none(), "desktop": self.desk.kind().name(), "reason": reason, "items": items })
    }

    fn supported(&self) -> Result<()> {
        // Deneme/taşınabilir daemon (TRANSLATE_APP_HOME), asıl kurulumun masaüstü kısayollarını değiştirmesin.
        if std::env::var_os("TRANSLATE_APP_HOME").is_some() && std::env::var_os("TRANSLATE_ALLOW_SHORTCUTS").is_none() {
            return Err(AppError::new(501, "shortcuts_unsupported", "Taşınabilir kipte kısayollar değiştirilemez."));
        }
        match self.desk.unsupported() {
            Some(reason) => Err(AppError::new(501, "shortcuts_unsupported", reason)),
            None => Ok(()),
        }
    }

    pub fn check(&self, body: &Value) -> Result<Value> {
        let id = body.get("id").and_then(Value::as_str).ok_or_else(|| AppError::bad_request("id alanı gerekli"))?;
        let id = Id::from_name(id)?;
        let shortcut = requested(body)?;
        self.supported()?;
        let Some(s) = shortcut else {
            return Ok(json!({ "ok": true, "normalized": "", "conflict": null, "warning": null }));
        };
        let conflict = self.desk.conflict(id, &s)?;
        Ok(json!({
            "ok": conflict.is_none(),
            "normalized": s.text,
            "conflict": conflict.map(|c| json!({ "app": c.app, "action": c.action })),
            "warning": s.warning(),
        }))
    }

    pub fn update(&self, name: &str, body: &Value) -> Result<Value> {
        let id = Id::from_name(name)?;
        let shortcut = requested(body)?;
        let force = match body.get("force") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(AppError::bad_request("force true ya da false olmalı")),
        };
        self.supported()?;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = &shortcut {
            if let Some(c) = self.desk.conflict(id, s)? {
                return Err(taken(c.message(&s.text)));
            }
            if let Some(w) = s.warning().filter(|_| !force) {
                return Err(taken(w));
            }
        }
        self.desk.assign(id, shortcut.as_ref())?;
        let view = self.view();
        self.bus.emit("shortcuts", view.clone());
        Ok(view)
    }
}

/// Gövdedeki `keys`; boş dize kısayolu kaldırır.
fn requested(body: &Value) -> Result<Option<Shortcut>> {
    let keys = body.get("keys").and_then(Value::as_str).ok_or_else(|| AppError::bad_request("keys alanı gerekli"))?;
    if keys.trim().is_empty() {
        return Ok(None);
    }
    Shortcut::parse(keys)?.validate().map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::write_script;

    struct World {
        dir: tempfile::TempDir,
        shortcuts: Shortcuts,
    }

    impl World {
        fn new(desktop: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let at = |rel: &str| dir.path().join(rel);
            for sub in ["bin", "state/kga", "config", "data"] {
                fs::create_dir_all(at(sub)).unwrap();
            }
            let state = format!("S='{}'\n", at("state").display());
            write_script(&at("bin/busctl"), &(state.clone() + include_str!("../tests/data/fake-busctl.sh")));
            write_script(&at("bin/gsettings"), &(state.clone() + include_str!("../tests/data/fake-gsettings.sh")));
            write_script(&at("bin/kbuildsycoca6"), &(state + "echo kbuildsycoca6 >> \"$S/log\""));
            let desk = Desk {
                path: at("bin").into(),
                desktop: desktop.into(),
                config_home: at("config"),
                data_home: at("data"),
                cli: "/opt/translate-cli".into(),
                state_file: at("config/translate/shortcuts.json"),
            };
            Self { shortcuts: Shortcuts { desk, bus: Arc::default(), lock: Mutex::default() }, dir }
        }

        fn put(&self, rel: &str, text: &str) {
            fs::write(self.dir.path().join(rel), text).unwrap();
        }

        fn get(&self, rel: &str) -> String {
            fs::read_to_string(self.dir.path().join(rel)).unwrap_or_default().trim().to_string()
        }

        fn has(&self, rel: &str) -> bool {
            self.dir.path().join(rel).exists()
        }

        fn keys(&self) -> [String; 2] {
            let view = self.shortcuts.view();
            assert_eq!(view["supported"], true, "{view}");
            [0, 1].map(|i| view["items"][i]["keys"].as_str().unwrap().to_string())
        }

        fn set(&self, id: &str, keys: &str) -> std::result::Result<Value, (u16, String, String)> {
            self.force(id, keys, false)
        }

        fn force(&self, id: &str, keys: &str, force: bool) -> std::result::Result<Value, (u16, String, String)> {
            self.shortcuts.update(id, &json!({ "keys": keys, "force": force })).map_err(|e| (e.status, e.code, e.message))
        }

        fn check(&self, id: &str, keys: &str) -> String {
            self.shortcuts.check(&json!({ "id": id, "keys": keys })).unwrap().to_string()
        }
    }

    const POPUP: &str = "state/kga/dev.berkay.translate-popup.desktop";
    const OCR: &str = "state/kga/dev.berkay.translate-ocr.desktop";
    const SPECTACLE: &str = "167772250|Bölge yakala|org.kde.spectacle.desktop|Spectacle\n"; // Alt+Shift+Z

    /// Arayüzün (app/lib/main_window/shortcut_keys.dart) gönderebildiği bütün tuşlar okunabilmeli.
    #[test]
    fn every_key_the_ui_sends_is_accepted() {
        let named = "Space Return Enter Tab Esc Backspace Del Ins Home End PgUp PgDown Up Down Left Right Print Pause";
        let mut keys: Vec<String> = named.split(' ').map(String::from).collect();
        keys.extend((1..=24).map(|n| format!("F{n}")));
        keys.extend(('!'..='~').filter(|c| !c.is_ascii_lowercase()).map(String::from));
        keys.extend("ÇĞÖŞÜI".chars().map(String::from));
        for key in keys {
            let text = format!("Ctrl+Alt+{key}");
            let s = Shortcut::parse(&text).unwrap_or_else(|e| panic!("{text}: {e}")).validate().unwrap();
            assert_eq!(Shortcut::parse(&s.text).unwrap(), s, "{text}");
            assert!(s.gnome.is_ascii(), "{text}: {}", s.gnome);
        }
        assert_eq!(Shortcut::parse("Alt+ş").unwrap().qt, 0x0800_015E);
        assert_eq!(Shortcut::parse("Alt+ı").unwrap().text, "Alt+I");
        assert_eq!(Shortcut::parse("Alt+F13").unwrap().gnome, "<Alt>F13");
    }

    #[test]
    fn parsing() {
        let parsed = |t: &str| Shortcut::parse(t).map(|s| (s.text, s.qt, s.gnome)).unwrap();
        let expect = |text: &str, qt, gnome: &str| (text.to_string(), qt, gnome.to_string());
        assert_eq!(parsed("shift+alt+q"), expect("Alt+Shift+Q", 0x0A00_0051, "<Alt><Shift>q"));
        assert_eq!(parsed("Ctrl + Alt + y"), expect("Ctrl+Alt+Y", 0x0C00_0059, "<Control><Alt>y"));
        assert_eq!(parsed("Meta+F12"), expect("Meta+F12", 0x1100_003B, "<Super>F12"));
        assert_eq!(parsed("Alt+,"), expect("Alt+,", 0x0800_002C, "<Alt>comma"));
        assert_eq!(parsed("super+pageup"), expect("Meta+PgUp", 0x1100_0016, "<Super>Page_Up"));
        assert_eq!(parsed("Shift+Space").1, 0x0200_0020);
        for bad in ["", "Alt", "Alt+", "Alt+Q+W", "Alt+F25", "Alt+ж", "Hyper+Q", "Alt+Alt+Q", "+"] {
            assert_eq!(Shortcut::parse(bad).unwrap_err().code, "invalid_shortcut", "{bad}");
        }
        for bad in ["Q", "F5", "Shift+Q", "Shift+Space", "Shift+1", "Print"] {
            assert!(Shortcut::parse(bad).unwrap().validate().is_err(), "{bad}");
        }
        for ok in ["Alt+Q", "Shift+F5", "Ctrl+1", "Meta+Print"] {
            assert!(Shortcut::parse(ok).unwrap().validate().is_ok(), "{ok}");
        }
        for (_, code, sym) in KEYS {
            assert_eq!(accel_text(&format!("<Alt>{sym}")), qt_text(ALT | code).unwrap());
        }
        for (keys, _) in COMMON {
            assert_eq!(Shortcut::parse(keys).unwrap().text, keys);
        }
        for id in Id::ALL {
            let s = Shortcut::parse(id.default_keys()).unwrap().validate().unwrap();
            assert_eq!((s.text.as_str(), s.warning()), (id.default_keys(), None));
        }
        assert_eq!(accel_text("<Primary><Alt>t"), "Ctrl+Alt+T");
        assert_eq!(accel_text("<Super>F3"), "Meta+F3");
        assert_eq!(accel_text("''"), "''");
        assert_eq!(accel_text("disabled"), "");
    }

    #[test]
    fn view_contract_and_unsupported() {
        let w = World::new("KDE");
        w.put(POPUP, "134217809");
        assert_eq!(
            w.shortcuts.view().to_string(),
            r#"{"supported":true,"desktop":"kde","reason":null,"items":[{"id":"popup","label":"Seçimi çevir","keys":"Alt+Q","default":"Alt+Q"},{"id":"ocr","label":"Ekrandan çevir","keys":"","default":"Alt+Shift+Q"}]}"#
        );
        for w in [World::new("XFCE"), World::new("KDE"), World::new("GNOME"), World::new("KDE")] {
            if w.shortcuts.desk.kind() == Kind::Other {
                assert_eq!(w.shortcuts.view()["desktop"], "other");
            } else if w.has("bin/busctl") && w.shortcuts.desk.kind() == Kind::Kde {
                w.put("state/down", "");
            } else {
                fs::remove_file(w.dir.path().join("bin/gsettings")).unwrap();
            }
            let view = w.shortcuts.view();
            assert!(view["supported"] == false && !view["reason"].as_str().unwrap().is_empty(), "{view}");
            assert_eq!(view["items"][0]["keys"], "");
            let e = w.set("popup", "Alt+W").unwrap_err();
            assert_eq!((e.0, e.1.as_str()), (501, "shortcuts_unsupported"));
            assert!(!w.has("data/applications"), "başarısız atama dosya bırakmaz");
        }
    }

    #[test]
    fn kde_assign_change_and_clear() {
        let w = World::new("KDE");
        let events = w.shortcuts.bus.subscribe();
        let view = w.set("ocr", "shift+alt+q").unwrap();
        assert_eq!(view["items"][1]["keys"], "Alt+Shift+Q");
        assert_eq!(events.try_recv().unwrap(), ("shortcuts".to_string(), view));
        let file = w.get("data/applications/dev.berkay.translate-ocr.desktop");
        assert!(file.contains("\nExec=/opt/translate-cli ocr\n") && file.contains(DESKTOP_MARKER), "{file}");
        w.set("popup", "Alt+Q").unwrap();
        w.set("popup", "Ctrl+Alt+Y").unwrap();
        assert_eq!(w.keys(), ["Ctrl+Alt+Y", "Alt+Shift+Q"]);
        assert_eq!(w.get("config/translate/shortcuts.json").split_whitespace().collect::<String>(), r#"{"kde":["ocr","popup"]}"#);
        // Kendi kısayolu çakışma değildir; diğerininki her durumda çakışmadır.
        assert!(w.check("ocr", "Alt+Shift+Q").contains(r#""ok":true"#));
        assert_eq!(
            w.check("popup", "Shift+Alt+Q"),
            r#"{"ok":false,"normalized":"Alt+Shift+Q","conflict":{"app":"Çeviri","action":"Ekrandan çevir"},"warning":null}"#
        );
        assert_eq!(w.force("popup", "Alt+Shift+Q", true).unwrap_err().1, "shortcut_conflict");
        w.set("popup", "").unwrap();
        assert_eq!(w.keys(), ["", "Alt+Shift+Q"]);
        assert_eq!(w.check("popup", ""), r#"{"ok":true,"normalized":"","conflict":null,"warning":null}"#);
    }

    #[test]
    fn kde_never_takes_another_shortcut() {
        let w = World::new("KDE");
        w.put(POPUP, "134217809");
        w.put("state/foreign", SPECTACLE);
        for force in [false, true] {
            let (status, code, message) = w.force("popup", "Alt+Shift+Z", force).unwrap_err();
            assert_eq!((status, code.as_str()), (409, "shortcut_conflict"));
            assert!(message.contains("Spectacle") && message.contains("Bölge yakala"), "{message}");
        }
        assert!(w.check("popup", "Alt+Shift+Z").contains(r#""conflict":{"app":"Spectacle","action":"Bölge yakala"}"#));
        assert!(!w.get("state/log").contains("setShortcutKeys"));
        assert_eq!(w.get("state/foreign"), SPECTACLE.trim());

        // D-Bus'ta kayıtlı olmayan bileşenler dosyadan; kayıtlı olanların dosyadaki (bayat) değeri yok sayılır.
        w.put(
            "config/kglobalshortcutsrc",
            "[eski]\n_k_friendly_name=Eski Uygulama\nact=Meta+K\\tAlt+K,none,Bir\\, iki\n[org.kde.spectacle.desktop]\nx=Alt+J,none,y\n\
             [services][kapali.desktop]\n_launch=Ctrl+Alt+P\n[services][dev.berkay.translate-popup.desktop]\n_launch=Alt+W\n",
        );
        assert!(w.check("popup", "Alt+K").contains(r#"{"app":"Eski Uygulama","action":"Bir, iki"}"#), "{}", w.check("popup", "Alt+K"));
        assert!(w.check("popup", "Ctrl+Alt+P").contains(r#"{"app":"kapali","action":"_launch"}"#));
        assert!(w.check("popup", "Alt+J").contains(r#""ok":true"#));
        assert!(w.check("popup", "Alt+W").contains(r#""ok":true"#));
    }

    #[test]
    fn kde_race_and_refusal_restore_the_old_shortcut() {
        let w = World::new("KDE");
        w.put(POPUP, "134217809 201326681"); // kullanıcının iki tuşu: Alt+Q, Ctrl+Alt+Y
        w.put("state/after-set", SPECTACLE);
        let e = w.set("popup", "Alt+Shift+Z").unwrap_err();
        assert!(e.1 == "shortcut_conflict" && e.2.contains("Spectacle"), "{e:?}");
        assert_eq!(w.get(POPUP), "134217809 201326681");

        w.put("state/refuse", "134217815");
        let e = w.set("popup", "Alt+W").unwrap_err();
        assert_eq!((e.0, e.1.as_str()), (500, "shortcut_failed"));
        assert_eq!(w.get(POPUP), "134217809 201326681");

        // İlk atama başarısızsa hiçbir iz kalmaz.
        let e = w.set("ocr", "Alt+W").unwrap_err();
        assert_eq!(e.1, "shortcut_failed");
        assert!(!w.has(OCR) && !w.has("data/applications/dev.berkay.translate-ocr.desktop"));
        assert!(!w.shortcuts.desk.remembered(Id::Ocr));
    }

    #[test]
    fn warnings_and_bad_requests() {
        let w = World::new("KDE");
        assert!(w.check("popup", "ctrl+c").contains(r#""ok":true,"normalized":"Ctrl+C","conflict":null,"warning":"Ctrl+C"#));
        assert_eq!(w.set("popup", "Ctrl+C").unwrap_err().1, "shortcut_conflict");
        assert_eq!(w.force("popup", "Ctrl+C", true).unwrap()["items"][0]["keys"], "Ctrl+C");
        for bad in ["Q", "Shift+Q", "Alt", "Alt+Q+W"] {
            let e = w.force("popup", bad, true).unwrap_err();
            assert_eq!((e.0, e.1.as_str()), (400, "invalid_shortcut"), "{bad}");
        }
        assert_eq!(w.set("yok", "Alt+Q").unwrap_err().0, 404);
        for bad in [json!({}), json!({ "keys": 5 }), json!({ "keys": "Alt+Q", "force": "evet" })] {
            assert_eq!(w.shortcuts.update("popup", &bad).unwrap_err().code, "bad_request", "{bad}");
        }
        assert_eq!(w.shortcuts.check(&json!({ "keys": "Alt+Q" })).unwrap_err().code, "bad_request");
    }

    #[test]
    fn gnome_assign_conflicts_and_rollback() {
        let w = World::new("ubuntu:GNOME");
        let list = format!("state/gs{GNOME_SCHEMA} custom-keybindings");
        let other = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/";
        let value = |path: &str, key: &str| format!("state/gs{} {key}", gnome_schema(path).replace('/', "_"));
        w.put(&list, &format!("['{other}']\n"));
        w.put(&value(other, "binding"), "'<Primary><Alt>k'\n");
        w.put(&value(other, "name"), "'Not defteri'\n");
        w.put("state/gslist org.gnome.desktop.wm.keybindings", "org.gnome.desktop.wm.keybindings close ['<Alt>F4', '<Super>q']\n");
        w.put(&format!("state/gslist {GNOME_SCHEMA}"), &format!("{GNOME_SCHEMA} home '<Super>e'\n{GNOME_SCHEMA} custom-keybindings ['x']\n"));

        assert_eq!(w.keys(), ["", ""]);
        for (keys, app, action) in
            [("Ctrl+Alt+K", "Özel kısayol", "Not defteri"), ("Meta+Q", "GNOME pencere yöneticisi", "close"), ("Meta+E", "GNOME", "home")]
        {
            let (status, _, message) = w.force("popup", keys, true).unwrap_err();
            assert!(status == 409 && message.contains(app) && message.contains(action), "{message}");
        }
        assert!(!w.get("state/log").contains("gsettings set"));

        w.set("popup", "Alt+Q").unwrap();
        w.set("ocr", "Alt+Shift+Q").unwrap();
        assert_eq!(w.keys(), ["Alt+Q", "Alt+Shift+Q"]);
        assert_eq!(gnome_list(&w.get(&list)), [other, Id::Popup.gnome_key(), Id::Ocr.gnome_key()]);
        assert_eq!(w.get(&value(Id::Ocr.gnome_key(), "command")), "'/opt/translate-cli ocr'");
        assert_eq!(w.force("ocr", "Alt+Q", true).unwrap_err().1, "shortcut_conflict");
        w.set("popup", "Ctrl+Alt+,").unwrap();
        assert_eq!(w.keys()[0], "Ctrl+Alt+,");
        w.set("popup", "").unwrap();
        assert_eq!(w.keys(), ["", "Alt+Shift+Q"]);

        for (kind, key) in [("gs-fail", "binding"), ("gs-lock", "binding")] {
            w.put(&format!("state/{kind}"), key);
            assert_eq!(w.set("ocr", "Alt+W").unwrap_err().1, "shortcut_failed", "{kind}");
            assert_eq!(w.keys(), ["", "Alt+Shift+Q"]);
        }

        // Yarıda kalan ilk atama listeyi de geri alır.
        let w = World::new("GNOME");
        w.put("state/gs-fail", "binding");
        assert_eq!(w.set("popup", "Alt+Q").unwrap_err().1, "shortcut_failed");
        assert_eq!(w.get(&list), "@as []");
    }
}
