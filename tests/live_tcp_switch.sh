#!/usr/bin/env bash
# Turn TCP off and on in one running Rigging window.
# Usage: tests/live_tcp_switch.sh [output-directory]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/live-tcp-switch}"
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

sock="/tmp/rigging-live-tcp.sock"
rm -f "$sock"
log="$out/window.log"
: > "$log"

# Headed window with Compass defaults. TCP starts off.
cargo run --example page_load --features servo,tor -- \
    --url "about:blank" \
    --policy compass \
    --headed \
    --control-socket "$sock" \
    >"$log" 2>&1 &
pid=$!
cleanup() {
    if kill -0 "$pid" 2>/dev/null; then
        python3 - "$sock" <<'PY' || true
import socket, sys
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(5)
s.connect(sys.argv[1])
s.sendall(b"quit\n")
s.close()
PY
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    rm -f "$sock"
}
trap cleanup EXIT

for _ in $(seq 1 120); do
    if [ -S "$sock" ]; then
        break
    fi
    if ! kill -0 "$pid" 2>/dev/null; then
        echo "window exited before the control socket appeared" >&2
        cat "$log" >&2
        exit 1
    fi
    sleep 0.5
done
if [ ! -S "$sock" ]; then
    echo "control socket did not appear" >&2
    cat "$log" >&2
    exit 1
fi

python3 - "$sock" "$out" <<'PY'
import socket
import sys
import time
from pathlib import Path

sock, out = sys.argv[1], Path(sys.argv[2])

def send(line, wait=0.2):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(30)
    s.connect(sock)
    s.sendall((line + "\n").encode())
    data = b""
    deadline = time.time() + 5
    while time.time() < deadline:
        try:
            chunk = s.recv(4096)
        except TimeoutError:
            break
        if not chunk:
            break
        data += chunk
        if b"\n" in data:
            break
    s.close()
    time.sleep(wait)
    return data.decode().strip()

def status():
    text = send("status", wait=0)
    fields = dict(item.split("=", 1) for item in text.split() if "=" in item)
    return {key: int(fields[key]) for key in ("tcp", "tor", "udp", "fetches_tcp", "fetches_tor")}, text

def wait_fetch(kind, timeout, title=None):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        counts, text = status()
        last = text
        got_title = True
        if title is not None:
            fields = dict(item.split("=", 1) for item in text.split() if "=" in item)
            got_title = fields.get("title", "").replace("_", " ") == title
        if counts[kind] >= 1 and got_title:
            return counts, text
        time.sleep(1)
    raise SystemExit(f"timed out waiting for {kind}: {last}")

errors = []
start, start_text = status()
(out / "start.txt").write_text(start_text + "\n")
if start["tcp"] != 0 or start["tor"] != 1:
    errors.append(f"window did not start with TCP off and Tor on: {start_text}")

send("reset")
send("navigate https://example.com/")
tor_counts, tor_text = wait_fetch("fetches_tor", 300, "Example Domain")
(out / "tcp-off.txt").write_text(tor_text + "\n")
if tor_counts["fetches_tcp"] != 0:
    errors.append(f"TCP-off load used TCP: {tor_text}")
if tor_counts["tcp"] != 0:
    errors.append(f"TCP switch was on during the TCP-off load: {tor_text}")

send("tcp on")
on, on_text = status()
(out / "tcp-on-status.txt").write_text(on_text + "\n")
if on["tcp"] != 1:
    errors.append(f"live TCP on did not stick: {on_text}")

send("reset")
send("navigate https://example.com/")
tcp_counts, tcp_text = wait_fetch("fetches_tcp", 180, "Example Domain")
(out / "tcp-on.txt").write_text(tcp_text + "\n")
if tcp_counts["tcp"] != 1:
    errors.append(f"TCP was not on for the TCP load: {tcp_text}")

send("tcp off")
off, off_text = status()
(out / "tcp-off-again-status.txt").write_text(off_text + "\n")
if off["tcp"] != 0:
    errors.append(f"live TCP off did not stick: {off_text}")

send("reset")
send("navigate https://example.com/")
again, again_text = wait_fetch("fetches_tor", 300, "Example Domain")
(out / "tcp-off-again.txt").write_text(again_text + "\n")
if again["fetches_tcp"] != 0:
    errors.append(f"TCP-off reload used TCP: {again_text}")

send("quit")
if errors:
    print("FAIL")
    for error in errors:
        print(error)
    sys.exit(1)
print("PASS")
print(start_text)
print(tor_text)
print(tcp_text)
print(again_text)
PY
