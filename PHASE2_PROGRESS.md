# Rigging Phase 2 Progress - Embed host for extended transports

**Last updated:** 25 Dec 2026 (America/New_York)

This note replaces the 27 Jan 2026 snapshot that still described headed mode as a placeholder and Rigging as a "stable embedding API" project.

## Product frame

Rigging's distinct feature is embedded extended transports and the extended URL path specification. Embedding hosts those transports.

The exported embed API is `BrowserBuilder`, `BrowserConfig`, and `BrowserEvent`. Servo 0.9.0 already exports `servo::WebView`. Internal `src/servoshell/` code may use Servo's own `WebViewDelegate` types.

Harbor must be able to deny TCP, UDP, and IP. Compass can turn individual transports hard off. Corsair is temporary until Arti can be embedded safely in Rigging.

The Servo fork integration branch is `develop` at `4b87d3a`. Current Rigging does not yet build that tree.

## What exists in the tree

- `src/servoshell/` and `src/servoshell/desktop/` hold chrome-stripped window and event-loop code
- Headed window, X11 backend force on Linux, event loop
- Servo resources init and continuous rendering loop (`6121666`, 13 May 2026)
- `UnixConnector`, `TcpConnector`, and `TorConnector` as `Service<Uri>`
- Public host: `BrowserBuilder` / `BrowserConfig` / `BrowserEvent`
- Harbor can compile with the `servo` feature and open a window

## What is still open

- Headed embed injects `UnixConnector` only
- `BrowserConfig::unix_only()` is stored and not enforced
- Harbor deny of TCP, UDP, and IP is not enforced, including UDP and IP paths the HTTP connector does not own
- Compass hard-off is not wired
- Servo remains a path dependency on `/home/marc/servo` (`libservo`)
- Painted page content is unconfirmed; Harbor troubleshooting recorded HTTP 200 over a Unix socket with a blank window
- `develop` `4b87d3a` has no `with_connector` and uses SOCKS5 Tor over TCP

## Historical 27 Jan 2026 start

On 27 Jan 2026 Phase 2 began by copying servoshell embedding files into `src/servoshell/`. At that moment `headed_window.rs` was still a placeholder, imports were unfinished, and the Servo dependency was not compiling. Later commits extracted the headed window, forced the X11 backend, and added a render loop. Connector injection used `Service<Uri>` and `ServoBuilder::with_connector` on the tree Rigging last built, not a public `Connector` trait with `allows_url`.

## Related

- [IMPLEMENTATION_PLAN.md](./IMPLEMENTATION_PLAN.md)
- [DESIGN.md](./DESIGN.md)
- [PATCHES_STATUS.md](./PATCHES_STATUS.md)
