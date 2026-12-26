# Session Summary: GUI Window & Connector Integration

**Session record** with a current-status header added 25 Dec 2026 (America/New_York).

## Current design (read this first)

Rigging's distinct feature is embedded extended transports and the extended URL path specification. Embedding hosts those transports. The exported embed API is `BrowserBuilder`, `BrowserConfig`, and `BrowserEvent`.

Harbor must be able to deny TCP, UDP, and IP. `BrowserConfig::unix_only()` stores a Unix transport list and the Servo backend does not enforce it. Compass can turn individual transports hard off.

Corsair is temporary until Arti can be embedded safely in Rigging. Current Rigging `TorConnector` uses Corsair Unix-socket IPC.

The Servo fork integration branch is `develop` at `4b87d3a`. Current Rigging does not yet build that tree. Connector injection in this session used `ServoBuilder::with_connector` on the local `/home/marc/servo` tree. `develop` has no `with_connector`.

Painted page content is unconfirmed. A later Harbor troubleshooting note recorded HTTP 200 over a Unix socket with a blank window.

The rest of this file is the original session log.

---

## Overview

This session focused on two major areas:
1. **Completing the GUI window implementation** (Phase 2.3)
2. **Starting connector integration with Servo** (Phase 2.5/2.6)

## Accomplishments

### 1. GUI Window Implementation

**Problem**: Window appeared in taskbar but not on screen (GNOME Wayland issue)

**Root Cause**: Winit 0.30 + GNOME Wayland has window mapping bugs. Setting `WINIT_UNIX_BACKEND=x11` via environment variable was **ignored** by winit.

**Solution**: Force X11 backend programmatically in code:
```rust
use winit::platform::x11::EventLoopBuilderExtX11;

ServoShellEventLoop::Winit(
    WinitEventLoop::with_user_event()
        .with_x11()  // Force X11 backend - THIS IS THE FIX
        .build()
        .expect("Could not start winit event loop with X11 backend"),
)
```

**Location**: `src/servoshell/desktop/event_loop.rs:57-73`

**Results recorded in that session**:
- Window appeared on screen
- Events working (resize, focus, mouse, keyboard, close)
- Clean production-level logging
- Maximized window by default
- GNOME integration via XWayland

**Files Modified**:
- `src/servoshell/desktop/headed_window.rs` - Cleaned up debug logging (~150 lines removed)
- `src/servoshell/desktop/event_loop.rs` - Added X11 backend forcing
- `IMPLEMENTATION_PLAN.md` - Marked Phase 2.1-2.3 as complete
- `docs/GNOME_WAYLAND_COMPATIBILITY.md` - Technical documentation of the fix

**Commits**:
- `refactor: Clean up GUI window debug logging and force X11 backend` (fa3de15)
- `docs: Update implementation plan to reflect GUI window completion` (c085fdd)
- `docs: Add GNOME Wayland compatibility guide` (52e4aa7)

### 2. Connector Integration

**Goal**: Enable Rigging's transport-aware connectors (Unix sockets, Tor) to work with Servo's HTTP client.

**Solution Implemented**: FlexibleConnector enum with manual vtable for type erasure

**Architecture**:
```rust
// Enum supporting both default and custom connectors
pub enum FlexibleConnector {
    Default(InstrumentedConnector<ProxyConnector>),
    Custom(Arc<Mutex<Box<dyn DynConnector>>>),
}

// Manual vtable for type-erased connections (avoids Pin<&mut Self> dyn-incompatibility)
pub trait DynConnection: Send + Sync {
    fn dyn_poll_read(&mut self, cx: &mut Context<'_>, buf: ReadBufCursor<'_>) -> Poll<Result<(), io::Error>>;
    fn dyn_poll_write(&mut self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<Result<usize, io::Error>>;
    fn dyn_poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), io::Error>>;
    fn dyn_poll_shutdown(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), io::Error>>;
    fn dyn_connected(&self) -> Connected;
}

// Type-erased connection wrapper
pub struct BoxedConnection {
    inner: Box<dyn DynConnection>,
}

pub enum FlexibleConnection {
    Default(<InstrumentedConnector<ProxyConnector> as Service<Uri>>::Response),
    Custom(BoxedConnection),
}

pub type ServoClient = Client<FlexibleConnector, BoxedBody>;
```

