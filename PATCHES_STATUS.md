# Rigging Patches Status

**Last updated:** 25 Dec 2026 (America/New_York)

## Current Servo pin

The Servo fork integration branch is **`marctjones/servo` `develop` at `4b87d3a`** (Servo 0.9.0, plus the fork's older transport-layer work).

**Current Rigging does not yet build that tree.**

What this crate does today:

- `Cargo.toml` path-depends on `libservo`, `net`, and `webdriver_server` under `/home/marc/servo`
- Headed embed calls `ServoBuilder::with_connector`
- The files in `patches/` were last recorded against Servo `c0583492d60` (27 Jan 2026)

What `develop` at `4b87d3a` has:

- Embed crate named `servo`
- `ServoBuilder` with `opts`, `preferences`, `event_loop_waker`, and `protocol_registry`; no `with_connector`
- Transport URL parsing, Unix connector, and a Tor connector
- Tor via SOCKS5 over TCP to `127.0.0.1:9050` or `9150`

Rigging's product is embedded extended transports and the extended URL path specification. Patch notes must follow the integration pin above. `c0583492d60`, fork `main` from Nov 2025, and the old `transport-layer` branch are historical references, not the current engine.

Harbor must be able to deny TCP, UDP, and IP. A localhost SOCKS hop is TCP and IP. Compass TCP hard-off has the same constraint unless the product exempts that hop.

Tor in current Rigging `TorConnector` talks to Corsair over a Unix socket. Corsair is temporary until Arti can be embedded safely in Rigging.

## Historical patch set (January 2026)

The table below describes the patch files as they were recorded on 28 Jan 2026 against Servo `c0583492d60`. Those apply-and-compile claims belong to that tree. They do not describe `develop` `4b87d3a`.

| Patch | Description | January 2026 note |
|-------|-------------|-------------------|
| 0003-transport-types.patch | Transport enum and types (shared/net) | Recorded as updated |
| 0007-shared-net-lib.patch | Export transport types | Recorded as updated |
| 0006-net-cargo.patch | Add dependencies (tokio-socks, hyperlocal, aws-lc-rs) | Recorded as updated |
| 0010-connector-aws-lc-rs-fix.patch | Fix aws-lc-rs import in connector.rs | Recorded as new |
| 0005-net-lib.patch | Module exports | Recorded as updated |
| 0001-transport-url.patch | TransportUrl parsing | Recorded as updated |
| 0002-unix-connector.patch | Unix socket connector | Recorded as updated |
| 0008-tor-connector.patch | Tor connector | Recorded as updated |
| 0009-connector-injection.patch | `ServoBuilder::with_connector` | Recorded as updated |
| 0004-http-loader.patch | HTTP dispatch modifications | Optional / deferred |

January 2026 application notes targeted upstream-style Servo `main` at `c0583492d60`:

```bash
git clone https://github.com/servo/servo.git
cd servo
git checkout c0583492d60
cd /path/to/rigging
./apply-patches.sh /path/to/servo
```

`apply-patches.sh` and `regenerate-patches.sh` still operate on a local Servo checkout. They do not pin `develop` `4b87d3a`.

## What still has to happen

1. Move Rigging onto `develop` `4b87d3a` (or a later `develop` SHA) and make the crate compile.
2. Replace `libservo` path deps with the `servo` crate name that tree uses.
3. Host extended transports without relying on `with_connector` unless that hook is added on `develop`.
4. Enforce Harbor deny of TCP, UDP, and IP, and Compass per-transport hard off.
5. Choose one Tor hop that respects those policies. Keep Corsair only until Arti can be embedded safely.

See [DESIGN.md](./DESIGN.md) and [IMPLEMENTATION_PLAN.md](./IMPLEMENTATION_PLAN.md).

## References

- **Current integration branch:** `marctjones/servo` `develop` at `4b87d3a`
- **Rigging builds that tree today:** no
- **Historical patch target:** `c0583492d60` (27 Jan 2026)
- **Previous historical target:** `97a670eb69f` (30 Nov 2025)
- **GitHub issue (historical):** #48
