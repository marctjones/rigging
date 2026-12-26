# Rigging Implementation Plan

## Overview

Rigging's distinct feature is **embedded extended transports** and the **extended URL path specification**. Embedding hosts those transports for Harbor and Compass.

- **servoshell** = Servo's reference shell (browser UI + embedding code)
- **Rigging** = library for extended transports, extended URL paths, and an embed host (no browser chrome)
- **Harbor** = local apps on Rigging; must be able to deny TCP, UDP, and IP
- **Compass** = privacy browser on Rigging; user can turn individual transports hard off
- **Corsair** = interim Tor process until Arti can be embedded safely in Rigging

```
┌─────────────────────────────────────────────────────────────────┐
│                    APPLICATIONS                                  │
├─────────────────────────────┬───────────────────────────────────┤
│         HARBOR              │           COMPASS                  │
│  - No browser chrome        │  - Full browser chrome             │
│  - Backend management       │  - Per-transport hard off          │
│  - Deny TCP, UDP, and IP    │  - TCP / Tor / other transports    │
└─────────────────────────────┴───────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                    RIGGING (this repo)                           │
│  - Extended URL paths (http::unix///..., http::tor//..., ...)     │
│  - Connectors (Unix, TCP, Tor)                                   │
│  - Embed host: BrowserBuilder / BrowserConfig / BrowserEvent     │
│  - Transport policy (deny / hard off)                            │
│  - NO browser chrome                                             │
└─────────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                    SERVO                                         │
│  - WebRender, Stylo, Layout, Script, etc.                       │
│  - Integration pin: marctjones/servo develop @ 5d6e64e           │
│  - Rigging builds that tree with features servo,tor              │
└─────────────────────────────────────────────────────────────────┘
```

The crate exports `TransportUrl`, `Transport`, `UnixConnector`, and `rigging::embed::{BrowserBuilder, BrowserConfig, BrowserEvent}`. `TcpConnector` and `TorConnector` live in their modules. Connectors implement `tower_service::Service<Uri>`. Servo 0.9.0 already exports `servo::WebView`; Rigging's public embed entry is `BrowserBuilder`.

## Current Status

**Phase 1 (Transport Layer): complete for TCP, Unix, and Tor connector code**

- Transport-aware URL parsing works
- TCP, Unix, and Tor connectors exist as Hyper services
- Named pipes, SSH, and QUIC are not implemented
- `tor` and `named-pipe` Cargo features have empty dependency lists (`tor` still gates the module)

**Phase 2 (Servo Embedding): largely implemented, not finished as a product dependency**

Done:

- Servoshell core copied under `src/servoshell/` with chrome stripped
- Headed window, X11 backend force on Linux, event loop
- Servo resources init and continuous rendering loop (`6121666`, 2026-05-13)
- `ServoBuilder::with_connector()` patches in `patches/` for the tree this crate last built
- Public API: `BrowserBuilder`, `BrowserConfig`, `BrowserEvent`
- Harbor compiles against Rigging with the `servo` feature and opens a window

Not done, or only partly true:

- Embedding injects **`UnixConnector` only**. `TcpConnector` and `TorConnector` are not selected from `BrowserConfig`
- `BrowserConfig::unix_only()` stores `allowed_transports`, but the Servo backend never reads that field or `connector_config`
- Harbor deny of TCP, UDP, and IP is not enforced. A Unix connector default is not that deny
- Compass per-transport hard off is not implemented in the embed path
- Servo pin is `marctjones/servo` `develop` at `5d6e64e`. `cargo check --features servo,tor` succeeds
- Rigging `TorConnector` bootstraps Arti in-process. Page loads go through Rigging's network, not Servo's own HTTP client
- `BrowserConfig::unix_only()` installs Harbor policy. Compass defaults leave TCP, UDP, and WebRTC off
- `tests/page_loads.sh` checks painted Compass and Harbor loads
- `tests/transport_loads.sh` checks a TCP-on clearnet load, the same load with TCP and Tor off, and the same load over Tor with TCP off
- Named pipes, WebSockets, UDP, and chains fail closed
- `egui-winit` is still a Servo-feature dependency even though Rigging strips egui chrome

**GUI status:** Compass default `https://example.com/` paints over Tor with TCP unused. Harbor policy paints `http::unix///tmp/app.sock/`.

**Current priority:** loads go through the embedder network on `5d6e64e`. WebSockets stay fail-closed until a stream can be returned. The fork no longer compiles leftover dial modules. Do not start Harbor or Compass product work from this crate.

---

## Phase 1: Transport Layer ✓ COMPLETE (TCP / Unix / Tor)

### 1.1 Basic Types ✓

- [x] `Transport` enum
- [x] `TransportChain` struct
- [x] `TransportError` error types

### 1.2 URL Parsing ✓

- [x] `TransportUrl` struct
- [x] Parse transport from URL scheme
- [x] Extract socket path for Unix/Pipe
- [x] Standard URL component extraction

### 1.3 Connectors

