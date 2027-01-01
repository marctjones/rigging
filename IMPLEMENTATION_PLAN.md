# Rigging Implementation Plan

Updated 31 Dec 2026, America/New_York.

Rigging's distinct feature is embedded extended transports and the extended URL form. Harbor and Compass depend on Rigging. Rigging depends on the Servo fork. Rigging owns the parser, policy, HTTP, TLS, file reads, and every egress. Servo asks Rigging for each resource.

## Current pins

| Tree | Commit |
| --- | --- |
| Rigging `main` | pins Servo `01648be6` |
| Servo fork `develop` | `01648be6` |
| Compass `main` | `840cb1f`, still pins Rigging `ee880af` |
| Harbor `main` | `acff58c`, still pins Rigging `87c5679` |

`rigging-contract` holds `ParsedUrl`, `DataRequest`, `DataResponse`, `Network`, and `Peer`. The fork depends on that crate. Cargo git-depends on `marctjones/servo` `01648be6`. There is no `/home/marc/servo` path and no patch script.

## Architecture review, 31 Dec 2026

Keep the request-hook split. A Servo embedder intercept is not enough, because Servo would still fetch when the embedder does not take the request. The fork asks Rigging, and Rigging controls the bytes.

Do not pull Fetch out of Servo. Servo keeps CORS, the cookie jar, and redirect following. Each redirect is a new Rigging request.

Do not keep these leftovers:

- Copied servoshell under `src/servoshell/`. Host `servo::WebView`. Issue #25.
- Hand-written HTTP/1.1 in `src/http_exchange.rs`, with no HTTP/2. Speak HTTP with a library on the stream Rigging opened. Issue #26.
- Connector modules and `src/transport_url.rs`. Issue #27.
- Fork `components/net/transport_url.rs`, which splits Unix paths, rewrites localhost, and downgrades HTTPS. Issue #28.
- Cookie jar and HTTP cache keyed only by origin. Partition both by egress. Issue #29.

`BrowserBuilder` stays the public embed entry. Rigging does not publish a second WebView product.

## What already works

- Parser, default map, host rules, and honest peer fields
- Compass defaults: TCP off, ordinary HTTP and HTTPS over Tor, sticky host on
- Harbor policy: Unix or pipe only. Public URLs fail
- File, Unix, pipe, TCP, and in-process Arti egress
- Directory listing through the embedder
- UDP and WebRTC stay closed while policy leaves them off
- HTTPS pinned to UDP speaks QUIC and HTTP/3. HTTP/1.1 and HTTP/2 stay on the stream egresses
- Headed loads paint. `tests/page_loads.sh` covers a Compass Tor load and a Harbor Unix load
- The headed host reports the egress actually used
- Named pipes load when pipe egress is on. Compass defaults leave pipe off

## Still open

- [ ] Host Servo through `WebView` and delete `src/servoshell/` (#25)
- [ ] Replace the hand-written HTTP client. Keep TLS on the Rigging stream. Add HTTP/2 (#26)
- [ ] Carry POST and other methods on a live page if that check is not already recorded (#19)
- [ ] Return a WebSocket stream. Opens still fail closed
- [ ] Delete connector modules, `composed.rs`, and `TransportUrl` (#27, #13, #2)
- [ ] Delete the fork `TransportUrl` parser (#28, #12)
- [ ] Partition cookies and the HTTP cache by egress (#29)
- [ ] Close the carrier-URL and hostless-origin leak if it is still present (#20)
- [ ] SSH, SOCKS, and controller-defined chains (#14)
- [ ] Keep `develop` mergeable with a chosen upstream revision. Do not reapply patches (#7)

A transport that is off stays off. UDP off refuses QUIC and HTTP/3.

## Public API to teach

`BrowserBuilder`, `BrowserConfig`, `BrowserEvent`, and the contract types `ParsedUrl`, `Transport` only where the crate still exports them. Do not teach `UnixConnector` or `TransportUrl` as the product API once #27 lands. Until then, the load path already uses `ParsedUrl`.

## Milestones

- URL contract and policy. Parser and policy landed. Remaining leak is #20 if accessors still expose the carrier.
- Rigging is a standalone dependency. Done. Compass and Harbor already git-depend on Rigging. #17 can close.
- Servo request hook. The hook is installed. Remaining: delete `TransportUrl` (#28) and finish host cleanup.
- Rigging network stack. Rigging owns fetch, TLS, and file reads. Remaining: library HTTP client (#26), WebSockets, connector deletion (#27).
- Local egress. File, Unix, and pipe exist. Windows named-pipe product work can stay on #5 until Harbor needs it.
- Tor plugin. Arti is in process. Corsair is not on the load path.
- Hard-off transports. Unloaded transports stay unloaded. Remaining: egress-partitioned cookies and cache (#29). UDP stays fail-closed while off (#21).
- Painted page loads. Painted Compass and Harbor loads have been checked. Remaining host work is #25.
- Later egress chains. Not started.
- Servo fork sync. Pin one tested `develop` commit after each sync.

## Checks

- Compass default: `https://example.com/` paints, TCP plugin unused, egress Tor
- Harbor: `http::unix///tmp/app.sock/` paints, public URL refused
- TCP off does not fall back from a failed Tor or Unix load
- After the HTTP client change, a page that needs HTTP/2 or POST still goes through Rigging

## Contributing

See AGENTS.md. Land finished work on `main`. Do not open a pull request. Servo fork work lands on `develop`. Upstream `servo/servo` stays read-only.
