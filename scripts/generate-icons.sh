#!/usr/bin/env bash
# packaging/assets/*.svg'den rust/assets/ dosyalarını üretir (yalnız simge değişince; ImageMagick + librsvg gerekir).
# tray-N.argb: N×N, ARGB32, ağ bayt sırası (StatusNotifierItem IconPixmap biçimi).
set -euo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ID=dev.berkay.translate_app
SVG="$REPO/packaging/assets/$ID.svg"
OUT="$REPO/rust/assets"
mkdir -p "$OUT"
cp "$SVG" "$OUT/$ID.svg"
magick -background none "RSVG:$SVG" -resize 256x256 -depth 8 -strip "$OUT/$ID.png"
for size in 22 32 48 64; do
  # RGBA → ARGB: her pikselde alfa başa alınır.
  magick -background none -density $((size * 3 / 2)) "RSVG:$SVG" -resize "${size}x${size}!" -depth 8 RGBA:- \
    | python3 -c 'import sys; d = sys.stdin.buffer.read(); sys.stdout.buffer.write(b"".join(d[i+3:i+4] + d[i:i+3] for i in range(0, len(d), 4)))' \
    > "$OUT/tray-$size.argb"
done
