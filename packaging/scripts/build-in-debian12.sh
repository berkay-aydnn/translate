#!/usr/bin/env bash
# Runs inside the Debian 12 (glibc 2.36) builder container.
# Produces:
#   - /stage/rootfs/...                       (shared FHS tree for RPM)
#   - /out/translate_<VER>-1_amd64.deb
#   - /out/Translate-<VER>-x86_64.AppImage
set -euo pipefail

FLUTTER_VERSION="3.50.1"
FLUTTER_URL="https://storage.googleapis.com/flutter_infra_release/releases/stable/linux/flutter_linux_${FLUTTER_VERSION}-stable.tar.xz"
FLUTTER_SHA256="4ad17fc8462fbcef2ba19ff4a78c0a16b7147fde1add8578e267ea62cdb92678"

log() { printf '[debian12-build %s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }

# Read version directly from /src/rust/Cargo.toml [package]
VERSION="$(python3 - <<'PY'
import pathlib, re
text = pathlib.Path("/src/rust/Cargo.toml").read_text(encoding="utf-8")
in_pkg = False
for line in text.splitlines():
    s = line.strip()
    if s.startswith("["):
        in_pkg = (s == "[package]")
        continue
    if in_pkg:
        m = re.match(r'^version\s*=\s*"([^"]+)"', s)
        if m:
            print(m.group(1))
            raise SystemExit(0)
raise SystemExit("version not found in rust/Cargo.toml")
PY
)"
RELEASE_DATE="${RELEASE_DATE:-$(date -u +%Y-%m-%d)}"
DEB_DATE="${DEB_DATE:-$(date -u -R)}"

log "Sürüm: ${VERSION} (glibc: $(ldd --version | head -n1))"

CACHE_ROOT="/work"
if [[ -d /cache ]]; then
  CACHE_ROOT="/cache"
fi

mkdir -p /work/home "${CACHE_ROOT}/cargo-home" /stage/rootfs /out
export HOME=/work/home
export CARGO_HOME="${CACHE_ROOT}/cargo-home"

# ---------------------------------------------------------------------------
# 1. Build Rust binary (translate-cli) with FXTRANSLATE_REQUIRE_SIMD=1, --locked
# ---------------------------------------------------------------------------
log "1/7 Rust kaynakları kopyalanıyor ve derleniyor (FXTRANSLATE_REQUIRE_SIMD=1, --locked, C++17)..."
rm -rf /work/rust
cp -a /src/rust /work/rust
rm -rf /work/rust/target

cd /work/rust
export FXTRANSLATE_REQUIRE_SIMD=1
export CXX=g++
export CXXFLAGS="-std=c++17"
export CARGO_HTTP_MULTIPLEXING=false
cargo build --release --locked --bin translate-cli

TRANSLATE_BIN="/work/rust/target/release/translate-cli"
[[ -x "$TRANSLATE_BIN" ]] || { echo "translate-cli derlenemedi" >&2; exit 1; }

log "translate-cli derlendi: $(du -h "$TRANSLATE_BIN" | cut -f1)"
log "translate-cli GLIBC sembolleri:"
readelf -V "$TRANSLATE_BIN" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -Vu | tail -n 5 || true
log "translate-cli AVX2 talimat kontrolü:"
AVX_HITS="$(objdump -d "$TRANSLATE_BIN" | grep -cE '\bv(padd|pmadd|fmadd|movdqu|pxor|pand)' || true)"
if [[ "$AVX_HITS" -gt 0 ]]; then
  log "AVX/AVX2 SIMD talimatları doğrulandı (${AVX_HITS} satır)."
else
  echo "[hata] translate-cli içinde AVX/SIMD talimatı bulunamadı!" >&2
  exit 1
fi

# ---------------------------------------------------------------------------
# 2. Prepare Flutter 3.50.1 (prefer read-only host copy, fallback verified download)
# ---------------------------------------------------------------------------
log "2/7 Flutter ${FLUTTER_VERSION} hazırlanıyor..."
FLUTTER_DIR="${CACHE_ROOT}/flutter-${FLUTTER_VERSION}"
PUB_CACHE_DIR="${CACHE_ROOT}/pub-cache"