- [x] TCP connector (`TcpConnector`)
- [x] Unix socket connector (`UnixConnector`, including dynamic socket path)
- [x] Tor connector via Corsair binary IPC (`TorConnector`)
- [x] `ComposedConnector` routing helper
- [ ] Named pipe connector (`Transport::NamedPipe` returns not available)
- [ ] Unit tests for TCP and Tor connectors (Unix, URL, and composed tests exist)
- [ ] Align `ComposedConfig` Tor socket default with `TorConnector` (`/tmp/servo-sockets/corsair.sock`)

---

## Phase 2: Embed host for extended transports

The copy-and-strip work is done. Remaining Phase 2 work is transport hosting, policy enforcement, and a Servo pin Rigging can build.

### 2.1 Set Up Directory Structure ✓

- [x] Create `src/servoshell/` directory
- [x] Create `src/servoshell/desktop/` subdirectory
- [x] Set up module declarations

### 2.2 Copy Core Files ✓

- [x] Copy core servoshell embedding files
- [x] Fix imports and module paths
- [x] Compile with the `servo` feature (against the local Servo path)

### 2.3 Extract Core from headed_window.rs ✓

- [x] Minimal headed window without servoshell chrome
- [x] Force X11 backend on Linux for GNOME Wayland
- [x] Event handling, resize, close
- [x] Resource init and continuous repaint loop (2026-05-13)
- [ ] Confirm page content paints in the window

### 2.4 Connector and policy wiring

Connectors implement `Service<Uri>`. Policy is a separate requirement from connector injection.

- [x] `UnixConnector`
- [x] `TcpConnector`
- [x] `TorConnector`
- [ ] Choose connector from config instead of always injecting `UnixConnector` in `servoshell/desktop/app.rs`
- [ ] Enforce Harbor deny of TCP, UDP, and IP (today `unix_only()` only stores `Transport::Unix`, and the backend ignores it)
- [ ] Give Compass a way to turn individual transports hard off, including non-HTTP UDP/IP paths
- [ ] Use `connector_config` (Corsair socket, socket dir) when building the connector
- [ ] Export `TcpConnector` and `TorConnector` from `lib.rs` if hosts need crate-root names (today only `UnixConnector` is re-exported; the modules are public)

### 2.5 Wire transports into Servo initialization

- [x] `desktop/app.rs` calls `ServoBuilder::with_connector` when `use_custom_connector` is set (tree this crate last built)
- [ ] Pass Compass TCP/Tor connectors through a hook the pinned Servo tree actually has
- [ ] Stop assuming every embed is a Unix app
- [ ] Fail closed when a denied or hard-off transport is requested

### 2.6 Servo pin and net integration

