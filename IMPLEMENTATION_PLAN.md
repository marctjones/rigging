# Rigging Implementation Plan

## Overview

Rigging is a **fork of servoshell's core embedding code** with browser chrome stripped out, plus a **transport layer**.

- **servoshell** = Servo's reference shell (browser UI + embedding code)
- **Rigging** = servoshell embedding code (no browser chrome) + pluggable connectors + stable embed API
- **Harbor** = Rigging + backend management + Unix-only networking
- **Compass** = Rigging + browser UI + TCP and Tor

```
┌─────────────────────────────────────────────────────────────────┐
│                    APPLICATIONS                                  │
├─────────────────────────────┬───────────────────────────────────┤
│         HARBOR              │           COMPASS                  │
│  - No browser chrome        │  - Full browser chrome             │
│  - Backend management       │  - Tor integration                 │
│  - Unix-only transport      │  - TcpConnector + TorConnector     │
└─────────────────────────────┴───────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                    RIGGING (this repo)                           │
│  - BrowserBuilder / BrowserConfig / BrowserEvent                 │
│  - Window management (winit/surfman)                             │
│  - Hyper Service connectors (Unix, TCP, Tor)                     │
│  - NO browser chrome                                             │
└─────────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                    SERVO                                         │
│  - WebRender, Stylo, Layout, Script, etc.                       │
│  - Patches to net for connector injection                        │
└─────────────────────────────────────────────────────────────────┘
```

Documentation still teaches `WebView`, `UdsConnector`, and a custom `Connector` trait with `allows_url`. The crate does not export those names. The live API is `rigging::embed::{BrowserBuilder, BrowserConfig, BrowserEvent}` and `UnixConnector` / `TcpConnector` / `TorConnector` as `tower_service::Service<Uri>`.

## Current Status

**Phase 1 (Transport Layer): complete for TCP, Unix, and Tor connector code**

- Transport-aware URL parsing works
- TCP, Unix, and Tor connectors exist as Hyper services
- Named pipes, SSH, and QUIC are not implemented
- `tor` and `named-pipe` Cargo features are empty flags

**Phase 2 (Servo Embedding): largely implemented, not finished as a product dependency**

Done:

- Servoshell core copied under `src/servoshell/` with chrome stripped
- Headed window, X11 backend force on Linux, event loop
- Servo resources init and continuous rendering loop (`6121666`, 2026-05-13)
- `ServoBuilder::with_connector()` patches in `patches/`
- Public API: `BrowserBuilder`, `BrowserConfig`, `BrowserEvent`
- Harbor compiles against Rigging with the `servo` feature and opens a window

Not done, or only partly true:

- Embedding injects **`UnixConnector` only**. `TcpConnector` and `TorConnector` are not selected from `BrowserConfig`
- `BrowserConfig::unix_only()` stores `allowed_transports`, but the Servo backend never reads that field or `connector_config`
- Servo crates are path dependencies on `/home/marc/servo`
- Patch notes target Servo `c0583492d60` (2026-01-27). Fork `main` is still the 2025-11-28 snapshot and has no transport patches. Fork `transport-layer` has older transport code and no `with_connector`
- Harbor troubleshooting as of 2026-05-13: HTTP over Unix sockets succeeds (200 OK), window still blank. The May 13 rendering commit has no follow-up in this repo confirming a painted page
- `PHASE2_PROGRESS.md` and the README “Current Status” section still describe headed mode as stubbed and the event loop as init-only. Those notes are stale relative to the code
- `egui-winit` is still a Servo-feature dependency even though Rigging is supposed to strip egui chrome

**GUI status:** window, input, and a rendering loop exist. Painted page content is not confirmed by a later commit.

**Current priority:** make the Servo dependency portable, inject the right connector per app, enforce transport restrictions, and confirm headed rendering.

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

---

## Phase 2: Fork servoshell into Rigging

The copy-and-strip work is done. Remaining Phase 2 work is API wiring, enforcement, and a portable Servo pin.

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

### 2.4 Connector wiring (actual design)

The planned `Connector` trait was not added. Connectors implement `Service<Uri>`.

- [x] `UnixConnector`
- [x] `TcpConnector`
- [x] `TorConnector`
- [ ] Choose connector from config instead of always injecting `UnixConnector` in `servoshell/desktop/app.rs`
- [ ] Honor `unix_only()` / `allowed_transports` so Harbor cannot open TCP URLs
- [ ] Use `connector_config` (Corsair socket, socket dir) when building the connector
- [ ] Export `TcpConnector` and `TorConnector` from `lib.rs` (today only `UnixConnector` is re-exported)
- [ ] Decide whether to keep the Hyper `Service` design or still add the documented `Connector` trait

### 2.5 Wire Connector into Servo Initialization

- [x] `desktop/app.rs` calls `ServoBuilder::with_connector` when `use_custom_connector` is set
- [ ] Pass Compass TCP/Tor connectors through that hook
- [ ] Stop assuming every embed is a Unix app

### 2.6 Patch Servo's net Component

