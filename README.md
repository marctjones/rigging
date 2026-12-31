# Rigging

Embedded extended transports and the extended URL path specification for Servo.

Rigging is a library. Its distinct feature is loading pages over named transports, using URLs that encode the transport. Embedding hosts those transports: it opens a window, runs the event loop, and applies the host's transport policy.

Harbor and Compass depend on this crate. Harbor must be able to deny TCP, UDP, and IP. Compass can turn individual transports hard off.

A clean checkout builds without a Harbor workspace and without `/home/marc/servo`. Compass and Harbor can declare:

```toml
rigging = { git = "https://github.com/marctjones/rigging.git", features = ["servo", "tor"] }
```

The `servo` feature needs the Webrender patch recorded in this crate's `Cargo.toml`, because Cargo does not apply a dependency's `[patch]` table. Copy that `[patch.crates-io]` block into the application that enables `servo`.

## Extended URL paths

A standard URL omits the transport. Policy fills that transport from what is loaded. Compass defaults send ordinary `http://` and `https://` over Tor while TCP is off.

```
http::unix///tmp/app.sock/api/data    # Unix socket, absolute path
http::unix//var/run/app.sock/         # Unix socket, relative path
http::tcp//localhost:8080/            # Explicit TCP
http::tor//example.onion/             # Tor
http::pipe//myapp/                    # Windows named pipe (planned)
```

```rust
use rigging::{TransportUrl, Transport};

let url = TransportUrl::parse("http::unix///tmp/app.sock/api")?;
assert_eq!(url.transport(), Transport::Unix);
assert_eq!(url.unix_socket_path(), Some("/tmp/app.sock"));
```

## Transports

| Transport | URL syntax | Status | Role |
|-----------|------------|--------|------|
| TCP | `http://host/` or `http::tcp//host/` | Loaded only when policy turns TCP on | Compass may use it. Harbor denies it. |
| Unix socket | `http::unix///path.sock/` | Implemented | Harbor local loads |
| Named pipe | `http::pipe//name/` | Fail closed | Windows local transport (not TCP, UDP, or IP) |
| Tor | `http::tor//host/` | In-process Arti | Compass Tor default |
| UDP / IP | DNS, QUIC, WebRTC, raw IP | Fail closed while UDP is off | Harbor must deny these. Compass UDP-off covers them. |

Headed embedding installs Rigging as Servo's network. `BrowserConfig::unix_only()` loads Harbor policy: Unix only, no TCP, Tor, UDP, or file.

## Public API

Documented names are the names `src/lib.rs` and `src/embed/` export.

**Crate root**

```rust
pub use transport_url::TransportUrl;
pub use types::{Transport, TransportChain, TransportError};
pub use unix_connector::UnixConnector; // feature = "unix"
pub use embed::{BrowserBuilder, BrowserConfig, BrowserEvent, EmbedError, is_browser_available};
```

**Modules**

- `rigging::tcp_connector::TcpConnector` (`tcp`)
- `rigging::tor_connector::TorConnector` (`tor`)
- `rigging::composed` (`ComposedConnector`, `ComposedConfig`, ...)
- `rigging::embed` also exports `NavigationEvent` and `LoadState`

Connectors implement `tower_service::Service<Uri>`.

### Host an extended URL

```rust
use rigging::embed::{BrowserBuilder, BrowserConfig};

BrowserBuilder::new()
    .url("http::unix///tmp/app.sock/")
    .title("My App")
    .size(1200, 800)
    .run()?;
```

```rust
use rigging::embed::{BrowserBuilder, BrowserConfig};

let config = BrowserConfig::new("http::unix///tmp/app.sock/")
    .with_title("My App")
    .with_size(1200, 800)
    .unix_only(); // stores Transport::Unix; backend enforcement is still open

BrowserBuilder::new()
    .config(config)
    .on_event(|event| println!("Event: {:?}", event))
    .run()?;
```

Servo 0.9.0 already exports `servo::WebView`. Rigging's exported embed entry is `BrowserBuilder`. Embedding is how a host loads an extended transport URL.

## Feature flags

- `unix` — Unix socket support (default)
- `tcp` — TCP connector module (default)
- `tor` — in-process Arti
- `named-pipe` — named pipe flag; pipe loads fail closed
- `servo` — embed the pinned `marctjones/servo` fork
- `webview` — optional wry/tao backend; cannot load transport URLs

Default features are the transport layer without the Servo engine.

## Usage

```toml
[dependencies]
rigging = { git = "https://github.com/marctjones/rigging", features = ["unix"] }
```

Transport URL parsing works with the default features. Embedding Servo needs `--features servo` and a Servo tree this crate can compile against.

## Harbor and Compass

**Harbor** runs local apps. Page loads stay on transports that are not TCP, UDP, or IP. The usual URL is `http::unix///tmp/app.sock/`. Harbor calls `BrowserBuilder` and `BrowserConfig::unix_only()`.

**Compass** is the privacy browser. The user can turn individual transports off. TCP or UDP turned off stays hard off: no silent fallback. Compass chrome stays in Compass. A headed window can install host chrome through `BrowserBuilder::host_chrome`. `set_policy` changes TCP in that open window. The next fetch uses the new policy.

## Corsair

Tor in this crate uses `TorConnector`, which bootstraps Arti 0.49 in-process. Page loads that select Tor go through Rigging's network.

Corsair was the interim daemon. The `tor` feature no longer talks to it.

## Servo pin

The Servo fork integration branch is `develop` at `5d6e64e` (Servo 0.9.0, plus the Webrender patch and request hook).

`cargo check --features servo,tor` builds that tree. The embed crate is `servo`. `tests/page_loads.sh` checks a painted Compass default load of `https://example.com/` with TCP unused, and a painted Harbor load of `http::unix///tmp/app.sock/`.

See [DESIGN.md](./DESIGN.md) for the full transport, policy, and pin design, and [IMPLEMENTATION_PLAN.md](./IMPLEMENTATION_PLAN.md) for remaining work.

## Repository layout

```
rigging/
├── src/
│   ├── lib.rs                 # crate exports
│   ├── transport_url.rs       # extended URL parsing
│   ├── types.rs               # Transport, TransportChain
│   ├── unix_connector.rs
│   ├── tcp_connector.rs
│   ├── tor_connector.rs
│   ├── composed.rs
│   ├── embed/                 # BrowserBuilder host
│   └── servoshell/            # chrome-stripped window / event loop
├── rigging-contract/          # ParsedUrl, Network, Peer, DataRequest
├── DESIGN.md
├── IMPLEMENTATION_PLAN.md
└── AGENTS.md
```

## Current status

- `rigging-contract` holds the parser, request types, peers, and network trait. Parser and policy tests run without Servo.
- Rigging owns HTTP, TLS, file reads, Unix, TCP, and in-process Tor. Fetch carries the method and body.
- Compass defaults paint `https://example.com/` over Tor with TCP unused. Harbor policy paints a page from a local Unix socket.
- Named pipes, WebSockets, UDP, and egress chains fail closed until those plugins exist.
- The Servo pin is `marctjones/servo` `develop` `5d6e64e`. WebSocket opens stay fail-closed until a stream can be returned.

## Related projects

- [Servo](https://github.com/servo/servo) — upstream engine
- [marctjones/servo](https://github.com/marctjones/servo) — fork; integration branch `develop`
- [Harbor](https://github.com/marctjones/harbor) — local apps; deny TCP, UDP, and IP
- [Compass](https://github.com/marctjones/compass) — privacy browser; per-transport hard off
- [Corsair](https://github.com/marctjones/corsair) — interim Tor process

## License

MPL-2.0, same as Servo.
