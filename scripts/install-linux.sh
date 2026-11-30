#!/usr/bin/env bash
# Çeviri uygulamasını kaynak koddan derleyip mevcut kullanıcı için kurar (sudo ve Node.js gerekmez).
# RPM/DEB/AppImage kullanıyorsanız bu betiğe gerek yoktur: `translate-cli setup` yeterlidir.
#
#   ./scripts/install-linux.sh                              # varsayılan kısayol: Alt+Q
#   ./scripts/install-linux.sh --shortcut Ctrl+Alt+Y        # ya da SHORTCUT="Ctrl+Alt+Y"
#   ./scripts/install-linux.sh --dry-run                    # derler, kullanıcı dizinine yazmaz
#
# Diğer argümanlar da `translate-cli setup` komutuna aktarılır (--ocr-shortcut, --no-service, --no-shortcut).
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}/translate"
LIB="$HOME/.local/lib/translate"
BIN="$HOME/.local/bin"

say()  { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[!]\033[0m %s\n' "$*"; }
die()  { printf '\033[1;31m[x]\033[0m %s\n' "$*" >&2; exit 1; }
# <yol>.node-yedek, doluysa <yol>.node-yedek.2 … (setup ile aynı adlandırma)
node_backup_name() {
  local name="$1.node-yedek" n=2
  while [[ -e "$name" || -L "$name" ]]; do name="$1.node-yedek.$n"; n=$((n + 1)); done
  printf '%s\n' "$name"
}

DRY_RUN=
ARGS=()
for arg in "$@"; do
  [[ "$arg" == --dry-run ]] && DRY_RUN=1
  [[ "$arg" == --remove ]] && die "Kaldırmak için: ./scripts/uninstall-linux.sh"
  ARGS+=("$arg")
done
[[ -n "${SHORTCUT:-}" ]] && ARGS=(--shortcut "$SHORTCUT" "${ARGS[@]}")

# --- 1. Derleme ---------------------------------------------------------------
CARGO="$(command -v cargo || true)"
[[ -n "$CARGO" || ! -x "$HOME/.cargo/bin/cargo" ]] || CARGO="$HOME/.cargo/bin/cargo"
[[ -n "$CARGO" ]] || die "cargo bulunamadı. Rust araç zincirini kurun (https://rustup.rs ya da: sudo dnf install cargo) ve betiği tekrar çalıştırın. Derlemek istemiyorsanız RPM/DEB/AppImage paketini kullanın."
say "translate-cli derleniyor (release)"
(cd "$REPO/rust" && "$CARGO" build --release --locked)
BUILT="${CARGO_TARGET_DIR:-$REPO/rust/target}"
[[ "$BUILT" == /* ]] || BUILT="$REPO/rust/$BUILT"
BUILT="$BUILT/release/translate-cli"
[[ -x "$BUILT" ]] || die "Derlenen dosya bulunamadı: $BUILT"

BUNDLE="$REPO/app/build/linux/x64/release/bundle"
if [[ -n "$DRY_RUN" ]]; then
  say "[dry-run] $LIB/translate-cli, $BIN/translate-cli ve (varsa) $DATA/app yazılacaktı"
  exec "$BUILT" setup "${ARGS[@]}"
fi

# --- 2. Dosyaları kopyala -----------------------------------------------------
say "translate-cli $LIB altına kopyalanıyor"
mkdir -p "$LIB" "$BIN" "$DATA"
install -m 0755 "$BUILT" "$LIB/translate-cli.yeni"
mv -f "$LIB/translate-cli.yeni" "$LIB/translate-cli"   # çalışan daemon varken de değiştirilebilir

if [[ -x "$BUNDLE/translate_app" ]]; then
  say "Flutter arayüzü kopyalanıyor"
  # Eski Node kurulumunun arayüzü silinmez; kaldırırken geri konur.
  UNIT="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/translate.service"
  if [[ -d "$DATA/app" ]] && grep -qs 'translate-cli\.js' "$UNIT" "$BIN/translate-cli"; then
    mv "$DATA/app" "$(node_backup_name "$DATA/app")"
  fi
  rm -rf "$DATA/app"
  cp -r "$BUNDLE" "$DATA/app"
else
  warn "Flutter arayüzü derlenmemiş ($BUNDLE). Derlemek için: (cd app && flutter build linux --release)"
fi

# --- 3. Kullanıcı kurulumu (servis, kısayollar, simgeler, KWin kuralı) --------
# setup, eski Node sarmalayıcısını ($BIN/translate-cli) kenara alır; bağlantı ondan sonra kurulur.
STATUS=0
"$LIB/translate-cli" setup "${ARGS[@]}" || STATUS=$?

if [[ -L "$BIN/translate-cli" || ! -e "$BIN/translate-cli" ]]; then
  ln -sfn "$LIB/translate-cli" "$BIN/translate-cli"
else
  warn "$BIN/translate-cli başka bir dosya; üzerine yazılmadı. Yeni sürüm: $LIB/translate-cli"
fi
case ":$PATH:" in *":$BIN:"*) ;; *) warn "$BIN PATH içinde değil; kısayol yine de çalışır.";; esac
exit "$STATUS"
