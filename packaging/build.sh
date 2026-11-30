#!/usr/bin/env bash
# Single-command packaging script for Linux x86_64 RPM, DEB, and AppImage.
# Produces outputs into <repo>/dist/.
#
# Usage:
#   ./packaging/build.sh
#
# Optional env vars:
#   FLUTTER_SRC          Host Flutter 3.50.1 path to mount read-only (default: ~/development/flutter)
#   PUB_CACHE_SRC        Host pub cache path to mount read-only (default: ~/.pub-cache)
#   REBUILD_IMAGES=1     Force rebuild of builder container images
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$REPO_ROOT/dist"

# shellcheck source=packaging/podman-common.sh
source "$SCRIPT_DIR/podman-common.sh"

log() { printf '[build.sh %s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }

# Read version from rust/Cargo.toml
VERSION="$(awk '
  /^\[/ { in_pkg = ($0 == "[package]") }
  in_pkg && /^version[[:space:]]*=/ {
    gsub(/^[^"]*"|".*$/, "")
    print
    exit
  }
' "$REPO_ROOT/rust/Cargo.toml")"

if [[ -z "$VERSION" ]]; then
  echo "[hata] rust/Cargo.toml içinden sürüm okunamadı." >&2
  exit 1
fi

log "Proje sürümü: $VERSION"
podman_init

DEBIAN_IMAGE="localhost/translate-builder-debian12:latest"
RPM_IMAGE="localhost/translate-builder-rpm:latest"

if [[ "${REBUILD_IMAGES:-0}" == "1" ]] || ! podman_exec image exists "$DEBIAN_IMAGE" >/dev/null 2>&1; then
  log "Debian 12 (glibc 2.36) derleme imajı oluşturuluyor..."
  DEB_BUILD_ARGS=()
  if [[ -n "${APT_MIRROR:-}" ]]; then
    DEB_BUILD_ARGS+=(--build-arg "APT_MIRROR=${APT_MIRROR}")
  fi
  podman_build "${DEB_BUILD_ARGS[@]}" -t "$DEBIAN_IMAGE" -f "$SCRIPT_DIR/Containerfile.debian12" "$SCRIPT_DIR"
else
  log "Debian 12 derleme imajı önbellekten kullanılıyor ($DEBIAN_IMAGE)."
fi

if [[ "${REBUILD_IMAGES:-0}" == "1" ]] || ! podman_exec image exists "$RPM_IMAGE" >/dev/null 2>&1; then
  log "Fedora RPM paketleme imajı oluşturuluyor..."
  podman_build -t "$RPM_IMAGE" -f "$SCRIPT_DIR/Containerfile.rpm" "$SCRIPT_DIR"
else
  log "Fedora RPM paketleme imajı önbellekten kullanılıyor ($RPM_IMAGE)."
fi

STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/translate-stage-XXXXXX")"
cleanup() {
  chmod -R u+w "$STAGE_DIR" 2>/dev/null || true
  rm -rf "$STAGE_DIR"
}
trap cleanup EXIT

mkdir -p "$DIST_DIR"

EXTRA_MOUNTS=()
if [[ "${NO_CACHE:-0}" != "1" ]]; then
  EXTRA_MOUNTS+=(-v "translate-pkg-cache:/cache:rw")
fi
FLUTTER_SRC="${FLUTTER_SRC:-$HOME/development/flutter}"
if [[ -d "$FLUTTER_SRC" && -f "$FLUTTER_SRC/bin/cache/flutter.version.json" ]]; then
  log "Salt okunur Flutter bağlanıyor: $FLUTTER_SRC"
  EXTRA_MOUNTS+=(-v "$FLUTTER_SRC:/mnt/host-flutter:ro")
fi

PUB_CACHE_SRC="${PUB_CACHE_SRC:-$HOME/.pub-cache}"
if [[ -d "$PUB_CACHE_SRC" ]]; then
  log "Salt okunur pub-cache bağlanıyor: $PUB_CACHE_SRC"
  EXTRA_MOUNTS+=(-v "$PUB_CACHE_SRC:/mnt/host-pub-cache:ro")
fi

log "Debian 12 konteynerinde Rust + Flutter + DEB + AppImage üretiliyor..."
podman_run \
  -v "$REPO_ROOT:/src:ro" \
  -v "$DIST_DIR:/out:rw" \
  -v "$STAGE_DIR:/stage:rw" \
  "${EXTRA_MOUNTS[@]}" \
  "$DEBIAN_IMAGE" \
  /bin/bash /src/packaging/scripts/build-in-debian12.sh

log "Fedora konteynerinde RPM paketi üretiliyor..."
podman_run \
  -v "$REPO_ROOT:/src:ro" \
  -v "$STAGE_DIR:/stage:ro" \
  -v "$DIST_DIR:/out:rw" \
  "$RPM_IMAGE" \
  /bin/bash /src/packaging/scripts/build-rpm-in-fedora.sh

log "Üretilen paketler ($DIST_DIR):"
ls -lh \
  "$DIST_DIR/translate-${VERSION}-1.x86_64.rpm" \
  "$DIST_DIR/translate_${VERSION}-1_amd64.deb" \
  "$DIST_DIR/Translate-${VERSION}-x86_64.AppImage"
