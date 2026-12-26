# Connector Integration Status

**Last updated:** 25 Dec 2026 (America/New_York)

## Current design

Rigging's distinct feature is embedded extended transports and the extended URL path specification. Connectors host those transports inside the embed.

Exported names: `TransportUrl`, `UnixConnector`, `BrowserBuilder`. `TcpConnector` and `TorConnector` are public in their modules. There is no exported `Connector` trait or `allows_url`.

Harbor must be able to deny TCP, UDP, and IP. Compass can turn individual transports hard off. Injecting `UnixConnector` is not that policy.

The Servo fork integration branch is `develop` at `4b87d3a`. **Current Rigging does not yet build that tree.** `develop` `ServoBuilder` has no `with_connector`. The notes below describe connector work on the local `/home/marc/servo` tree Rigging last built.

Corsair is temporary until Arti can be embedded safely in Rigging. Current Rigging `TorConnector` uses Corsair Unix-socket IPC. `develop` Tor is SOCKS5 over localhost TCP.

## Connector code in this crate

- TransportUrl parsing (`http::unix///...`, `http::tor//...`, and the other extended forms)
- `UnixConnector` implements `Service<Uri>`
- `TcpConnector` implements `Service<Uri>`
- `TorConnector` implements `Service<Uri>`
- `ComposedConnector` routes based on transport type

## Last-built Servo tree (`/home/marc/servo`)

On that tree:

- `ServoBuilder::with_connector()` was added
- `custom_connector` was threaded into resource threads and `create_http_states()`
- `create_http_client_with_connector<C>()` accepted a `Service<Uri>`
- `src/servoshell/desktop/app.rs` calls `.with_connector(...)` and injects `UnixConnector` only

FlexibleConnector on that tree used an enum plus a manual vtable so default and custom connectors could share `ServoClient`.

## Policy still open

1. Select TCP, Unix, or Tor from host config instead of always injecting Unix.
2. Enforce Harbor deny of TCP, UDP, and IP, including DNS, QUIC, WebRTC, and Servo fallbacks.
3. Enforce Compass hard-off with no silent fallback.
4. Honor `BrowserConfig.allowed_transports` and `connector_config` in the backend.
5. Move the hook to whatever `develop` `4b87d3a` can actually compile.

## Historical next steps from the bring-up notes

The original status file listed wiring, URL-hack removal, Harbor Unix loads, and `allowed_transports`. Those items remain open except where later commits injected `UnixConnector`. End-to-end painted content is unconfirmed.

## References

- Last-built Servo connector.rs: `/home/marc/servo/components/net/connector.rs`
- Rigging connectors: `src/unix_connector.rs`, `src/tcp_connector.rs`, `src/tor_connector.rs`
- [IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md)
- [DESIGN.md](../DESIGN.md)
- [PATCHES_STATUS.md](../PATCHES_STATUS.md)
