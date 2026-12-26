# Rigging Design Document

## Purpose

Rigging's distinct feature is **embedded extended transports** and the **extended URL path specification**.

The crate is a library. Harbor and Compass depend on it so a page can load over a named transport, using a URL that encodes that transport. Embedding exists to host those transports: it opens the window, runs the event loop, and feeds Servo the connector and policy for the requested URL.

Servo already ships an embed API (`servo::WebView`, `WebViewBuilder` on Servo 0.9.0). Rigging's public story is the transport layer, the extended URL form, and the policy that decides which transports an embed may use.

## Product rules

These rules come from Marc Jones (2026-12-25). Designs and implementations in this family follow them.

1. **Rigging** owns embedded extended transports and the extended URL path specification. Embedding hosts those transports.
2. **Harbor** must be able to deny TCP, UDP, and IP. Allowed transports are those that are not TCP, UDP, or IP, such as Unix sockets. Named pipes fit that rule.
3. **Compass** lets the user turn individual transports off. When a transport is turned off, including TCP or UDP, that transport stays **hard off**. The embed must not fall back to a disabled transport.
4. **Corsair** is a separate process only until Arti can be embedded safely in Rigging. If Arti can live in-process, Corsair is not needed as its own daemon.

## What Rigging is

| Rigging is | Rigging is not |
|------------|----------------|
| A library for extended transports and extended URL paths | A browser with chrome |
| The host that lets Harbor and Compass embed those transports | A private WebView product that replaces Servo's embed API |
| Shared by Harbor and Compass | Harbor's backend manager or Compass's privacy UI |
| A crate that ships transport code and Servo `net` patches | A full fork of Servo |

```
Harbor / Compass
    │  extended URLs, transport policy
    ▼
Rigging
    │  URL parsing, connectors, embed host, transport deny/allow
    ▼
Servo (engine) + Servo net patches
```

## Extended URL path specification

Standard URLs keep their usual meaning: `http://example.com/` and `https://example.com/` use TCP.

An explicit transport is written as:

```
scheme::transport//authority/path?query#fragment
```

| Form | Meaning |
|------|---------|
| `http://example.com/` | TCP (implicit) |
| `https://example.com/` | TCP with TLS (implicit) |
| `http::tcp//example.com/` | TCP (explicit) |
| `https::tcp//example.com/` | Explicit TCP |
| `http::unix///tmp/app.sock/` | Unix socket, absolute path (three slashes after `unix`) |
| `http::unix//var/run/app.sock/` | Unix socket, relative path (two slashes) |
| `http::pipe//myapp/` | Windows named pipe |
| `http::tor//example.onion/` | Tor |
| `http://example.onion/` | `.onion` selects Tor |

The path after the authority is the HTTP path on that transport. For Unix sockets the authority is the socket path; the remainder is the request path (`http::unix///tmp/app.sock/api/v1`).

`TransportUrl::parse` is the crate entry for this syntax. `Transport` names the transports: `Tcp`, `Unix`, `NamedPipe`, `Tor`, and the reserved names `Ssh` and `Quic`.

## Transports

| Transport | URL | Code today | Notes |
|-----------|-----|------------|-------|
| TCP | `http::tcp//host/` or ordinary `http://` | `TcpConnector` in `src/tcp_connector.rs` | Compass may leave TCP on. Harbor must be able to deny it. |
| Unix socket | `http::unix///path.sock/` | `UnixConnector` (re-exported from `lib.rs`) | Harbor's current local transport |
| Named pipe | `http::pipe//name/` | Not implemented | Windows local transport; not TCP, UDP, or IP |
| Tor | `http::tor//host/` or `.onion` | `TorConnector` in `src/tor_connector.rs` | Interim path talks to Corsair over a Unix socket |
| UDP / IP as such | (engine paths: DNS, QUIC, WebRTC, raw sockets) | No dedicated UDP transport type | Harbor must still deny UDP and IP. Compass UDP-off must cover these paths, or the switch is only a label |
| SSH, QUIC | reserved names | Not implemented | Future |

Connectors in this crate implement `tower_service::Service<Uri>`. The crate does not export a `Connector` trait, `allows_url`, or `UdsConnector`.

Current embed wiring injects `UnixConnector` only, and only when `use_custom_connector` is set. `BrowserConfig::unix_only()` stores `allowed_transports`, and the Servo backend does not read that field. Harbor's deny of TCP, UDP, and IP is a required product property that the backend still has to enforce. Injecting a Unix connector is not that enforcement: a rewritten `http://localhost/` load can fall through to TCP if the Unix connector is absent.

## Transport policy

Rigging must give the host a way to name the transports an embed may use, and must enforce that list in the engine.

**Harbor.** Deny TCP, UDP, and IP for page loads and for other engine network paths. Unix sockets are allowed. Named pipes are allowed when implemented. External http(s) links stay a Harbor concern (hand off to the OS browser); they are still TCP/IP and stay closed inside the Harbor window.

**Compass.** Each transport can be turned off on its own. Hard off means:

- Ordinary `https://` fails when TCP is off. The browser does not silently use TCP because Tor or another connector failed.
- UDP off includes non-HTTP UDP paths (DNS over UDP, QUIC, WebRTC), or the switch does not match the rule.
- Tor mode today uses a local socket to Corsair. Whether loopback TCP counts as TCP for the hard-off switch needs a written product decision once the engine path is unified. A SOCKS hop to `127.0.0.1:9050` is TCP and IP.

