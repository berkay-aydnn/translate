#!/usr/bin/env python3
"""Generate license and notice files for RPM, DEB, and AppImage packages.

Outputs in --out-dir:
  - LICENSE                         (project MIT license)
  - FXTRANSLATE-MPL-2.0.txt         (fxtranslate metadata + source URL + full MPL-2.0 text)
  - THIRD-PARTY-RUST-LICENSES.txt   (generated from cargo metadata --locked)
  - FLUTTER-NOTICES.txt             (decompressed from Flutter bundle NOTICES.Z)
  - debian-copyright                (DEP-5 copyright file for DEB /usr/share/doc/translate/copyright)
"""

from __future__ import annotations

import argparse
import collections
import json
import pathlib
import shutil
import subprocess
import sys
import zlib


def load_cargo_metadata(manifest_path: pathlib.Path) -> dict:
    proc = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", str(manifest_path)],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(proc.stdout)


def extract_flutter_notices(bundle_dir: pathlib.Path) -> str:
    notices_z = bundle_dir / "data" / "flutter_assets" / "NOTICES.Z"
    notices_plain = bundle_dir / "data" / "flutter_assets" / "NOTICES"
    if notices_z.is_file():
        raw = notices_z.read_bytes()
        try:
            data = zlib.decompress(raw)
        except zlib.error:
            data = zlib.decompress(raw, zlib.MAX_WBITS | 32)
        return data.decode("utf-8", errors="replace")
    if notices_plain.is_file():
        return notices_plain.read_text(encoding="utf-8", errors="replace")
    raise FileNotFoundError(
        f"Flutter NOTICES.Z or NOTICES not found under {bundle_dir / 'data' / 'flutter_assets'}"
    )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo-license", type=pathlib.Path, required=True)
    ap.add_argument("--mpl-text", type=pathlib.Path, required=True)
    ap.add_argument("--cargo-manifest", type=pathlib.Path, required=True)
    ap.add_argument("--flutter-bundle", type=pathlib.Path, required=True)
    ap.add_argument("--out-dir", type=pathlib.Path, required=True)
    args = ap.parse_args()

    out_dir: pathlib.Path = args.out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    # 1. Project LICENSE (MIT)
    shutil.copyfile(args.repo_license, out_dir / "LICENSE")

    # 2. Cargo metadata
    meta = load_cargo_metadata(args.cargo_manifest)
    packages = meta.get("packages", [])
    resolve = meta.get("resolve") or {}
    root_id = resolve.get("root")

    # Keep only packages actually in the resolved dependency graph (excluding root package)
    pkg_by_id = {p["id"]: p for p in packages}
    resolved_ids = {node["id"] for node in resolve.get("nodes", [])}
    deps = [
        pkg_by_id[pid]
        for pid in resolved_ids
        if pid in pkg_by_id and pid != root_id
    ]
    deps.sort(key=lambda p: (p["name"].lower(), p["version"]))

    fx = next((p for p in deps if p["name"] == "fxtranslate"), None)
    if fx is None:
        raise RuntimeError("fxtranslate dependency not found in cargo metadata")

    fx_ver = fx["version"]
    fx_repo = fx.get("repository") or "https://github.com/gregtatum/translations"
    fx_crate_url = f"https://crates.io/crates/fxtranslate/{fx_ver}"
    mpl_body = args.mpl_text.read_text(encoding="utf-8")

    fx_header = (
        f"fxtranslate {fx_ver}\n"
        f"License: {fx.get('license') or 'MPL-2.0'}\n"
        f"Source Repository: {fx_repo}\n"
        f"Crate URL: {fx_crate_url}\n"
        f"\n"
        f"This package links against fxtranslate (Firefox Translations / Bergamot\n"
        f"inference engine in Rust), licensed under the Mozilla Public License 2.0.\n"
        f"Source code is available at the URLs above.\n"
        f"\n"
        f"{'=' * 72}\n\n"
    )
    (out_dir / "FXTRANSLATE-MPL-2.0.txt").write_text(fx_header + mpl_body, encoding="utf-8")

    # 3. Third-party Rust dependency license inventory
    lic_counts: collections.Counter[str] = collections.Counter()
    lines: list[str] = []
    for p in deps:
        lic = p.get("license") or (f"file:{p['license_file']}" if p.get("license_file") else "UNKNOWN")
        lic_counts[lic] += 1

    lines.append("Third-Party Rust Dependencies (generated from cargo metadata --locked)")
    lines.append("=" * 72)
    lines.append(f"Total resolved crates: {len(deps)}")
    lines.append("")
    lines.append("License summary:")
    for lic, count in sorted(lic_counts.items(), key=lambda kv: (-kv[1], kv[0])):
        lines.append(f"  {count:3d}  {lic}")
    lines.append("")
    lines.append("Crate list:")
    lines.append("-" * 72)
    for p in deps:
        lic = p.get("license") or (f"file:{p['license_file']}" if p.get("license_file") else "UNKNOWN")
        repo = p.get("repository") or p.get("homepage") or f"https://crates.io/crates/{p['name']}/{p['version']}"
        authors = ", ".join(p.get("authors") or [])
        lines.append(f"{p['name']} {p['version']}")
        lines.append(f"  License:    {lic}")
        lines.append(f"  Source:     {repo}")
        if authors:
            lines.append(f"  Authors:    {authors}")
    lines.append("")
    (out_dir / "THIRD-PARTY-RUST-LICENSES.txt").write_text("\n".join(lines), encoding="utf-8")

    # 4. Flutter NOTICES
    flutter_notices = extract_flutter_notices(args.flutter_bundle)
    (out_dir / "FLUTTER-NOTICES.txt").write_text(flutter_notices, encoding="utf-8")

    # 5. Debian DEP-5 copyright file
    mit_text = args.repo_license.read_text(encoding="utf-8").strip().splitlines()
    mit_indented = "\n".join(f" {line}" if line.strip() else " ." for line in mit_text)
    deb_copyright = (
        "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\n"
        "Upstream-Name: translate\n"
        "Source: https://github.com/berkay-aydnn/translate\n"
        "\n"
        "Files: *\n"
        "Copyright: 2026 berkay-aydnn\n"
        "License: MIT\n"
        f"{mit_indented}\n"
        "\n"
        "Files: usr/bin/translate-cli\n"
        "Copyright: 2026 berkay-aydnn and third-party Rust crate authors\n"
        "License: MIT and MPL-2.0\n"
        f" Includes fxtranslate {fx_ver} (MPL-2.0), source: {fx_repo}\n"
        " Full MPL-2.0 text: /usr/share/doc/translate/FXTRANSLATE-MPL-2.0.txt\n"
        " Full Rust crate license list: /usr/share/doc/translate/THIRD-PARTY-RUST-LICENSES.txt\n"
        "\n"
        "Files: rust/assets/dictionary/*.tsv\n"
        "Copyright: Wiktionary contributors\n"
        "License: CC-BY-SA-4.0\n"
        " Embedded in usr/bin/translate-cli; details: /usr/share/doc/translate/DICTIONARY-CC-BY-SA-4.0.txt\n"
        "\n"
        "Files: usr/lib/translate/app/*\n"
        "Copyright: 2026 berkay-aydnn and Flutter/Dart authors\n"
        "License: MIT and BSD-3-Clause\n"
        " Full Flutter and Dart third-party notices:\n"
        " /usr/share/doc/translate/FLUTTER-NOTICES.txt\n"
    )
    (out_dir / "debian-copyright").write_text(deb_copyright, encoding="utf-8")

    print(
        f"[licenses] generated: LICENSE, FXTRANSLATE-MPL-2.0.txt (fxtranslate {fx_ver}), "
        f"THIRD-PARTY-RUST-LICENSES.txt ({len(deps)} crates), "
        f"FLUTTER-NOTICES.txt ({len(flutter_notices)} chars), debian-copyright"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
