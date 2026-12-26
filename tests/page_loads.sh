#!/usr/bin/env bash
# Repeatable Compass and Harbor page loads.
# Usage: tests/page_loads.sh [output-directory]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/page-loads}"
mkdir -p "$out"

# This host's default cc/c++ is clang without C++ headers. The Servo embed
# build needs gcc unless the caller already chose a compiler.
export CC="${CC:-gcc}"
export CXX="${CXX:-g++}"
export DISPLAY="${DISPLAY:-:1}"
if [ -z "${XDG_RUNTIME_DIR:-}" ]; then
    export XDG_RUNTIME_DIR="${TMPDIR:-/tmp}/runtime-${USER:-ubuntu}"
    mkdir -p "$XDG_RUNTIME_DIR"
fi
# rust-lld looks for -lstdc++ on LIBRARY_PATH. The linker script lives next
# to gcc, while the runtime library itself is libstdc++.so.6.
stdc="$("$CXX" -print-file-name=libstdc++.so)"
if [ -f "$stdc" ]; then
    stdc_dir="$(cd "$(dirname "$stdc")" && pwd)"
    export LIBRARY_PATH="${stdc_dir}${LIBRARY_PATH:+:$LIBRARY_PATH}"
fi

socket="/tmp/app.sock"
rm -f "$socket"

python3 - "$socket" <<'PY' &
import socket
import sys

path = sys.argv[1]
body = b"<!doctype html><title>Harbor Unix</title><h1>Harbor Unix socket</h1>"
response = (
    b"HTTP/1.1 200 OK\r\n"
    b"Content-Type: text/html; charset=utf-8\r\n"
    b"Content-Length: " + str(len(body)).encode() + b"\r\n"
    b"Connection: close\r\n\r\n" + body
)
server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
server.bind(path)
server.listen(16)
while True:
    conn, _ = server.accept()
    with conn:
        conn.recv(65536)
        conn.sendall(response)
PY
server_pid=$!
trap 'kill "$server_pid" 2>/dev/null || true; rm -f "$socket"' EXIT

for _ in $(seq 1 50); do
    if [ -S "$socket" ]; then
        break
    fi
    sleep 0.1
done
if [ ! -S "$socket" ]; then
    echo "unix socket did not appear" >&2
    exit 1
fi

cd "$root"
cargo build --example page_load --features servo,tor

echo "=== Compass https://example.com/ ==="
timeout 300 cargo run --example page_load --features servo,tor -- \
    --url "https://example.com/" \
    --policy compass \
    --screenshot "$out/compass-example.png" \
    --report "$out/compass-example.txt"

echo "=== Harbor http::unix///tmp/app.sock/ ==="
timeout 120 cargo run --example page_load --features servo,tor -- \
    --url "http::unix///tmp/app.sock/" \
    --policy harbor \
    --screenshot "$out/harbor-unix.png" \
    --report "$out/harbor-unix.txt"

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

compass = counts(out / "compass-example.txt")
harbor = counts(out / "harbor-unix.txt")
compass_png = out / "compass-example.png"
harbor_png = out / "harbor-unix.png"

errors = []
if compass["tcp"] != 0:
    errors.append(f"Compass load used TCP ({compass['tcp']})")
if compass["tor"] < 1:
    errors.append("Compass load did not use Tor")
if compass["title"] != "Example Domain":
    errors.append(f"Compass page title was {compass['title']!r}")
if png_size(compass_png) != (800, 600) or compass_png.stat().st_size < 1000:
    errors.append("Compass screenshot is missing or the wrong size")
if harbor["unix"] < 1:
    errors.append("Harbor load did not use the Unix socket")
if harbor["tcp"] != 0 or harbor["tor"] != 0:
    errors.append(f"Harbor load used a public egress: {harbor}")
if harbor["title"] != "Harbor Unix":
    errors.append(f"Harbor page title was {harbor['title']!r}")
if png_size(harbor_png) != (800, 600) or harbor_png.stat().st_size < 1000:
    errors.append("Harbor screenshot is missing or the wrong size")

if errors:
    print("FAIL")
    for error in errors:
        print(error)
    sys.exit(1)

print("PASS")
print(f"compass {compass}")
print(f"harbor {harbor}")
PY
