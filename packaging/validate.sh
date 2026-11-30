#!/usr/bin/env bash
# Container-only verification suite for dist/ RPM, DEB, and AppImage packages.
# NEVER installs anything on the host, NEVER touches host port 47321,
# NEVER writes to host user config/data, and NEVER makes online Google requests.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$REPO_ROOT/dist"
PACKS_SRC="${PACKS_SRC:-$HOME/.local/share/translate/packs}"

# shellcheck source=packaging/podman-common.sh
source "$SCRIPT_DIR/podman-common.sh"

log() { printf '\n[validate %s] === %s ===\n' "$(date -u +%H:%M:%S)" "$*"; }

VERSION="$(awk '
  /^\[/ { in_pkg = ($0 == "[package]") }
  in_pkg && /^version[[:space:]]*=/ {
    gsub(/^[^"]*"|".*$/, "")
    print
    exit
  }
' "$REPO_ROOT/rust/Cargo.toml")"

RPM_FILE="$DIST_DIR/translate-${VERSION}-1.x86_64.rpm"
DEB_FILE="$DIST_DIR/translate_${VERSION}-1_amd64.deb"
APPIMAGE_FILE="$DIST_DIR/Translate-${VERSION}-x86_64.AppImage"

for f in "$RPM_FILE" "$DEB_FILE" "$APPIMAGE_FILE"; do
  [[ -f "$f" ]] || { echo "[hata] Eksik çıktı: $f (önce ./packaging/build.sh çalıştırın)" >&2; exit 1; }
done

[[ -d "$PACKS_SRC/en-tr" ]] || { echo "[hata] Çevrimdışı test modeli bulunamadı: $PACKS_SRC/en-tr" >&2; exit 1; }

podman_init

# Common runtime & ldd test snippet executed inside target distro containers
RUNTIME_CHECK_SCRIPT='
set -euo pipefail
PORT="$1"

echo "--- Installed files check ---"
for p in \
  /usr/bin/translate-cli \
  /usr/lib/translate/app/translate_app \
  /usr/lib/systemd/user/translate.service \
  /usr/share/applications/dev.berkay.translate_app.desktop \
  /usr/share/metainfo/dev.berkay.translate_app.metainfo.xml \
  /usr/share/icons/hicolor/scalable/apps/dev.berkay.translate_app.svg \
  /usr/share/icons/hicolor/256x256/apps/dev.berkay.translate_app.png; do
  test -e "$p" || { echo "MISSING: $p" >&2; exit 1; }
done
echo "All expected installed paths present."

echo "--- ldd check (translate-cli, translate_app, bundled libs) ---"
LDD_FAIL=0
for bin in /usr/bin/translate-cli /usr/lib/translate/app/translate_app /usr/lib/translate/app/lib/*.so; do
  [ -e "$bin" ] || continue
  echo "ldd $bin"
  OUT="$(LD_LIBRARY_PATH=/usr/lib/translate/app/lib ldd "$bin" 2>&1)"
  if echo "$OUT" | grep -q "not found"; then
    echo "$OUT" | grep "not found" >&2
    LDD_FAIL=1
  fi
done
test "$LDD_FAIL" -eq 0 || { echo "ldd missing libraries!" >&2; exit 1; }
echo "ldd OK: zero missing shared libraries."

echo "--- translate-cli help ---"
translate-cli help | sed -n '1,5p'

echo "--- Offline daemon + status + en-tr translation (port=$PORT) ---"
export TRANSLATE_APP_HOME=/tmp/translate-test-home
export TRANSLATE_APP_PORT="$PORT"
rm -rf "$TRANSLATE_APP_HOME"
mkdir -p "$TRANSLATE_APP_HOME/data/packs"
cp -a /mnt/host-packs/en-tr "$TRANSLATE_APP_HOME/data/packs/en-tr"

translate-cli daemon > /tmp/daemon.log 2>&1 &
DAEMON_PID=$!
trap "kill $DAEMON_PID 2>/dev/null || true" EXIT

READY=0
for _ in $(seq 1 50); do
  if translate-cli status > /tmp/status.json 2>/dev/null; then
    READY=1
    break
  fi
  sleep 0.2
done
if [ "$READY" -ne 1 ]; then
  echo "Daemon did not start! Log:" >&2
  cat /tmp/daemon.log >&2
  exit 1
fi
cat /tmp/status.json

TRANS="$(translate-cli --engine offline --from en --to tr "Hello world")"
echo "OFFLINE_TRANSLATION: $TRANS"
test -n "$TRANS"

translate-cli stop
wait "$DAEMON_PID" 2>/dev/null || true
trap - EXIT
rm -rf "$TRANSLATE_APP_HOME" /tmp/daemon.log /tmp/status.json
'

# ---------------------------------------------------------------------------
# 1. Linters: rpmlint, lintian, desktop-file-validate, appstreamcli
# ---------------------------------------------------------------------------
log "1/5 Statik denetimler (lintian, desktop-file-validate, appstreamcli - Debian 12)"
podman_run --offline \
  -v "$DIST_DIR:/dist:ro" \
  localhost/translate-builder-debian12:latest \
  bash -c '
    set -euo pipefail
    DEB="/dist/translate_'"${VERSION}"'-1_amd64.deb"
    echo "--- dpkg-deb control ---"
    dpkg-deb -I "$DEB"
    if dpkg-deb -f "$DEB" Depends Recommends | grep -qiE "\bnode(js)?\b"; then
      echo "ERROR: Node dependency found in DEB!" >&2
      exit 1
    fi
    echo "--- lintian (raw) ---"
    LINTIAN_OUT="$(lintian "$DEB" 2>&1 || true)"
    printf "%s\n" "$LINTIAN_OUT"
    UNEXPECTED_ERRS="$(printf "%s\n" "$LINTIAN_OUT" | grep -E "^E: " | grep -vE "embedded-library (freetype|libjpeg) \[usr/lib/translate/app/lib/libflutter_linux_gtk\.so\]" || true)"
    if [ -n "$UNEXPECTED_ERRS" ]; then
      echo "UNEXPECTED LINTIAN ERRORS:" >&2
      printf "%s\n" "$UNEXPECTED_ERRS" >&2
      exit 1
    fi
    echo "LINTIAN_UNEXPECTED_ERRORS=0"

    TMPD="$(mktemp -d)"
    dpkg-deb -x "$DEB" "$TMPD"
    desktop-file-validate "$TMPD/usr/share/applications/dev.berkay.translate_app.desktop"
    echo "DESKTOP_FILE_VALIDATE=PASS"
    appstreamcli validate --no-net "$TMPD/usr/share/metainfo/dev.berkay.translate_app.metainfo.xml"
    echo "APPSTREAMCLI_VALIDATE=PASS"
    rm -rf "$TMPD"
  '

log "2/5 Statik denetimler (rpmlint, desktop-file-validate, appstreamcli - Fedora)"
podman_run --offline \
  -v "$DIST_DIR:/dist:ro" \
  localhost/translate-builder-rpm:latest \
  bash -c '
    set -euo pipefail
    RPM="/dist/translate-'"${VERSION}"'-1.x86_64.rpm"
    echo "--- rpm requires ---"
    rpm -qpR "$RPM"
    echo "--- rpm recommends ---"
    rpm -qp --recommends "$RPM"
    if rpm -qpR "$RPM" | grep -qiE "\bnode(js)?\b"; then
      echo "ERROR: Node dependency found in RPM!" >&2
      exit 1
    fi
    echo "--- rpmlint (raw) ---"
    RPMLINT_OUT="$(rpmlint "$RPM" 2>&1 || true)"
    printf "%s\n" "$RPMLINT_OUT"
    UNEXPECTED_RPM_ERRS="$(printf "%s\n" "$RPMLINT_OUT" | grep -E ": E: " | grep -vE "(invalid-soname /usr/lib/translate/app/lib/libflutter_linux_gtk\.so|explicit-lib-dependency (libnotify|libstdc\+\+)|spelling-error)" || true)"
    if [ -n "$UNEXPECTED_RPM_ERRS" ]; then
      echo "UNEXPECTED RPMLINT ERRORS:" >&2
      printf "%s\n" "$UNEXPECTED_RPM_ERRS" >&2
      exit 1
    fi
    echo "RPMLINT_UNEXPECTED_ERRORS=0"
  '

# ---------------------------------------------------------------------------
# 2. RPM install + runtime + offline translation + uninstall on Fedora
# ---------------------------------------------------------------------------
log "3/5 RPM kurulum/çalıştırma/kaldırma doğrulaması (fedora:latest)"
podman_run \
  -v "$DIST_DIR:/dist:ro" \
  -v "$PACKS_SRC:/mnt/host-packs:ro" \
  registry.fedoraproject.org/fedora:latest \
  bash -c "
    set -euo pipefail
    dnf install -y --setopt=install_weak_deps=False /dist/translate-${VERSION}-1.x86_64.rpm
    bash -c $(printf '%q' "$RUNTIME_CHECK_SCRIPT") _ 47391
    echo '--- Uninstall check (Fedora) ---'
    dnf remove -y translate
    for p in /usr/bin/translate-cli /usr/lib/translate/app /usr/lib/systemd/user/translate.service /usr/share/applications/dev.berkay.translate_app.desktop /usr/share/metainfo/dev.berkay.translate_app.metainfo.xml; do
      if [ -e \"\$p\" ]; then
        echo \"LEFTOVER AFTER UNINSTALL: \$p\" >&2
        exit 1
      fi
    done
    echo 'FEDORA_RPM_VALIDATION=PASS'
  "

# ---------------------------------------------------------------------------
# 3. DEB install + runtime + offline translation + uninstall on Debian 12 & Ubuntu 24.04
# ---------------------------------------------------------------------------
log "4/5 DEB kurulum/çalıştırma/kaldırma doğrulaması (debian:12 ve ubuntu:24.04)"
for IMG_PORT in "docker.io/library/debian:12|47392|DEBIAN12" "docker.io/library/ubuntu:24.04|47393|UBUNTU2404"; do
  IMG="${IMG_PORT%%|*}"
  REST="${IMG_PORT#*|}"
  PORT="${REST%%|*}"
  LABEL="${REST#*|}"
  log "DEB doğrulaması: $IMG (port=$PORT)"
  podman_run \
    -v "$DIST_DIR:/dist:ro" \
    -v "$PACKS_SRC:/mnt/host-packs:ro" \
    "$IMG" \
    bash -c "
      set -euo pipefail
      export DEBIAN_FRONTEND=noninteractive
      if [ -n '${APT_MIRROR:-}' ] && [ -f /etc/apt/sources.list.d/debian.sources ]; then
        sed -i 's|http://deb.debian.org/debian|http://${APT_MIRROR:-deb.debian.org}/debian|g' /etc/apt/sources.list.d/debian.sources
      fi
      if [ -n '${UBUNTU_MIRROR:-}' ] && [ -f /etc/apt/sources.list.d/ubuntu.sources ]; then
        sed -i -E 's|http://(archive|security)\.ubuntu\.com/ubuntu|http://${UBUNTU_MIRROR:-archive.ubuntu.com}/ubuntu|g' /etc/apt/sources.list.d/ubuntu.sources
      fi
      apt-get -o APT::Sandbox::User=root -o Acquire::ForceIPv4=true update -qq
      apt-get -o APT::Sandbox::User=root -o Acquire::ForceIPv4=true install -y --no-install-recommends /dist/translate_${VERSION}-1_amd64.deb
      bash -c $(printf '%q' "$RUNTIME_CHECK_SCRIPT") _ ${PORT}
      echo '--- Uninstall check ($LABEL) ---'
      apt-get purge -y translate
      for p in /usr/bin/translate-cli /usr/lib/translate/app /usr/lib/systemd/user/translate.service /usr/share/applications/dev.berkay.translate_app.desktop /usr/share/metainfo/dev.berkay.translate_app.metainfo.xml; do
        if [ -e \"\$p\" ]; then
          echo \"LEFTOVER AFTER UNINSTALL: \$p\" >&2
          exit 1
        fi
      done
      echo '${LABEL}_DEB_VALIDATION=PASS'
    "
done

# ---------------------------------------------------------------------------
# 4. AppImage --appimage-extract-and-run validation (Debian 12, offline)
# ---------------------------------------------------------------------------
log "5/5 AppImage doğrulaması (--appimage-extract-and-run, çevrimdışı)"
podman_run --offline \
  -v "$DIST_DIR:/dist:ro" \
  -v "$PACKS_SRC:/mnt/host-packs:ro" \
  localhost/translate-builder-debian12:latest \
  bash -c '
    set -euo pipefail
    AI="/dist/Translate-'"${VERSION}"'-x86_64.AppImage"
    export TRANSLATE_APP_HOME=/tmp/ai-home
    export TRANSLATE_APP_PORT=47394
    rm -rf "$TRANSLATE_APP_HOME"
    mkdir -p "$TRANSLATE_APP_HOME/data/packs"
    cp -a /mnt/host-packs/en-tr "$TRANSLATE_APP_HOME/data/packs/en-tr"

    echo "--- AppImage --appimage-extract-and-run help ---"
    "$AI" --appimage-extract-and-run help | sed -n '1,5p'

    echo "--- AppImage --appimage-extract-and-run daemon + status + offline translate ---"
    "$AI" --appimage-extract-and-run daemon > /tmp/ai-daemon.log 2>&1 &
    AI_PID=$!
    trap "kill $AI_PID 2>/dev/null || true" EXIT

    READY=0
    for _ in $(seq 1 50); do
      if "$AI" --appimage-extract-and-run status > /tmp/ai-status.json 2>/dev/null; then
        READY=1
        break
      fi
      sleep 0.2
    done
    if [ "$READY" -ne 1 ]; then
      echo "AppImage daemon failed to start! Log:" >&2
      cat /tmp/ai-daemon.log >&2
      exit 1
    fi
    cat /tmp/ai-status.json

    TRANS="$("$AI" --appimage-extract-and-run --engine offline --from en --to tr "Hello world")"
    echo "APPIMAGE_OFFLINE_TRANSLATION: $TRANS"
    test -n "$TRANS"

    "$AI" --appimage-extract-and-run stop
    wait "$AI_PID" 2>/dev/null || true
    trap - EXIT

    echo "--- AppImage extract layout & ldd check ---"
    TMP_EX="$(mktemp -d)"
    (cd "$TMP_EX" && "$AI" --appimage-extract >/dev/null)
    test -x "$TMP_EX/squashfs-root/usr/bin/translate-cli"
    test -x "$TMP_EX/squashfs-root/usr/lib/translate/app/translate_app"
    for f in LICENSE DICTIONARY-CC-BY-SA-4.0.txt FXTRANSLATE-MPL-2.0.txt THIRD-PARTY-RUST-LICENSES.txt FLUTTER-NOTICES.txt; do
      test -f "$TMP_EX/squashfs-root/usr/share/licenses/translate/$f"
    done
    for bin in "$TMP_EX/squashfs-root/usr/bin/translate-cli" \
               "$TMP_EX/squashfs-root/usr/lib/translate/app/translate_app" \
               "$TMP_EX/squashfs-root/usr/lib/translate/app/lib/"*.so; do
      [ -e "$bin" ] || continue
      if LD_LIBRARY_PATH="$TMP_EX/squashfs-root/usr/lib/translate/app/lib" ldd "$bin" 2>&1 | grep -q "not found"; then
        echo "AppImage ldd missing lib in $bin" >&2
        exit 1
      fi
    done
    rm -rf "$TMP_EX" "$TRANSLATE_APP_HOME" /tmp/ai-daemon.log /tmp/ai-status.json
    echo "APPIMAGE_VALIDATION=PASS"
  '

log "Tüm konteyner doğrulamaları başarıyla tamamlandı."
