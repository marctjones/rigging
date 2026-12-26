# Servo Dependency Integration Notes

**Last updated:** 26 Dec 2026 (America/New_York)

## Current pin

The Servo fork integration branch is **`marctjones/servo` `develop` at `3e4397f`** (Servo 0.9.0, plus the Webrender `derive_more` patch and the in-process Tor dialer).

`cargo check --features servo,tor` succeeds against that pin. Painted page content and a live Arti bootstrap are not confirmed by that check.

```toml
servo = { git = "https://github.com/marctjones/servo.git", rev = "3e4397fe76f1aff4949105a2cea479e9a7a13257", features = ["bundled"], optional = true }
```

Workspace `[patch]` entries on the Servo fork do not apply when Rigging is the root package. Rigging therefore also patches `webrender` to the vendored crate in that same Servo revision.

On this pin the embed crate is named `servo`. `ServoBuilder` has no `with_connector`. Loads carry `RequestTransport`. Rigging requires embedder dials and installs TCP, Unix, and Tor dialers. Servo then refuses its own TCP and Unix connects and the Tor SOCKS5 fallback. Standalone Servo still uses its own dials when no embedder requires otherwise.

Do not treat the old `transport-layer` branch, fork `main` from Nov 2025, `c0583492d60`, or `/home/marc/servo` as the current integration pin.

## Why this matters for the product

Rigging's distinct feature is embedded extended transports and the extended URL path specification. Embedding hosts those transports.

- Harbor must be able to deny TCP, UDP, and IP. A SOCKS proxy on `127.0.0.1` is TCP and IP.
- Compass can turn individual transports hard off.
- Corsair is temporary until Arti can be embedded safely in Rigging.

A portable Servo pin has to carry one transport stack that can enforce those rules.

## Path dependencies today

### Pros
- Local iteration against `/home/marc/servo`
- Matches the tree Rigging last compiled

### Cons
- Not portable
- Other machines and CI cannot build without that path
- Disagrees with `develop` `4b87d3a`

## Portable target

Point the `servo` feature at `marctjones/servo` `develop` once Rigging compiles that tree:

```toml
servo = { git = "https://github.com/marctjones/servo.git", rev = "4b87d3a", optional = true }
net = { git = "https://github.com/marctjones/servo.git", rev = "4b87d3a", optional = true }
```

Use a later `develop` SHA if the branch moves. Fork `main` stays the release branch until a release is requested.

The crate name on `develop` is `servo`, not `libservo`. The `servo` feature list in `Cargo.toml` still says `dep:libservo`.

## Build notes (local path tree)

These notes describe a build against `/home/marc/servo`, which is what `Cargo.toml` still requires.

### First build
- **Time:** 20-40 minutes (depends on CPU cores)
- **Disk:** ~15 GB for `target/`
- **RAM:** 8+ GB recommended

### Incremental builds
- **Rigging changes:** 1-5 minutes
- **Servo changes:** 5-15 minutes

### Out of memory
```bash
cargo build -j 4 --features servo
```

### System dependencies
- Python 3.9+
- OpenSSL
- FreeType
- Fontconfig
- X11 development headers (Linux)

## Testing

```bash
cargo test -p rigging --features servo
```

A successful compile against `/home/marc/servo` does not mean Rigging builds `develop` `4b87d3a`.

## Related files

- `Cargo.toml` - dependency declarations
- `DESIGN.md` - transport product and Servo pin
- `IMPLEMENTATION_PLAN.md` - remaining pin and policy work
- `PATCHES_STATUS.md` - historical patch set versus current `develop`
- `patches/` - patches recorded for the January 2026 tree
