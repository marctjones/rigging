# Rigging

Embedded extended transports and the extended URL path specification for Servo.

Rigging is a library. Its distinct feature is loading pages over named transports, using URLs that encode the transport. Embedding hosts those transports: it opens a window, runs the event loop, and applies the host's transport policy.

Harbor and Compass depend on this crate. Harbor must be able to deny TCP, UDP, and IP. Compass can turn individual transports hard off.

## Extended URL paths

Ordinary `http://` and `https://` URLs use TCP.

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
| TCP | `http://host/` or `http::tcp//host/` | Connector code exists | Compass may use it. Harbor must be able to deny it. |
| Unix socket | `http::unix///path.sock/` | Connector code exists; current headed embed injects this connector | Harbor local loads |
| Named pipe | `http::pipe//name/` | Planned | Windows local transport (not TCP, UDP, or IP) |
| Tor | `http::tor//host/` | Connector code talks Corsair IPC | Compass Tor; Corsair is temporary |
| UDP / IP | DNS, QUIC, WebRTC, raw IP | No separate connector type | Harbor must deny these. Compass UDP-off must cover them. |

Current headed embedding injects `UnixConnector` only. `BrowserConfig::unix_only()` stores a transport list that the Servo backend does not read yet. Harbor's deny of TCP, UDP, and IP is required and not enforced.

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
- `tor` — Tor connector module (empty dependency list)
- `named-pipe` — named pipe flag (unimplemented)
- `servo` — embed Servo (path dependency on a local Servo tree today)
- `webview` — optional wry/tao backend; cannot load transport URLs

Default features are the transport layer without the Servo engine.

## Usage

```toml
[dependencies]
rigging = { git = "https://github.com/marctjones/rigging", features = ["unix"] }
```

Transport URL parsing works with the default features. Embedding Servo needs `--features servo` and a Servo tree this crate can compile against.

## Harbor and Compass

**Harbor** runs local apps. Page loads stay on transports that are not TCP, UDP, or IP. The usual URL is `http::unix///tmp/app.sock/`. Harbor calls `BrowserBuilder` and `BrowserConfig::unix_only()`. Rigging still has to enforce that deny, including UDP and IP paths the HTTP connector does not own.

**Compass** is the privacy browser. The user can turn individual transports off. TCP or UDP turned off stays hard off: no silent fallback. Compass chrome stays in Compass.

## Corsair

Tor in this crate currently uses `TorConnector`: a Unix socket to Corsair, length-prefixed bincode, default path `/tmp/servo-sockets/corsair.sock`. That is not SOCKS5.

Corsair is a separate process only until Arti can be embedded safely in Rigging. If Arti can live in-process, the daemon is not required.

## Servo pin

The Servo fork integration branch is `develop` at `4b87d3a` (Servo 0.9.0).

**Current Rigging does not yet build that tree.**

- This crate's `servo` feature still path-depends on `libservo` under `/home/marc/servo`
- Headed embed calls `ServoBuilder::with_connector`
- `develop` names the embed crate `servo`, has no `with_connector`, and routes Tor through SOCKS5 on localhost TCP
- Older notes that cite Servo `c0583492d60` or a `transport-layer` branch are not the current integration pin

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
├── patches/                   # Servo net patches for the tree this crate last built
├── DESIGN.md
├── IMPLEMENTATION_PLAN.md
└── AGENTS.md
```

## Current status

- Transport URL parsing works for TCP, Unix, named pipe, and Tor forms.
- `UnixConnector`, `TcpConnector`, and `TorConnector` exist as Hyper services.
- Headed window, event loop, resource init, and a continuous render loop exist. Painted page content is still unconfirmed.
- Harbor can compile against Rigging with `servo` and open a window. Unix HTTP fetch has returned 200 while the window stayed blank in Harbor troubleshooting.
- Connector selection from config, Harbor deny of TCP/UDP/IP, Compass hard-off, and a portable pin on `develop` `4b87d3a` are open.

## Related projects

- [Servo](https://github.com/servo/servo) — upstream engine
- [marctjones/servo](https://github.com/marctjones/servo) — fork; integration branch `develop`
- [Harbor](https://github.com/marctjones/harbor) — local apps; deny TCP, UDP, and IP
- [Compass](https://github.com/marctjones/compass) — privacy browser; per-transport hard off
- [Corsair](https://github.com/marctjones/corsair) — interim Tor process

## License

MPL-2.0, same as Servo.
