#!/usr/bin/env bash
# Live TCP and Tor page loads.
# Usage: tests/transport_loads.sh [output-directory]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/transport-loads}"
mkdir -p "$out"

export CC="${CC:-gcc}"
export CXX="${CXX:-g++}"
export DISPLAY="${DISPLAY:-:1}"
if [ -z "${XDG_RUNTIME_DIR:-}" ]; then
    export XDG_RUNTIME_DIR="${TMPDIR:-/tmp}/runtime-${USER:-ubuntu}"
    mkdir -p "$XDG_RUNTIME_DIR"
fi
stdc="$("$CXX" -print-file-name=libstdc++.so)"
if [ -f "$stdc" ]; then
    stdc_dir="$(cd "$(dirname "$stdc")" && pwd)"
    export LIBRARY_PATH="${stdc_dir}${LIBRARY_PATH:+:$LIBRARY_PATH}"
fi

cd "$root"
cargo build --example page_load --features servo,tor

url="https://example.com/"

run_load() {
    local name="$1"
    local policy="$2"
    local timeout_s="$3"
    echo "=== ${name} ${url} policy=${policy} ==="
    timeout "$timeout_s" cargo run --example page_load --features servo,tor -- \
        --url "$url" \
        --policy "$policy" \
        --screenshot "$out/${name}.png" \
        --report "$out/${name}.txt"
}

run_load tcp-on tcp 180
run_load closed closed 120
run_load tor-on compass 300

python3 - "$out" <<'PY'
import struct
import sys
from pathlib import Path

out = Path(sys.argv[1])

def counts(path):
    text = path.read_text().strip()
    fields = dict(item.split("=", 1) for item in text.split() if "=" in item)
    parsed = {key: int(fields[key]) for key in ("tcp", "tor", "unix", "file")}
    parsed["title"] = fields.get("title", "").replace("_", " ")
    return parsed

def png_size(path):
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n" or len(data) < 24:
        return None
    return struct.unpack(">II", data[16:24])

tcp = counts(out / "tcp-on.txt")
closed = counts(out / "closed.txt")
tor = counts(out / "tor-on.txt")
errors = []

if tcp["tcp"] < 1 or tcp["tor"] != 0:
    errors.append(f"TCP-on load did not stay on TCP: {tcp}")
if tcp["title"] != "Example Domain":
    errors.append(f"TCP-on title was {tcp['title']!r}")
if png_size(out / "tcp-on.png") != (800, 600):
    errors.append("TCP-on screenshot is missing or the wrong size")

if closed["tcp"] != 0 or closed["tor"] != 0:
    errors.append(f"closed load used TCP or Tor: {closed}")
if closed["title"] == "Example Domain":
    errors.append("closed load painted the clearnet page")
if png_size(out / "closed.png") != (800, 600):
    errors.append("closed screenshot is missing or the wrong size")

if tor["tor"] < 1 or tor["tcp"] != 0:
    errors.append(f"Tor load did not stay on Tor: {tor}")
if tor["title"] != "Example Domain":
    errors.append(f"Tor title was {tor['title']!r}")
if png_size(out / "tor-on.png") != (800, 600):
    errors.append("Tor screenshot is missing or the wrong size")

if errors:
    print("FAIL")
    for error in errors:
        print(error)
    sys.exit(1)

print("PASS")
print(f"tcp-on {tcp}")
print(f"closed {closed}")
print(f"tor-on {tor}")
PY