if [[ ! -x "${FLUTTER_DIR}/bin/flutter" ]]; then
  rm -rf "$FLUTTER_DIR"
  if [[ -d /mnt/host-flutter && -f /mnt/host-flutter/bin/cache/flutter.version.json ]]; then
    HOST_FLUTTER_VER="$(python3 -c 'import json; print(json.load(open("/mnt/host-flutter/bin/cache/flutter.version.json")).get("frameworkVersion",""))')"
    if [[ "$HOST_FLUTTER_VER" == "$FLUTTER_VERSION" ]]; then
      log "Ana makinedeki salt okunur Flutter ${FLUTTER_VERSION} kopyalanıyor..."
      cp -a /mnt/host-flutter "$FLUTTER_DIR"
    else
      log "Ana makinedeki Flutter sürümü (${HOST_FLUTTER_VER}) != ${FLUTTER_VERSION}; sabit sürüm indirilecek."
    fi
  fi
fi

if [[ ! -x "${FLUTTER_DIR}/bin/flutter" ]]; then
  log "Flutter ${FLUTTER_VERSION} indiriliyor ve SHA-256 doğrulanıyor..."
  curl -4 --http1.1 -fsSL --retry 3 "$FLUTTER_URL" -o /tmp/flutter.tar.xz
  echo "${FLUTTER_SHA256}  /tmp/flutter.tar.xz" | sha256sum -c -
  mkdir -p "$FLUTTER_DIR"
  tar -xJf /tmp/flutter.tar.xz -C "$FLUTTER_DIR" --strip-components=1
  rm -f /tmp/flutter.tar.xz
fi

if [[ ! -d "$PUB_CACHE_DIR" || -z "$(ls -A "$PUB_CACHE_DIR" 2>/dev/null)" ]]; then
  mkdir -p "$PUB_CACHE_DIR"
  if [[ -d /mnt/host-pub-cache ]]; then
    log "Salt okunur pub-cache kopyalanıyor..."
    cp -a /mnt/host-pub-cache/. "$PUB_CACHE_DIR/"
  fi
fi
export PUB_CACHE="$PUB_CACHE_DIR"

git config --global --add safe.directory "$FLUTTER_DIR"
export PATH="${FLUTTER_DIR}/bin:$PATH"
export FLUTTER_SUPPRESS_ANALYTICS=true
flutter --suppress-analytics --version | sed -n '1,4p'

# ---------------------------------------------------------------------------
# 3. Build Flutter Linux release bundle
# ---------------------------------------------------------------------------
log "3/7 Flutter Linux release paketi derleniyor..."
rm -rf /work/app
cp -a /src/app /work/app
rm -rf /work/app/build /work/app/.dart_tool /work/app/linux/flutter/ephemeral

cd /work/app
flutter pub get --offline 2>/dev/null || flutter pub get
flutter build linux --release --no-pub

FLUTTER_BUNDLE="/work/app/build/linux/x64/release/bundle"
[[ -x "$FLUTTER_BUNDLE/translate_app" ]] || { echo "Flutter translate_app derlenemedi" >&2; exit 1; }
log "Flutter paketi hazır: $(du -sh "$FLUTTER_BUNDLE" | cut -f1)"
log "Flutter paket kütüphaneleri: $(ls "$FLUTTER_BUNDLE/lib" | tr '\n' ' ')"

# ---------------------------------------------------------------------------
# 4. Generate licenses & notices, PNG icon, and AppStream metadata
# ---------------------------------------------------------------------------
log "4/7 Lisanslar, simge ve AppStream metainfo üretiliyor..."
rm -rf /work/licenses /work/generated
mkdir -p /work/licenses /work/generated

python3 /src/packaging/scripts/generate-licenses.py \
  --repo-license /src/LICENSE \
  --mpl-text /src/packaging/assets/MPL-2.0.txt \
  --cargo-manifest /work/rust/Cargo.toml \
  --flutter-bundle "$FLUTTER_BUNDLE" \
  --out-dir /work/licenses
