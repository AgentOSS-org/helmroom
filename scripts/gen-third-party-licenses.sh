#!/usr/bin/env bash
# why: generates THIRD_PARTY_LICENSES from Cargo.lock and bundled OFL font files for Apache-2.0 Section 4 binary releases
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT_DIR/THIRD_PARTY_LICENSES"

python3 - "$ROOT_DIR/Cargo.lock" "$OUT" <<'PY'
import pathlib, re, sys

lock_text = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
out_path = pathlib.Path(sys.argv[2])

pkgs = []
for block in lock_text.split("[[package]]")[1:]:
    m_name = re.search(r'^name = "([^"]+)"', block, re.M)
    m_ver = re.search(r'^version = "([^"]+)"', block, re.M)
    m_src = re.search(r'^source = "([^"]+)"', block, re.M)
    if m_name and m_ver and m_src:
        pkgs.append((m_name.group(1), m_ver.group(1)))

pkgs = sorted(set(pkgs))
lines = [
    "Helmroom Third-Party Licenses and Notices",
    "=========================================",
    "",
    "Helmroom is licensed under Apache-2.0. Compiled release archives include the",
    "following permissive-licensed Rust crates (verified via deny.toml) and",
    "self-hosted SIL Open Font License 1.1 web fonts:",
    "",
    "Bundled Fonts (OFL-1.1):",
    "- Instrument Sans (web/public/fonts/OFL-InstrumentSans.txt)",
    "- Martian Mono (web/public/fonts/OFL-MartianMono.txt)",
    "- Martian Mono, the letters of the `helmroom hello` card picture (crates/helmroom/assets/OFL-MartianMono.txt)",
    "",
    f"Compiled Rust Dependencies ({len(pkgs)} crates):",
]
for name, ver in pkgs:
    lines.append(f"- {name} {ver}")
lines.append("")
out_path.write_text("\n".join(lines), encoding="utf-8")
print(f"Wrote {out_path} ({len(pkgs)} crates)")
PY
