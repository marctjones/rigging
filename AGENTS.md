# Rigging - Agent Guide

**WORKSPACE NOTE**: Rigging is part of the `harbor-workspace`. For cross-project guidance, see `../CLAUDE.md` and `../.claude/rules/workspace.md`.

## Quick Links

- **Workspace Overview**: [../CLAUDE.md](../CLAUDE.md)
- **Harbor (consumer)**: [../harbor/CLAUDE.md](../harbor/CLAUDE.md)
- **Workspace Rules**: [../.claude/rules/workspace.md](../.claude/rules/workspace.md)

---

Read this entire document before writing any code. Read `IMPLEMENTATION_PLAN.md` and `DESIGN.md` for status and design.

## Product rules

Stated by Marc Jones on 2026-12-25:

- Rigging's distinct feature is **embedded extended transports** and the **extended URL path specification**. Embedding hosts those transports.
- Document the API this crate **actually exports**. Do not present a private WebView API as the unique product.
- Harbor must be able to **deny TCP, UDP, and IP**.
- Compass can turn **individual transports hard off**.
- Corsair is temporary until Arti can be embedded safely in Rigging.
- The Servo fork integration branch is **`develop` at `4b87d3a`**. Current Rigging does not yet build that tree.

## Project overview

- **servoshell** = Servo's reference shell (browser UI + embedding code)
- **Rigging** = library for extended transports and extended URL paths, plus an embed host for those transports (no browser chrome)
- **Harbor** = local apps on Rigging; deny TCP, UDP, and IP; Unix sockets today
- **Compass** = privacy browser on Rigging; per-transport switches; hard off when a transport is disabled
- **Corsair** = interim Tor process for the current Rigging `TorConnector`

## What Rigging is

| Rigging is | Rigging is not |
|------------|----------------|
| Extended transports + extended URL paths | A browser with UI |
| An embed host for those transports | A unique private WebView product |
| Shared by Harbor and Compass | Specific to one application |
| A library that tracks a patched Servo `net` | A complete Servo fork |

Servo 0.9.0 already exports `servo::WebView` and `WebViewBuilder`. Do not add a Rigging `WebView` / `WebViewConfig` / `WebViewEvent` surface and call that the product.

## Architecture

```
Harbor / Compass
    │  extended URLs + transport policy
    ▼
Rigging
    │  TransportUrl, connectors, BrowserBuilder host
    ▼
Servo engine + net patches
```

Internal headed embedding lives in `src/servoshell/` (window, event loop, compositor). That code may mention Servo's own `WebView` types. Those names are internal. Applications use the exports below.

## Repository structure

```
rigging/
├── src/
│   ├── lib.rs
│   ├── transport_url.rs
│   ├── types.rs
│   ├── unix_connector.rs
│   ├── tcp_connector.rs
│   ├── tor_connector.rs
│   ├── composed.rs
│   ├── embed/
│   └── servoshell/
├── patches/
├── apply-patches.sh
├── regenerate-patches.sh
├── DESIGN.md
├── IMPLEMENTATION_PLAN.md
└── Cargo.toml
```

## Public API (what the crate exports)

From `src/lib.rs`:

```rust
pub use transport_url::TransportUrl;
pub use types::{Transport, TransportChain, TransportError};

#[cfg(feature = "unix")]
pub use unix_connector::UnixConnector;

pub use embed::{BrowserBuilder, BrowserConfig, BrowserEvent, EmbedError, is_browser_available};
```

Modules also export `TcpConnector` (`tcp`), `TorConnector` (`tor`), and `composed::{ComposedConnector, ComposedConfig}`. `rigging::embed` exports `NavigationEvent` and `LoadState`. With `servo`, `embed` re-exports `Transport` and `ComposedConfig`.

Connectors implement `tower_service::Service<Uri>`.

Do not document or add call sites for names the crate does not export: `WebView` as a Rigging type, `WebViewConfig`, `WebViewEvent`, `UdsConnector`, `Connector::allows_url`.

Harbor usage today:

```rust
use rigging::embed::{BrowserBuilder, BrowserConfig};

let config = BrowserConfig::new("http::unix///tmp/app.sock/")
    .unix_only();
BrowserBuilder::new().config(config).run()?;
```

`unix_only()` stores `allowed_transports`. The Servo backend does not enforce it yet. New work must make Harbor able to deny TCP, UDP, and IP in the engine, including fallbacks.

## Extended URL paths

```
http::unix///tmp/app.sock/api/v1
http::unix//var/run/app.sock/
http::pipe//myapp/api
http::tor//example.onion/
https::tcp//example.com/
```

Ordinary `http://localhost:8000` is TCP. `unix:///tmp/app.sock` is not the extended form.

## Transport policy

- Harbor: deny TCP, UDP, and IP. Allow Unix sockets. Named pipes are allowed when they exist.
- Compass: each transport can be turned off. Hard off means no fallback onto that transport. UDP-off includes DNS, QUIC, and WebRTC if those paths use UDP.
- Current headed embed injects `UnixConnector` only (`src/servoshell/desktop/app.rs`). That is not Harbor enforcement and does not give Compass TCP, Tor, or hard-off.

## Corsair

