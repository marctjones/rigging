//! Optional live checks against sites that exist to be fetched.
//!
//! These tests are ignored by default. The rest of the suite uses local
//! listeners, which is enough to prove connector behavior and does not depend
//! on a third-party service.
//!
//! Run one of these only when a live check is wanted:
//! `cargo test --test remote_reachability -- --ignored`
//!
//! Allowed remote targets:
//! - `https://example.com/` — IANA documentation domain (RFC 2606).
//! - `https://check.torproject.org/` — Tor Project connectivity check, Tor feature only.
//!
//! Do not point the suite at ordinary production sites.

use rigging::tcp_connector::TcpConnector;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
#[ignore = "live TCP check against the IANA example domain"]
async fn tcp_can_fetch_example_com() {
    let connector = TcpConnector::new();
    let mut connection = connector.connect("example.com", 80).await.unwrap();
    connection
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = Vec::new();
    connection.read_to_end(&mut body).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
}

#[cfg(feature = "tor")]
#[tokio::test]
#[ignore = "live Tor bootstrap and fetch of the Tor Project check page"]
async fn tor_can_reach_check_torproject_org() {
    let connector = rigging::tor_connector::TorConnector::new();
    let mut connection = connector.connect("check.torproject.org", 443).await.unwrap();
    // TLS is the caller's job. A successful Tor dial is the reachability check.
    let _ = &mut connection;
    assert!(connector.is_available().await);
}