**Work Completed**:
- Implemented FlexibleConnector enum (~290 lines)
- Implemented DynConnection trait with manual vtable
- Implemented BoxedConnection wrapper
- Added Custom variant to FlexibleConnection
- Implemented Read/Write/Connection traits for FlexibleConnection
- Fixed MutexGuard Send issue (release lock before await)
- Added Sync bound to C::Response in create_http_client_with_connector
- Compiled net and libservo on the local Servo tree
- Threaded custom_connector from ServoBuilder through initialization
- Modified create_http_states() to use FlexibleConnector when custom connector provided

**Files Modified in Servo** (committed on that local tree):
- `components/servo/servo.rs` - Added ServoBuilder.with_connector() method
- `components/net/resource_thread.rs` - Thread connector through to HTTP client creation
- `components/net/connector.rs` - FlexibleConnector implementation (~290 lines added)

**Commits**:
- `feat: Add FlexibleConnector enum to support custom connectors` (fa55f1a)
- `feat: Implement Custom variant for FlexibleConnector` (fd9afb1)

## State at the end of that session

### Phase 2 Progress

- **2.1**: Directory structure set up
- **2.2**: Core files copied from servoshell
- **2.3**: GUI window implementation (headed_window.rs)
  - Window creation
  - Event handling
  - GNOME Wayland compatibility fix
  - Production logging
- **2.4**: Connectors exist in Rigging as `Service<Uri>` (no public `Connector` trait)
- **2.5**: Wire connector into Servo (FlexibleConnector enum)
- **2.6**: Servo net component patch (FlexibleConnector with manual vtable)
- **2.7**: Harbor launched a Flask app over UDS; painted page content was later unconfirmed

### End-to-End Demo notes from that session

**Goal**: Run Harbor displaying a Flask web app over Unix Domain Sockets

**Demo Configuration**:
- Flask app: `examples/hello-flask/app.py`
- Backend: gunicorn on Unix socket `/tmp/hello-harbor.sock`
- Frontend URL: `http::unix///tmp/hello-harbor.sock/`
- Harbor command: `cargo run --features servo -- --example hello-flask`

**Verification recorded then**:
```bash
$ curl --unix-socket /tmp/hello-harbor.sock http://localhost/
```

**Success criteria the session marked**:
- Flask backend starts automatically
- Unix socket created and accessible
- Harbor launches with Servo embedding
- Transport-aware URL (`http::unix://`) parsed
- UnixConnector integrated via FlexibleConnector
- HTTP requests flow through Unix socket
- Window opens

**Files Involved**:
- Harbor: `src/main.rs`
- Rigging: `src/embed/servoshell_backend.rs`
- Rigging: `src/unix_connector.rs`
- Servo: `components/net/connector.rs` (FlexibleConnector)

## Next Steps named in that session

1. Update Harbor documentation
2. Transport restrictions for Harbor (`unix_only()`, TCP blocked) — still open, and the rule is now deny TCP, UDP, and IP
3. Performance testing
4. Remove URL conversion hack in `embed/servoshell_backend.rs`
5. External link delegation
6. Document connector usage for Harbor/Compass against the exported API

## Technical Insights

### GNOME Wayland + Winit 0.30

Environment variables do not force winit backend selection. The session used the platform-specific X11 API.

### Hyper Client Type System

`Client<C, B>` is generic over connector type `C`. The session used enum dispatch so default and custom connectors could share `ServoClient`.

## Outstanding Questions from that session

1. Should private HTTP state also use the custom connector?
2. Performance impact of enum dispatch?
3. Upstream Servo contribution of FlexibleConnector?

Those questions sit under the current pin: `develop` `4b87d3a` does not carry `with_connector`.

## Summary

The session completed headed window bring-up on GNOME Wayland via X11, and threaded a custom connector through the local Servo tree. Current work is a portable pin on `develop` `4b87d3a`, Harbor deny of TCP/UDP/IP, Compass hard-off, and confirmed painted content.