- [x] Patch files in `patches/`, including `0009-connector-injection.patch`
- [x] `apply-patches.sh`
- [ ] Build against fork `develop` at `4b87d3a`, or record a newer `develop` SHA if that branch moves
- [ ] Replace `/home/marc/servo` `libservo` path dependencies with the `servo` crate name `develop` uses
- [ ] Replace `with_connector` with a hook that exists on the pin, or add the smallest net change on `develop`
- [ ] Unify Tor: Rigging/Corsair Unix IPC versus `develop` SOCKS5 on localhost TCP. Harbor deny and Compass TCP hard-off cannot ignore that choice
- [ ] Keep Corsair only until Arti can be embedded safely in Rigging
- [ ] Automated check that the chosen Servo pin still compiles (issue #7)
- [ ] `0004-http-loader.patch` remains optional/deferred

### 2.7 Public API

Shipped API (document this):

```rust
pub use embed::{BrowserBuilder, BrowserConfig, BrowserEvent, EmbedError, is_browser_available};
pub use unix_connector::UnixConnector;
pub use transport_url::TransportUrl;
pub use types::{Transport, TransportChain, TransportError};
```

- [x] `BrowserConfig`, `BrowserBuilder`, `BrowserEvent`
- [x] Hide servoshell types from the documented embed entry points
- [x] Design docs describe the exported embed API (`BrowserBuilder`)
- [ ] Event callback is accepted by `BrowserBuilder` but the Servo backend does not emit navigation/title events beyond init/window/close
- [ ] `BrowserConfig` policy fields that Harbor and Compass need for deny / hard off, including UDP and IP

### 2.8 Testing

- [x] Unit tests for transport URL parsing
- [x] Unit tests for Unix connector and composed connector
- [x] Unit tests for embed config/builder/events
- [ ] Unit tests for TCP and Tor connectors
- [ ] Test that Harbor deny blocks TCP, UDP, and IP
- [ ] Test that Compass hard-off does not fall back to a disabled transport
- [ ] Test that TCP embedding allows normal browsing when TCP is on
- [ ] Integration test: headed window paints HTML
- [ ] Integration test: Harbor Flask page over UDS renders

---

## Phase 3: Windows Support

Not started.

### 3.1 Named Pipe Connector

- [ ] Implement `PipeConnector` for Windows
- [ ] Support `http::pipe//pipename/` URLs
- [ ] Named pipes count as Harbor-allowed transports (not TCP, UDP, or IP)
- [ ] Test on Windows

### 3.2 Platform Abstraction

- [ ] Ensure embed API works on Windows
- [ ] Cross-platform CI

---

## Phase 4: Advanced Features

Not started.

### 4.1 Connection Management

- [ ] Optional connection pooling
- [ ] Health checking
- [ ] Automatic reconnection

### 4.2 Observability

- [ ] Tracing integration
- [ ] Metrics collection
- [ ] Replace leftover `eprintln` debug traces from the GUI bring-up with normal logging

### 4.3 Tor process lifetime

- [ ] Keep Corsair as the interim Tor process
- [ ] Embed Arti in Rigging when that can be done safely
- [ ] Drop the separate Corsair process if Arti is in-process

---

## Milestones

### v0.1.0 - Transport Layer ✓ COMPLETE

- [x] Transport-aware URL parsing
- [x] TCP, Unix, and Tor connectors
- [x] Tor connector talks Corsair IPC

Crate version is already `0.2.0`.

### v0.2.0 - Embed host [IN PROGRESS]

- [x] Fork servoshell core into Rigging
- [x] Strip browser chrome
- [x] Connector injection into the Servo tree this crate last built (`with_connector`)
- [x] Patch set for that tree exists
- [x] Public embed API (`BrowserBuilder`)
- [x] Harbor can launch the embed API
- [x] Portable Servo dependency on the fork integration branch (`develop` `5d6e64e`)
- [x] TCP embedding for Compass when TCP is on
- [x] Tor embedding for Compass
- [x] Harbor can deny TCP, UDP, and IP
- [x] Compass can turn individual transports hard off
- [x] Headed rendering of fetched HTML confirmed

### v0.3.0 - Windows Support

- [ ] Named pipe connector
- [ ] Cross-platform embed API

### v1.0.0 - Stable Release

- [ ] Full documentation matching the real API
- [ ] Comprehensive tests
- [ ] API stability guarantee for the exported embed and transport types
- [ ] Arti embed decision recorded; Corsair removed if Arti is in-process

---

## Key Files

### In this repo

- `src/embed/` - public embed API and Servo backend
- `src/servoshell/` - internal window and event-loop hosting
- `rigging-contract/` - parser, request types, and `Network`
- `src/network.rs`, `src/policy.rs`, `src/http_exchange.rs`, `src/dns_tcp.rs`
- `src/unix_connector.rs`, `src/tcp_connector.rs`, `src/tor_connector.rs`, `src/composed.rs`
- `src/transport_url.rs`, `src/types.rs`

### Servo

- Integration branch: `marctjones/servo` `develop` at `5d6e64e`
- `components/net/` - request hook into Rigging
- `components/servo/` - crate name `servo` on that tree, with `WebView` / `WebViewBuilder`
- `ports/servoshell/` - original shell the internal host was copied from

`Cargo.toml` git-depends on that Servo revision. There is no `/home/marc/servo` path dependency.

---

## Dependencies

### Transport Layer

| Crate | Version | Purpose |
|-------|---------|---------|
| tokio | 1.x | Async runtime |
| url | 2.x | URL parsing |
| thiserror | 1.x | Error handling |
| hyper / tower-service | 1.x / 0.3 | Connector services |
| bincode | 1.x | Corsair IPC (interim) |

### Servo Embedding (`servo` feature)

| Crate | Purpose |
|-------|---------|
| servo | git dependency on `marctjones/servo` `develop` `5d6e64e` |
| winit | Window management |
| surfman | GPU surface |
| euclid | Geometry |
| raw-window-handle | Window handles |

The `webview` feature (wry/tao) remains optional and is documented as not recommended. It cannot load transport URLs.

---

## Open Questions

1. The fork at `5d6e64e` asks the embedder for HTTP, file, and WebSocket opens. WebSockets stay fail-closed until a stream can be returned. The fork no longer compiles leftover dial modules.
2. Tor is in-process Arti. Corsair is not on the load path.
3. Loopback TCP still counts as TCP for Compass hard-off. Compass defaults leave TCP off.
4. Named pipes stay fail closed until a pipe plugin exists. The Unix proof does not need them.
5. Arti is already in-process. Corsair stays a separate repository until Marc decides.

## Related docs

- `DESIGN.md`, `README.md`, `AGENTS.md`, `PHASE2_PROGRESS.md`, `SERVO_DEPENDENCY_NOTES.md`, and `BUILD_INSTRUCTIONS.md` describe extended transports, the exported API, Harbor deny, Compass hard-off, and the Servo pin. Some older notes still name earlier trees.
- `CLAUDE.md`, `.cursorrules`, `GEMINI.md`, and `.github/copilot-instructions.md` are symlinks to `AGENTS.md`
- Session notes in `SESSION_SUMMARY.md` and `docs/CONNECTOR_INTEGRATION_STATUS.md` record connector bring-up on the last-built Servo tree

## Contributing

See AGENTS.md for AI assistant guidelines and coding standards.
