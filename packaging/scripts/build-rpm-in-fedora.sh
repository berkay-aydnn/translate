#!/usr/bin/env bash
# Runs inside the Fedora RPM packager container.
# Packages /stage/rootfs (built in Debian 12) into /out/translate-<VER>-1.x86_64.rpm.
set -euo pipefail

log() { printf '[rpm-build %s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }

VERSION="$(cat /stage/VERSION)"
DATE_RPM="$(LC_ALL=C date -u '+%a %b %d %Y')"

log "RPM paketleniyor: translate-${VERSION}-1.x86_64.rpm"

TOPDIR="/work/rpmbuild"
rm -rf "$TOPDIR"
mkdir -p "$TOPDIR"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}

cp -a /stage/rootfs "$TOPDIR/SOURCES/stage"

sed \
  -e "s|@VERSION@|${VERSION}|g" \
  -e "s|@DATE_RPM@|${DATE_RPM}|g" \
  /src/packaging/rpm/translate.spec.in > "$TOPDIR/SPECS/translate.spec"

rpmbuild --define "_topdir $TOPDIR" -bb "$TOPDIR/SPECS/translate.spec"

RPM_BUILT="$TOPDIR/RPMS/x86_64/translate-${VERSION}-1.x86_64.rpm"
[[ -f "$RPM_BUILT" ]] || { echo "RPM bulunamadı: $RPM_BUILT" >&2; exit 1; }

cp -f "$RPM_BUILT" "/out/translate-${VERSION}-1.x86_64.rpm"
log "RPM üretildi: /out/translate-${VERSION}-1.x86_64.rpm ($(du -h "/out/translate-${VERSION}-1.x86_64.rpm" | cut -f1))"

log "RPM bağımlılıkları:"
rpm -qpR "/out/translate-${VERSION}-1.x86_64.rpm"
log "RPM önerilenler:"
rpm -qp --recommends "/out/translate-${VERSION}-1.x86_64.rpm"
