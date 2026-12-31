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
tcp_port_file="$(mktemp)"
python3 - "$tcp_port_file" <<'PY' &
import socket
import sys
from pathlib import Path

port_file = Path(sys.argv[1])
pages = {
    "/page-a.html": (
        b"<!doctype html><title>Pinned Page A</title>"
        b"<a id='next' href='page-b.html'>next</a>"
        b"<script>location.replace(document.getElementById('next').getAttribute('href'))</script>"
    ),
    "/page-b.html": b"<!doctype html><title>Pinned Page B</title><h1>Pinned Page B</h1>",
}

def response_for(path):
    body = pages.get(path, b"<!doctype html><title>missing</title>")
    return (
        b"HTTP/1.1 200 OK\r\n"
        b"Content-Type: text/html; charset=utf-8\r\n"
        b"Content-Length: " + str(len(body)).encode() + b"\r\n"
        b"Connection: close\r\n\r\n" + body
    )

server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", 0))
server.listen(16)
port_file.write_text(str(server.getsockname()[1]))
while True:
    conn, _ = server.accept()
    with conn:
        request = conn.recv(65536).decode("latin1", "replace")
        path = request.split(" ", 2)[1] if " " in request else "/"
        path = path.split("?", 1)[0]
        conn.sendall(response_for(path))
PY
tcp_pid=$!
trap 'kill "$server_pid" "$tcp_pid" 2>/dev/null || true; rm -f "$socket" "$tcp_port_file"' EXIT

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

for _ in $(seq 1 50); do
    if [ -s "$tcp_port_file" ]; then
        break
    fi
    sleep 0.1
done
tcp_port="$(cat "$tcp_port_file")"
if [ -z "$tcp_port" ]; then
    echo "tcp test server did not appear" >&2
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

echo "=== Compass https::tor//example.com/ ==="
timeout 300 cargo run --example page_load --features servo,tor -- \
    --url "https::tor//example.com/" \
    --policy compass \
    --screenshot "$out/compass-tor-pin.png" \
    --report "$out/compass-tor-pin.txt"

echo "=== Relative pin http::tcp//127.0.0.1:${tcp_port}/page-a.html ==="
timeout 120 cargo run --example page_load --features servo,tor -- \
    --url "http::tcp//127.0.0.1:${tcp_port}/page-a.html" \
    --policy tcp \
    --screenshot "$out/relative-pin.png" \
    --report "$out/relative-pin.txt"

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
    parsed["chrome"] = fields.get("chrome", "").replace("_", " ")
    parsed["stored"] = fields.get("stored", "").replace("_", " ")
    parsed["egress"] = fields.get("egress", "")
    return parsed

def png_size(path):
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n" or len(data) < 24:
        return None
    return struct.unpack(">II", data[16:24])

compass = counts(out / "compass-example.txt")
tor_pin = counts(out / "compass-tor-pin.txt")
relative = counts(out / "relative-pin.txt")
harbor = counts(out / "harbor-unix.txt")
compass_png = out / "compass-example.png"
tor_pin_png = out / "compass-tor-pin.png"
relative_png = out / "relative-pin.png"
harbor_png = out / "harbor-unix.png"

errors = []
if compass["tcp"] != 0:
    errors.append(f"Compass load used TCP ({compass['tcp']})")
if compass["tor"] < 1:
    errors.append("Compass load did not use Tor")
if compass["title"] != "Example Domain":
    errors.append(f"Compass page title was {compass['title']!r}")
if compass["stored"] != "https://example.com/":
    errors.append(f"Compass stored URL was {compass['stored']!r}")
if compass["chrome"] != "https::tor//example.com/":
    errors.append(f"Compass chrome URL was {compass['chrome']!r}")
if "extended.rigging.invalid" in compass["stored"] or "extended.rigging.invalid" in compass["chrome"]:
    errors.append("Compass load still used the carrier URL")
if png_size(compass_png) != (800, 600) or compass_png.stat().st_size < 1000:
    errors.append("Compass screenshot is missing or the wrong size")
if tor_pin["tcp"] != 0:
    errors.append(f"Pinned Tor load used TCP ({tor_pin['tcp']})")
if tor_pin["tor"] < 1:
    errors.append("Pinned Tor load did not use Tor")
if tor_pin["stored"] != "https::tor//example.com/":
    errors.append(f"Pinned Tor stored URL was {tor_pin['stored']!r}")
if tor_pin["chrome"] != "https::tor//example.com/":
    errors.append(f"Pinned Tor chrome URL was {tor_pin['chrome']!r}")
if "extended.rigging.invalid" in tor_pin["stored"] or "extended.rigging.invalid" in tor_pin["chrome"]:
    errors.append("Pinned Tor load still used the carrier URL")
if tor_pin["title"] != "Example Domain":
    errors.append(f"Pinned Tor page title was {tor_pin['title']!r}")
if png_size(tor_pin_png) != (800, 600) or tor_pin_png.stat().st_size < 1000:
    errors.append("Pinned Tor screenshot is missing or the wrong size")
if relative["title"] != "Pinned Page B":
    errors.append(f"Relative pin page title was {relative['title']!r}")
if not relative["stored"].startswith("http::tcp//127.0.0.1:") or not relative["stored"].endswith("/page-b.html"):
    errors.append(f"Relative pin stored URL was {relative['stored']!r}")
if relative["chrome"] != relative["stored"]:
    errors.append(f"Relative pin chrome URL was {relative['chrome']!r}")
if relative["tcp"] < 1:
    errors.append("Relative pin load did not use TCP")
if png_size(relative_png) != (800, 600) or relative_png.stat().st_size < 1000:
    errors.append("Relative pin screenshot is missing or the wrong size")
if harbor["unix"] < 1:
    errors.append("Harbor load did not use the Unix socket")
if harbor["tcp"] != 0 or harbor["tor"] != 0:
    errors.append(f"Harbor load used a public egress: {harbor}")
if harbor["title"] != "Harbor Unix":
    errors.append(f"Harbor page title was {harbor['title']!r}")
if harbor["stored"] != "http::unix///tmp/app.sock/":
    errors.append(f"Harbor stored URL was {harbor['stored']!r}")
if harbor["chrome"] != "http::unix///tmp/app.sock/":
    errors.append(f"Harbor chrome URL was {harbor['chrome']!r}")
if png_size(harbor_png) != (800, 600) or harbor_png.stat().st_size < 1000:
    errors.append("Harbor screenshot is missing or the wrong size")

if errors:
    print("FAIL")
    for error in errors:
        print(error)
    sys.exit(1)

print("PASS")
print(f"compass {compass}")
print(f"tor-pin {tor_pin}")
print(f"relative {relative}")
print(f"harbor {harbor}")
PY