`TorConnector` talks to Corsair over a Unix socket with length-prefixed bincode. Default path: `/tmp/servo-sockets/corsair.sock`. Current Rigging Tor is not SOCKS5.

Corsair stays a separate process only until Arti can be embedded safely in Rigging. Do not write rules that forbid embedding Arti forever.

## Servo pin

Integration branch: `marctjones/servo` `develop` at `4b87d3a` (Servo 0.9.0).

Current Rigging does not build that tree:

- path deps: `libservo`, `net`, `webdriver_server` under `/home/marc/servo`
- `ServoBuilder::with_connector` (absent on `develop`)
- `develop` Tor connector is SOCKS5 to localhost TCP

Do not treat `c0583492d60`, fork `main` from Nov 2025, or `transport-layer` as the current integration pin. Do not claim Rigging already builds `develop` `4b87d3a`.

## Development workflow

### Embedding host

1. Change `src/embed/*.rs` or `src/servoshell/` as needed
2. `cargo test`
3. `cargo build`

### Transport layer

1. Edit `src/transport_url.rs`, `src/types.rs`, or `src/*_connector.rs`
2. Keep URL parsing and connector behavior aligned with `DESIGN.md`
3. If Servo `net` must change, do that on the fork integration branch once Rigging is pinned there; until then record the `develop` mismatch
4. `cargo test` and `cargo build`

## Common commands

From `rigging/`:

```bash
cargo build
cargo test
cargo check
./apply-patches.sh /path/to/servo
./regenerate-patches.sh /path/to/servo-fork
```

Workspace commands (from `harbor-workspace/`):

```bash
cargo build -p rigging
cargo test -p rigging
cargo test -p harbor
```

## Adding a feature

### Embed host

1. Add a field to `BrowserConfig` with a default
2. Add a builder method in `config.rs`
3. Enforce the field in the backend (storing it is not enough)
4. Add tests
5. Update docs to the exported names

### Transport

1. Add a `Transport` variant in `types.rs` if needed
2. Add or extend the connector in `src/{transport}_connector.rs`
3. Update `composed.rs` if routing needs it
4. Add tests
5. If patching Servo, keep the pin and patch notes honest

## Integration points

### Harbor

- Depends on Rigging for embedding and extended URLs
- Uses `BrowserBuilder` and `http::unix///tmp/app.sock/`
- Must be able to deny TCP, UDP, and IP
- Search usage: `grep -r "rigging::" ../harbor/src/`

### Compass

- Depends on Rigging for embedding and transports
- Per-transport hard off
- Tor today goes through Corsair until Arti can be embedded safely

### Corsair

- Interim daemon
- Unix socket IPC, not SOCKS5, on the current Rigging connector

## Common mistakes

### 1. Do not add browser chrome

No toolbar, tabs, bookmarks, or Compass privacy UI in this crate.

### 2. Do not hardcode networking

Page loads go through the transport URL and the connector/policy for that host. Harbor loads must be deniable for TCP, UDP, and IP.

### 3. Do not invent a public WebView API

Use `BrowserBuilder`, `BrowserConfig`, and `BrowserEvent`. Do not export Servo internals as a new product surface.

### 4. Do not fork all of Servo

Keep Servo as the engine. Patch `net` as needed for transports and policy. Chrome-stripped servoshell code in `src/servoshell/` is internal hosting, not the product claim.

### 5. Do not skip transport policy

A Unix connector default is not a deny of TCP, UDP, and IP. Compass hard-off is not a Direct/Tor toggle.

### 6. Do not forget the extended URL form

Use `http::unix///tmp/app.sock/path`, `http::tcp//example.com/path`, `http::tor//example.onion/path`.

### 7. Do not break Harbor or Compass

Before a change, check Harbor can still start `BrowserBuilder` on a Unix URL, Compass can still be designed for per-transport hard off, and docs still match `src/lib.rs`.

### 8. Do not cite the wrong Servo tree

Current integration pin is `develop` `4b87d3a`. Current Rigging does not build it. Say so.

## Tests

Write tests with the code. Example shape using exported names:

```rust
#[cfg(test)]
mod tests {
    use rigging::{Transport, TransportUrl};

    #[test]
    fn unix_url_parses() {
        let url = TransportUrl::parse("http::unix///tmp/app.sock/").unwrap();
        assert_eq!(url.transport(), Transport::Unix);
    }
}
```

Harbor deny and Compass hard-off need engine-level tests once enforcement exists.

## Knowledge management

| Content type | Where it goes |
|--------------|---------------|
| Concepts, algorithms, theory | [Wiki](https://github.com/marctjones/rigging/wiki) |
| Research, ideas, lab notes | [Discussions](https://github.com/marctjones/rigging/discussions) |
| Bugs, features, tasks | [Issues](https://github.com/marctjones/rigging/issues) |
| Code documentation, setup | Markdown files |

Do not create markdown files for educational content. Do not add TODO comments; open issues. Reference issue numbers in commits when they exist.

## Related projects

- [Servo](https://github.com/servo/servo)
- [marctjones/servo](https://github.com/marctjones/servo) (`develop` is the integration branch)
- [Harbor](https://github.com/marctjones/harbor)
- [Compass](https://github.com/marctjones/compass)
- [Corsair](https://github.com/marctjones/corsair)