Current `BrowserConfig` can store `allowed_transports` and `unix_only()`. That is not yet a complete policy surface for UDP, IP, or Compass hard-off, and it is not enforced.

## Embedding hosts the transports

Applications start an embed with the API this crate exports:

```rust
use rigging::embed::{BrowserBuilder, BrowserConfig};

BrowserBuilder::new()
    .config(
        BrowserConfig::new("http::unix///tmp/app.sock/")
            .with_title("My App")
            .with_size(1200, 800),
    )
    .run()?;
```

Crate-root re-exports from `src/lib.rs`:

- `TransportUrl`, `Transport`, `TransportChain`, `TransportError`
- `UnixConnector` (with the `unix` feature)
- `BrowserBuilder`, `BrowserConfig`, `BrowserEvent`, `EmbedError`, `is_browser_available`

Also public through modules:

- `rigging::tcp_connector::TcpConnector` (`tcp` feature)
- `rigging::tor_connector::TorConnector` (`tor` feature)
- `rigging::composed::{ComposedConnector, ComposedConfig, ...}`
- `rigging::embed` also exports `NavigationEvent`, `LoadState`, and, with `servo`, `Transport` and `ComposedConfig`

`BrowserConfig` carries the URL, window options, and (with `servo`) `allowed_transports` and `connector_config`. `BrowserBuilder::run` starts the window and event loop.

Rigging keeps chrome out of this crate: no toolbar, tabs, bookmarks, or Compass privacy UI. The embed path is how a host loads an extended URL. It is the host, not the unique product.

Internal code under `src/servoshell/` is a chrome-stripped copy of servoshell window and event-loop work. Types named `WebView` there are Servo's own types used by that internal shell. They are not Rigging's public API.

## Tor path and Corsair

Until Arti can be embedded safely in Rigging, Tor connections go to the Corsair process:

- Unix socket, length-prefixed bincode
- `TorConnector` default socket: `/tmp/servo-sockets/corsair.sock`
- Request is connect to host and port; after success the socket is a byte relay
- This Rigging connector does not speak SOCKS5

`ComposedConfig` still defaults `tor_socket` to `/tmp/servo-sockets/tor.sock` and comments it as a SOCKS socket. That default disagrees with `TorConnector`. The `tor` Cargo feature is an empty dependency list; the module is behind `cfg(feature = "tor")`.

When Arti can be embedded safely in Rigging, the separate Corsair process can go away. Designs must not treat the daemon as permanent, and must not treat "never embed Arti" as a lasting rule.

## Servo pin

The Servo fork integration branch is **`develop` at `4572e4c`** (Servo 0.9.0, plus the Webrender patch, the extended URL parser, and the network hook). Fork `main` stays the release branch until a release is requested.

Rigging builds that tree with `--features servo,tor`. Painted page content is still unconfirmed.

What this crate does today:

- `Cargo.toml` depends on `libservo`, `net`, and `webdriver_server` under `/home/marc/servo`
- Headed embed calls `ServoBuilder::with_connector`
- `patches/` were recorded against Servo `c0583492d60` (27 Jan 2026); [PATCHES_STATUS.md](./PATCHES_STATUS.md) now treats that SHA as historical

What `develop` at `4b87d3a` actually has:

- Embed crate named `servo`, not `libservo`
- `ServoBuilder` with `opts`, `preferences`, `event_loop_waker`, and `protocol_registry`; no `with_connector`
- `servo::WebView` and `WebViewBuilder`
- Transport URL parsing, Unix connector, and a Tor connector
- Tor on that tree is SOCKS5 over TCP to `127.0.0.1:9050` or `9150`

Harbor cannot treat a localhost SOCKS hop as compatible with "deny TCP, UDP, and IP." Compass cannot treat that hop as compatible with TCP hard-off unless the product exempts it. Rigging's Corsair Unix-socket protocol and `develop`'s SOCKS5 connector are two Tor designs. The family needs one stack before Harbor and Compass can be finished against a portable Servo pin.

Moving Rigging onto `develop` requires a package-name change, a connector-injection path that tree actually has (or another hook), transport policy that Harbor and Compass can rely on, and a Tor hop that respects the deny/hard-off rules.

## Goals

1. Parse and load extended transport URLs.
2. Host those loads in an embed Harbor and Compass can call.
3. Enforce transport policy: Harbor deny of TCP, UDP, and IP; Compass per-transport hard off.
4. Keep Servo as the engine, with the smallest `net` change that makes extended transports and policy real.
5. Keep Corsair only for the interim Tor process.

## Non-goals

1. Browser chrome (Compass owns that).
2. Harbor backend process management (`app.toml`, starting the local server).
3. A second public WebView type that copies Servo's embed API.
4. A general-purpose HTTP client.
5. A permanent separate Tor process once Arti can be embedded safely.

## Security

1. Unix socket files need restrictive permissions (for example `0600`).
2. Harbor's network boundary is deny of TCP, UDP, and IP, including fallbacks inside Servo's default stack.
3. Compass hard-off must fail closed: a disabled transport stays unused.
4. Do not log secrets from transport or Tor IPC.
5. Validate Unix socket paths before connect.

## Development workflow

Transport and embed work happens in this repository. Servo `net` changes belong on the fork's `develop` integration branch once Rigging is moved onto that tree. Until then, record every mismatch with `develop` `4b87d3a` instead of citing `c0583492d60`, `transport-layer`, or `/home/marc/servo` as the current engine pin.

See `IMPLEMENTATION_PLAN.md` for remaining work and `AGENTS.md` for contributor rules.
