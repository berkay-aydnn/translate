#!/usr/bin/env bash
# `install-linux.sh` kurulumunu (kısayollar ve simgeler dahil) ve eski Node kurulumunu kaldırır.
# Ayarlar (~/.config/translate), geçmiş ve paketler varsayılan olarak korunur.
#   PURGE=1 ./scripts/uninstall-linux.sh   # ayarları, geçmişi ve paketleri de sil
#
# Kurulum sırasında kenara alınmış bir Node kurulumu varsa geri konur; onu da kaldırmak için
# betiği ikinci kez çalıştırın.
set -uo pipefail

DATA="${XDG_DATA_HOME:-$HOME/.local/share}/translate"
CONF="${XDG_CONFIG_HOME:-$HOME/.config}/translate"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
UNIT="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/translate.service"
LIB="$HOME/.local/lib/translate"
LINK="$HOME/.local/bin/translate-cli"

purge() {
  if [[ -n "${PURGE:-}" ]]; then
    rm -rf "$DATA" "$CONF"
    echo "Ayarlar, geçmiş ve dil paketleri de silindi."
  else
    echo "Kaldırıldı. Ayarlar ($CONF) ve paketler ($DATA/packs) korundu; silmek için PURGE=1."
  fi
}

# --- Rust sürümü --------------------------------------------------------------
if [[ -x "$LIB/translate-cli" ]]; then
  # Kenara alınmış Node arayüzü geri konabilsin diye yeni arayüz önce silinir.
  if compgen -G "$DATA/app.node-yedek*" >/dev/null; then rm -rf "$DATA/app"; fi
  "$LIB/translate-cli" setup --remove || { echo "setup --remove başarısız; dosyalar silinmedi." >&2; exit 1; }
  if [[ -L "$LINK" && "$(readlink "$LINK")" == "$LIB/translate-cli" ]]; then rm -f "$LINK"; fi
  rm -f "$LIB/translate-cli"
  rmdir "$LIB" 2>/dev/null
  if grep -qs 'translate-cli\.js' "$UNIT" "$LINK"; then
    echo "Eski Node kurulumu geri kondu. Onu da kaldırmak için betiği tekrar çalıştırın."
    exit 0
  fi
  rm -rf "$DATA/app"
  purge
  exit 0
fi

# --- Eski Node kurulumu -------------------------------------------------------
systemctl --user --no-block disable --now translate.service 2>/dev/null
rm -f "$UNIT"
timeout 20 systemctl --user daemon-reload 2>/dev/null

rm -f "$LINK" "$APPS/dev.berkay.translate-popup.desktop" "$APPS/dev.berkay.translate_app.desktop"

if command -v kwriteconfig6 >/dev/null; then
  KGA=(busctl --user call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel)
  "${KGA[@]}" setShortcutKeys 'asa(ai)u' 4 dev.berkay.translate-popup.desktop _launch "Seçimi Çevir" "Seçimi Çevir" 0 2 >/dev/null 2>&1
  "${KGA[@]}" unregister ss dev.berkay.translate-popup.desktop _launch >/dev/null 2>&1
  kbuildsycoca6 >/dev/null 2>&1
  kwriteconfig6 --file kglobalshortcutsrc --group services --group dev.berkay.translate-popup.desktop --key _launch --delete
  for key in Order rules; do
    CUR="$(kreadconfig6 --file kwinrulesrc --group General --key "$key")"
    [[ ",$CUR," != *",translate-popup,"* ]] && continue
    NEW="$(tr ',' '\n' <<<"$CUR" | grep -vx translate-popup | paste -sd, -)"
    kwriteconfig6 --file kwinrulesrc --group General --key "$key" "$NEW"
    [[ "$key" == rules ]] && kwriteconfig6 --file kwinrulesrc --group General --key count "$( [[ -z "$NEW" ]] && echo 0 || awk -F, '{print NF}' <<<"$NEW")"
  done
  for k in Description title titlematch wmclass wmclassmatch placement placementrule above aboverule skiptaskbar skiptaskbarrule skipswitcher skipswitcherrule noborder noborderrule; do
    kwriteconfig6 --file kwinrulesrc --group translate-popup --key "$k" --delete
  done
  dbus-send --session --type=method_call --dest=org.kde.KWin /KWin org.kde.KWin.reconfigure 2>/dev/null
fi

if command -v gsettings >/dev/null && gsettings list-schemas 2>/dev/null | grep -q media-keys; then
  KEY=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/translate/
  LIST="$(gsettings get org.gnome.settings-daemon.plugins.media-keys custom-keybindings)"
  NEW="$(sed -E "s#, '$KEY'##; s#'$KEY', ##; s#'$KEY'##" <<<"$LIST")"
  [[ "$NEW" != "$LIST" ]] && gsettings set org.gnome.settings-daemon.plugins.media-keys custom-keybindings "$NEW"
fi

rm -rf "$DATA/daemon" "$DATA/plugins" "$DATA/app"
purge