- [x] Patch files in `patches/`, including `0009-connector-injection.patch`
- [x] `apply-patches.sh`
- [ ] Retarget patches from the documented 2026-01-27 Servo commit to the Servo revision Rigging actually builds
- [ ] Replace `/home/marc/servo` path dependencies with a pin the other repos can use (`marctjones/servo` once that fork carries the patches)
- [ ] Automated check that patches still apply (issue #7)
- [ ] `0004-http-loader.patch` remains optional/deferred

### 2.7 Public API

Shipped API (keep documenting this unless it is replaced):

```rust
pub use embed::{BrowserBuilder, BrowserConfig, BrowserEvent, EmbedError, is_browser_available};
pub use unix_connector::UnixConnector;
```

- [x] `BrowserConfig`, `BrowserBuilder`, `BrowserEvent`
- [x] Hide servoshell types from the documented embed entry points
- [ ] Planned `WebView` / `WebViewConfig` / `WebViewEvent` API (issue #3) is **not** in the crate
- [ ] Either implement that API or update AGENTS.md / Compass / Harbor guides to `BrowserBuilder`
- [ ] Event callback is accepted by `BrowserBuilder` but the Servo backend does not emit navigation/title events beyond init/window/close

### 2.8 Testing

- [x] Unit tests for transport URL parsing
- [x] Unit tests for Unix connector and composed connector
- [x] Unit tests for embed config/builder/events
- [ ] Unit tests for TCP and Tor connectors
- [ ] Test that Unix-only mode blocks TCP URLs
- [ ] Test that TCP embedding allows normal browsing
- [ ] Integration test: headed window paints HTML
- [ ] Integration test: Harbor Flask page over UDS renders

---

## Phase 3: Windows Support

Not started.

### 3.1 Named Pipe Connector

- [ ] Implement `PipeConnector` for Windows
- [ ] Support `http::pipe//pipename/` URLs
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

---

## Milestones

### v0.1.0 - Transport Layer ✓ COMPLETE

- [x] Transport-aware URL parsing
- [x] TCP, Unix, and Tor connectors
- [x] Tor connector talks Corsair IPC

Crate version is already `0.2.0`.

### v0.2.0 - Servo Embedding [IN PROGRESS]

- [x] Fork servoshell core into Rigging
- [x] Strip browser chrome
- [x] Connector injection into Servo (`with_connector`)
- [x] Patch Servo's net component (patch set exists)
- [x] Public embed API (`BrowserBuilder`, not `WebView`)
- [x] Harbor can launch the embed API
- [ ] Portable Servo dependency
- [ ] TCP embedding for Compass
- [ ] Tor embedding for Compass
- [ ] Enforce Unix-only mode for Harbor
- [ ] Headed rendering of fetched HTML confirmed

### v0.3.0 - Windows Support

- [ ] Named pipe connector
- [ ] Cross-platform embed API

### v1.0.0 - Stable Release

- [ ] Full documentation matching the real API
- [ ] Comprehensive tests
- [ ] API stability guarantee

---

## Key Files

### In this repo

- `src/embed/` - public embed API and Servo backend
- `src/servoshell/` - forked embedding code
- `src/unix_connector.rs`, `src/tcp_connector.rs`, `src/tor_connector.rs`, `src/composed.rs`
- `patches/` - Servo net patches

### Servo

- `components/net/` - connector hook
- `ports/servoshell/` - original shell this fork came from

The old plan pointed at `/home/marc/servo/...`. Builds still use `/home/marc/servo` via Cargo path deps.

---

## Dependencies

### Transport Layer

| Crate | Version | Purpose |
|-------|---------|---------|
| tokio | 1.x | Async runtime |
| url | 2.x | URL parsing |
| thiserror | 1.x | Error handling |
| hyper / tower-service | 1.x / 0.3 | Connector services |
| bincode | 1.x | Corsair IPC |

### Servo Embedding (`servo` feature)

| Crate | Purpose |
|-------|---------|
| libservo, net, webdriver_server | Path deps under `/home/marc/servo/components/...` |
| winit | Window management |
| surfman | GPU surface |
| euclid | Geometry |
| raw-window-handle | Window handles |

The `webview` feature (wry/tao) remains optional and is documented as not recommended. It cannot load transport URLs.

---

## Open Questions

1. Pin Servo as a git dependency on `marctjones/servo`, or keep applying patches to a local checkout?
2. Keep `BrowserBuilder`, or still build the `WebView` API from issue #3?
3. Keep Hyper `Service` connectors, or add the documented `allows_url` trait on top?
4. Should `0004-http-loader.patch` stay deferred now that Unix HTTP fetch works?

## Related stale docs (not this plan, but they disagree with it)

- `README.md` Current Status: headed mode stubbed; Phase 3 event loop pending
- `PHASE2_PROGRESS.md`: headed window still a placeholder
- `AGENTS.md`: `WebView` + `UdsConnector`

## Contributing

See AGENTS.md for AI assistant guidelines and coding standards.