cp /src/rust/assets/dictionary/LICENSE.txt /work/licenses/DICTIONARY-CC-BY-SA-4.0.txt

rsvg-convert -w 256 -h 256 \
  /src/packaging/assets/dev.berkay.translate_app.svg \
  -o /work/generated/dev.berkay.translate_app.png

sed \
  -e "s|@VERSION@|${VERSION}|g" \
  -e "s|@DATE@|${RELEASE_DATE}|g" \
  /src/packaging/assets/dev.berkay.translate_app.metainfo.xml.in \
  > /work/generated/dev.berkay.translate_app.metainfo.xml

desktop-file-validate /src/packaging/assets/dev.berkay.translate_app.desktop
appstreamcli validate --no-net /work/generated/dev.berkay.translate_app.metainfo.xml
log "desktop-file-validate ve appstreamcli validate geçti."

# ---------------------------------------------------------------------------
# 5. Populate shared FHS rootfs (/stage/rootfs) for RPM, DEB, AppImage
# ---------------------------------------------------------------------------
log "5/7 Ortak dosya ağacı (/stage/rootfs) hazırlanıyor..."
ROOTFS="/stage/rootfs"
rm -rf "$ROOTFS"
install -d -m 0755 \
  "$ROOTFS/usr/bin" \
  "$ROOTFS/usr/lib/translate" \
  "$ROOTFS/usr/lib/systemd/user" \
  "$ROOTFS/usr/share/applications" \
  "$ROOTFS/usr/share/metainfo" \
  "$ROOTFS/usr/share/icons/hicolor/scalable/apps" \
  "$ROOTFS/usr/share/icons/hicolor/256x256/apps" \
  "$ROOTFS/usr/share/licenses/translate"

install -m 0755 "$TRANSLATE_BIN" "$ROOTFS/usr/bin/translate-cli"

cp -a "$FLUTTER_BUNDLE" "$ROOTFS/usr/lib/translate/app"
strip --strip-unneeded "$ROOTFS/usr/lib/translate/app/translate_app"
chmod 0755 "$ROOTFS/usr/lib/translate/app/translate_app"
find "$ROOTFS/usr/lib/translate/app" -type d -exec chmod 0755 {} +
find "$ROOTFS/usr/lib/translate/app" -type f ! -name translate_app ! -name '*.so' -exec chmod 0644 {} +
find "$ROOTFS/usr/lib/translate/app/lib" -maxdepth 1 -type f -name '*.so' -exec chmod 0755 {} +

install -m 0644 /src/packaging/assets/translate.service \
  "$ROOTFS/usr/lib/systemd/user/translate.service"
install -m 0644 /src/packaging/assets/dev.berkay.translate_app.desktop \
  "$ROOTFS/usr/share/applications/dev.berkay.translate_app.desktop"
install -m 0644 /work/generated/dev.berkay.translate_app.metainfo.xml \
  "$ROOTFS/usr/share/metainfo/dev.berkay.translate_app.metainfo.xml"
install -m 0644 /src/packaging/assets/dev.berkay.translate_app.svg \
  "$ROOTFS/usr/share/icons/hicolor/scalable/apps/dev.berkay.translate_app.svg"
install -m 0644 /work/generated/dev.berkay.translate_app.png \
  "$ROOTFS/usr/share/icons/hicolor/256x256/apps/dev.berkay.translate_app.png"

for f in LICENSE DICTIONARY-CC-BY-SA-4.0.txt FXTRANSLATE-MPL-2.0.txt THIRD-PARTY-RUST-LICENSES.txt FLUTTER-NOTICES.txt; do
  install -m 0644 "/work/licenses/$f" "$ROOTFS/usr/share/licenses/translate/$f"
done

# ---------------------------------------------------------------------------
# 6. Build DEB package
# ---------------------------------------------------------------------------
log "6/7 DEB paketi oluşturuluyor..."
DEB_DIR="/work/deb-pkg"
rm -rf "$DEB_DIR"
cp -a "$ROOTFS" "$DEB_DIR"
# Debian policy expects non-executable 0644 permissions on shared libraries
find "$DEB_DIR/usr/lib/translate/app/lib" -maxdepth 1 -type f -name '*.so' -exec chmod 0644 {} +

