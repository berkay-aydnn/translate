#!/usr/bin/env bash
# Shared rootless Podman helper for packaging scripts.
# Uses native rootless podman when available; automatically falls back to
# single-UID userns (unshare -r -m) when newuidmap is unavailable (e.g. NoNewPrivs).

set -euo pipefail

PODMAN_MODE=""
PODMAN_FALLBACK_BASE="${TRANSLATE_PODMAN_ROOT:-${TMPDIR:-/tmp}/translate-packaging-podman-$(id -u)}"

podman_init() {
  if ! command -v podman >/dev/null 2>&1; then
    echo "[error] podman bulunamadı. Rootless podman gereklidir." >&2
    return 1
  fi
  if podman images >/dev/null 2>&1; then
    PODMAN_MODE="native"
  else
    PODMAN_MODE="single-uid"
    mkdir -p "$PODMAN_FALLBACK_BASE/root" "$PODMAN_FALLBACK_BASE/runroot" "$PODMAN_FALLBACK_BASE/tmp"
    echo "[info] podman newuidmap kullanılamıyor; tek-UID rootless yedek kipine geçildi ($PODMAN_FALLBACK_BASE)." >&2
  fi
}

podman_exec() {
  if [[ -z "$PODMAN_MODE" ]]; then
    podman_init
  fi
  if [[ "$PODMAN_MODE" == "native" ]]; then
    podman "$@"
  else
    _CONTAINERS_USERNS_CONFIGURED=done \
    _CONTAINERS_ROOTLESS_UID="$(id -u)" \
    _CONTAINERS_ROOTLESS_GID="$(id -g)" \
    unshare -r -m podman \
      --root "$PODMAN_FALLBACK_BASE/root" \
      --runroot "$PODMAN_FALLBACK_BASE/runroot" \
      --tmpdir "$PODMAN_FALLBACK_BASE/tmp" \
      --storage-opt ignore_chown_errors=true \
      "$@"
  fi
}

podman_build() {
  if [[ -z "$PODMAN_MODE" ]]; then
    podman_init
  fi
  if [[ "$PODMAN_MODE" == "native" ]]; then
    podman build "$@"
  else
    podman_exec build --isolation=chroot --network=host "$@"
  fi
}

# Usage: podman_run [--offline] <extra podman run args...>
podman_run() {
  if [[ -z "$PODMAN_MODE" ]]; then
    podman_init
  fi
  local net_args=()
  if [[ "${1:-}" == "--offline" ]]; then
    shift
    net_args=(--network=none)
  elif [[ "$PODMAN_MODE" == "single-uid" ]]; then
    net_args=(--network=host)
  fi
  podman_exec run --rm --security-opt label=disable "${net_args[@]}" "$@"
}
