#!/usr/bin/env bash
# Çeviri uygulamasını mevcut kullanıcı için kurar (sudo gerekmez).
#
#   ./scripts/install-linux.sh                 # varsayılan kısayol: Alt+Q
#   SHORTCUT="Ctrl+Alt+Y" ./scripts/install-linux.sh
#   NO_PACKS=1 ./scripts/install-linux.sh      # en-tr / tr-en paketlerini indirme
#
# Yaptıkları:
#   1. daemon/, plugins/ ve (derlenmişse) Flutter arayüzünü ~/.local/share/translate/ altına kopyalar
#   2. ~/.local/bin/translate-cli komutunu oluşturur
#   3. systemd kullanıcı servisi kurar ve başlatır (oturum açılınca otomatik çalışır)
#   4. Kısayol tuşunu atar (KDE Plasma ya da GNOME)
#   5. KDE'de popup'ı imlecin altında ve her zaman üstte açan KWin kuralını ekler
#   6. Çevrimdışı en-tr / tr-en paketlerini indirir
set -euo pipefail

SHORTCUT="${SHORTCUT:-Alt+Q}"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}/translate"
BIN="$HOME/.local/bin"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
DESKTOP_ID="dev.berkay.translate-popup.desktop"

say()  { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[!]\033[0m %s\n' "$*"; }
die()  { printf '\033[1;31m[x]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Gereksinimler ---------------------------------------------------------
NODE="$(command -v node || true)"
[[ -n "$NODE" ]] || die "Node.js bulunamadı (>= 20 gerekli)."
NODE="$(readlink -f "$NODE")"
NODE_MAJOR="$("$NODE" -p 'process.versions.node.split(".")[0]')"
(( NODE_MAJOR >= 20 )) || die "Node.js >= 20 gerekli (bulunan: $("$NODE" -v))."

if [[ -n "${WAYLAND_DISPLAY:-}" ]]; then
  command -v wl-paste >/dev/null || warn "wl-clipboard kurulu değil: sudo dnf install wl-clipboard"
else
  command -v xclip >/dev/null || command -v xsel >/dev/null || warn "xclip/xsel kurulu değil: sudo dnf install xclip"
fi
command -v notify-send >/dev/null || warn "notify-send yok (libnotify); arayüz yoksa bildirim gösterilemez."

# --- 1. Dosyaları kopyala -----------------------------------------------------
say "Dosyalar $DATA altına kopyalanıyor"
mkdir -p "$DATA" "$BIN"
rm -rf "$DATA/daemon" "$DATA/plugins"
cp -r "$REPO/daemon" "$DATA/daemon"
rm -rf "$DATA/daemon/test"
if [[ -d "$REPO/plugins" ]]; then
  cp -r "$REPO/plugins" "$DATA/plugins"
  for p in "$DATA"/plugins/*/; do
    if [[ -f "$p/package.json" ]] && grep -q '"dependencies"' "$p/package.json"; then
      say "Eklenti bağımlılıkları: $(basename "$p")"
      rm -rf "$p/node_modules"
      (cd "$p" && npm install --omit=dev --no-audit --no-fund --silent)
    fi
  done
fi

BUNDLE="$REPO/app/build/linux/x64/release/bundle"
if [[ -x "$BUNDLE/translate_app" ]]; then
  say "Flutter arayüzü kopyalanıyor"
  rm -rf "$DATA/app"
  cp -r "$BUNDLE" "$DATA/app"
else
  warn "Flutter arayüzü derlenmemiş ($BUNDLE). Popup yerine bildirim kullanılacak."
  warn "Derlemek için: (cd app && flutter build linux --release) ve betiği tekrar çalıştırın."
fi

# --- 2. CLI -------------------------------------------------------------------
cat > "$BIN/translate-cli" <<EOF
#!/bin/sh
exec "$NODE" "$DATA/daemon/bin/translate-cli.js" "\$@"
EOF
chmod +x "$BIN/translate-cli"
case ":$PATH:" in *":$BIN:"*) ;; *) warn "$BIN PATH içinde değil; kısayol yine de çalışır.";; esac

# --- 3. systemd kullanıcı servisi ---------------------------------------------
say "systemd kullanıcı servisi kuruluyor"
mkdir -p "$UNIT_DIR"
UNIT_TMP="$(mktemp)"
cat > "$UNIT_TMP" <<EOF
[Unit]
Description=Çeviri daemon'u (çevrimiçi/çevrimdışı)
Documentation=file://$REPO/README.md
After=graphical-session.target
PartOf=graphical-session.target

[Service]
# --jitless: bkz. daemon/bin/translate-cli.js DAEMON_NODE_ARGS
ExecStart=$NODE --jitless $DATA/daemon/bin/translate-cli.js daemon
Restart=on-failure
RestartSec=2
Nice=5

[Install]
WantedBy=graphical-session.target
EOF
# Not: Bu oturumda `daemon-reload` (ve onu kendiliğinden yapan `enable`) sonrasında systemd kullanıcı
# iş kuyruğunun takılabildiği görüldü. Bu yüzden yeniden yükleme yalnızca servis dosyası değiştiyse,
# `enable` yalnızca gerekiyorsa çalışır; tüm çağrılar engellemesiz (--no-block) ve zaman aşımlıdır.
if ! cmp -s "$UNIT_TMP" "$UNIT_DIR/translate.service"; then
  mv "$UNIT_TMP" "$UNIT_DIR/translate.service"
  timeout 20 systemctl --user daemon-reload
else
  rm -f "$UNIT_TMP"
fi
if ! systemctl --user is-active --quiet translate.service; then
  "$BIN/translate-cli" stop >/dev/null 2>&1 || true   # systemd dışında (CLI'ın) başlattığı daemon varsa
fi
systemctl --user is-enabled --quiet translate.service || timeout 20 systemctl --user enable translate.service
timeout 20 systemctl --user restart --no-block translate.service
for _ in $(seq 1 75); do systemctl --user is-active --quiet translate.service && "$BIN/translate-cli" status >/dev/null 2>&1 && break; sleep 0.2; done
if systemctl --user list-jobs --no-legend 2>/dev/null | grep -q 'translate.service'; then
  warn "systemd kullanıcı iş kuyruğu ilerlemiyor (servis başlatma işi bekliyor)."
  warn "Çözmek için: systemctl --user daemon-reexec  (çalışan uygulamaları kapatmaz)"
elif ! systemctl --user is-active --quiet translate.service; then
  die "Daemon başlamadı: journalctl --user -u translate -n 50"
fi

# --- 4. Kısayol ---------------------------------------------------------------
mkdir -p "$APPS"
cat > "$APPS/$DESKTOP_ID" <<EOF
[Desktop Entry]
Type=Application
Name=Seçimi Çevir
Comment=Seçili metni çevirip popup gösterir
Exec=$BIN/translate-cli popup
Icon=accessories-dictionary
NoDisplay=true
StartupNotify=false
X-KDE-GlobalAccel-CommandShortcut=true
EOF

if [[ -x "$DATA/app/translate_app" ]]; then
  cat > "$APPS/dev.berkay.translate_app.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Çeviri
Comment=Çeviri ayarları, dil paketleri ve geçmiş
Exec=$BIN/translate-cli open
Icon=accessories-dictionary
Categories=Utility;Office;
StartupWMClass=dev.berkay.translate_app
EOF
fi

DESKTOP="${XDG_CURRENT_DESKTOP:-}"
if [[ "$DESKTOP" == *KDE* ]] && command -v kwriteconfig6 >/dev/null; then
  say "KDE kısayolu atanıyor: $SHORTCUT"
  # kglobalaccel, .desktop servisini KService önbelleğinde görmeden kısayolu kabul etmez.
  kbuildsycoca6 >/dev/null 2>&1 || true
  # "Alt+Q" → Qt tuş kodu (değiştiriciler | tuş)
  qt_key() {
    local code=0 part key
    IFS='+' read -ra parts <<<"$1"
    for part in "${parts[@]}"; do
      case "${part,,}" in
        meta|super|win) code=$(( code | 0x10000000 )) ;;
        ctrl|control)   code=$(( code | 0x04000000 )) ;;
        alt)            code=$(( code | 0x08000000 )) ;;
        shift)          code=$(( code | 0x02000000 )) ;;
        space)          key=$(( 0x20 )) ;;
        f[1-9]|f1[0-2]) key=$(( 0x01000030 + ${part:1} - 1 )) ;;
        ?)              key=$(printf '%d' "'${part^^}") ;;
        *) return 1 ;;
      esac
    done
    [[ -n "${key:-}" ]] && echo $(( code | key ))
  }
  KEYCODE="$(qt_key "$SHORTCUT" || true)"
  KGA=(busctl --user call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel)
  if [[ -n "$KEYCODE" ]] && command -v busctl >/dev/null \
     && "${KGA[@]}" doRegister as 4 "$DESKTOP_ID" _launch "Seçimi Çevir" "Seçimi Çevir" >/dev/null 2>&1 \
     && "${KGA[@]}" setShortcutKeys 'asa(ai)u' 4 "$DESKTOP_ID" _launch "Seçimi Çevir" "Seçimi Çevir" 1 1 "$KEYCODE" 2 \
        | grep -q " $KEYCODE "; then
    :
  else
    kwriteconfig6 --file kglobalshortcutsrc --group services --group "$DESKTOP_ID" --key _launch "$SHORTCUT"
    warn "Kısayol hemen etkinleşmedi (başka bir eylem kullanıyor olabilir). Oturumu yeniden açın ya da"
    warn "Sistem Ayarları → Klavye → Kısayollar → 'Seçimi Çevir' altından atayın."
  fi

  say "KWin kuralı ekleniyor (popup imlecin altında, her zaman üstte)"
  RULE="translate-popup"
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key Description "Çeviri Popup"
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key title "Çeviri Popup"
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key titlematch 1
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key wmclass "translate_app"
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key wmclassmatch 2
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key placement 7      # UnderMouse
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key placementrule 2  # Force
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key above true
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key aboverule 2
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key skiptaskbar true
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key skiptaskbarrule 2
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key skipswitcher true
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key skipswitcherrule 2
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key noborder true      # başlık çubuğu yok
  kwriteconfig6 --file kwinrulesrc --group "$RULE" --key noborderrule 2
  # Plasma 6.x yeni biçim: [General] Order=a,b  ·  eski biçim: rules=a,b + count=N
  ORDER="$(kreadconfig6 --file kwinrulesrc --group General --key Order)"
  RULES="$(kreadconfig6 --file kwinrulesrc --group General --key rules)"
  if [[ -n "$ORDER" || -z "$RULES" ]]; then
    if [[ ",$ORDER," != *",$RULE,"* ]]; then
      kwriteconfig6 --file kwinrulesrc --group General --key Order "${ORDER:+$ORDER,}$RULE"
    fi
  elif [[ ",$RULES," != *",$RULE,"* ]]; then
    RULES="$RULES,$RULE"
    kwriteconfig6 --file kwinrulesrc --group General --key rules "$RULES"
    kwriteconfig6 --file kwinrulesrc --group General --key count "$(awk -F, '{print NF}' <<<"$RULES")"
  fi
  dbus-send --session --type=method_call --dest=org.kde.KWin /KWin org.kde.KWin.reconfigure 2>/dev/null || true

elif [[ "$DESKTOP" == *GNOME* ]] && command -v gsettings >/dev/null; then
  # GNOME biçimi: <Super><Alt>t
  GSHORT="$(sed -E 's/Meta\+/<Super>/; s/Ctrl\+/<Control>/; s/Alt\+/<Alt>/; s/Shift\+/<Shift>/' <<<"$SHORTCUT" | tr 'A-Z' 'a-z' | sed -E 's/<super>/<Super>/; s/<control>/<Control>/; s/<alt>/<Alt>/; s/<shift>/<Shift>/')"
  say "GNOME kısayolu atanıyor: $GSHORT"
  KEY=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/translate/
  LIST="$(gsettings get org.gnome.settings-daemon.plugins.media-keys custom-keybindings)"
  if [[ "$LIST" != *"$KEY"* ]]; then
    if [[ "$LIST" == "@as []" || "$LIST" == "[]" ]]; then LIST="['$KEY']"; else LIST="${LIST%]}, '$KEY']"; fi
    gsettings set org.gnome.settings-daemon.plugins.media-keys custom-keybindings "$LIST"
  fi
  S="org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:$KEY"
  gsettings set "$S" name "Seçimi çevir"
  gsettings set "$S" command "$BIN/translate-cli popup"
  gsettings set "$S" binding "$GSHORT"
else
  warn "Masaüstü tanınmadı. Kısayolu elle ekleyin; komut: $BIN/translate-cli popup"
fi

# --- 5. Dil paketleri ---------------------------------------------------------
if [[ -z "${NO_PACKS:-}" ]]; then
  say "Çevrimdışı paketler (en-tr, tr-en ~45 MB) indiriliyor"
  "$BIN/translate-cli" packs install en-tr tr-en || warn "Paketler indirilemedi; sonra: translate-cli packs install en-tr tr-en"
fi

say "Kurulum tamam."
echo "   Kısayol: $SHORTCUT  →  bir metin seçip basın"
echo "   Durum:   translate-cli status   ·   Günlük: journalctl --user -u translate -f"