# Debian policy: documentation and licenses belong in /usr/share/doc/translate/
install -d -m 0755 "$DEB_DIR/usr/share/doc/translate"
mv "$DEB_DIR/usr/share/licenses/translate"/* "$DEB_DIR/usr/share/doc/translate/"
rm -rf "$DEB_DIR/usr/share/licenses"
install -m 0644 /work/licenses/debian-copyright "$DEB_DIR/usr/share/doc/translate/copyright"

cat > /tmp/changelog.Debian <<EOF
translate (${VERSION}-1) bookworm; urgency=medium

  * Linux x86_64 release with Rust daemon (translate-cli) and Flutter UI.

 -- berkay-aydnn <berkay-aydnn@users.noreply.github.com>  ${DEB_DATE}
EOF
gzip -9n -c /tmp/changelog.Debian > "$DEB_DIR/usr/share/doc/translate/changelog.Debian.gz"
chmod 0644 "$DEB_DIR/usr/share/doc/translate/changelog.Debian.gz"
rm -f /tmp/changelog.Debian

INSTALLED_SIZE="$(du -sk "$DEB_DIR/usr" | awk '{print $1}')"
install -d -m 0755 "$DEB_DIR/DEBIAN"
sed \
  -e "s|@VERSION@|${VERSION}|g" \
  -e "s|@INSTALLED_SIZE@|${INSTALLED_SIZE}|g" \
  /src/packaging/deb/control.in > "$DEB_DIR/DEBIAN/control"
chmod 0644 "$DEB_DIR/DEBIAN/control"

for script in postinst prerm postrm; do
  install -m 0755 "/src/packaging/deb/${script}" "$DEB_DIR/DEBIAN/${script}"
done

(cd "$DEB_DIR" && find usr -type f -print0 | LC_ALL=C sort -z | xargs -0 md5sum > DEBIAN/md5sums)
chmod 0644 "$DEB_DIR/DEBIAN/md5sums"

DEB_OUT="/out/translate_${VERSION}-1_amd64.deb"
dpkg-deb --root-owner-group --build "$DEB_DIR" "$DEB_OUT"
log "DEB üretildi: $DEB_OUT ($(du -h "$DEB_OUT" | cut -f1))"

# ---------------------------------------------------------------------------
# 7. Build AppImage
# ---------------------------------------------------------------------------
log "7/7 AppImage oluşturuluyor..."
APPDIR="/work/AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR"
cp -a "$ROOTFS/usr" "$APPDIR/usr"
# AppImage does not install systemd units directly
rm -rf "$APPDIR/usr/lib/systemd"

install -m 0755 /src/packaging/appimage/AppRun "$APPDIR/AppRun"
install -m 0644 "$ROOTFS/usr/share/applications/dev.berkay.translate_app.desktop" \
  "$APPDIR/dev.berkay.translate_app.desktop"
install -m 0644 "$ROOTFS/usr/share/icons/hicolor/256x256/apps/dev.berkay.translate_app.png" \
  "$APPDIR/dev.berkay.translate_app.png"
install -m 0644 "$ROOTFS/usr/share/icons/hicolor/scalable/apps/dev.berkay.translate_app.svg" \
  "$APPDIR/dev.berkay.translate_app.svg"
ln -sf dev.berkay.translate_app.png "$APPDIR/.DirIcon"

APPIMAGE_OUT="/out/Translate-${VERSION}-x86_64.AppImage"
rm -f "$APPIMAGE_OUT"
ARCH=x86_64 appimagetool --no-appstream \
  --runtime-file /opt/appimagetool/runtime-x86_64 \
  "$APPDIR" "$APPIMAGE_OUT"
chmod 0755 "$APPIMAGE_OUT"
log "AppImage üretildi: $APPIMAGE_OUT ($(du -h "$APPIMAGE_OUT" | cut -f1))"

# Save version for RPM step
printf '%s\n' "$VERSION" > /stage/VERSION
log "Debian 12 derleme ve DEB/AppImage paketleme tamamlandı."
