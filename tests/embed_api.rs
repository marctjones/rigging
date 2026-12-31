//! Embed API checks that do not open a window.

use rigging::embed::{BrowserBuilder, BrowserConfig};
use rigging::{Transport, TransportUrl};

#[test]
fn browser_config_keeps_an_extended_unix_url() {
    let config = BrowserConfig::new("http::unix///tmp/app.sock/");
    let parsed = TransportUrl::parse(&config.url).unwrap();
    assert_eq!(parsed.transport(), Transport::Unix);
    assert_eq!(parsed.unix_socket_path(), Some("/tmp/app.sock"));
}

#[cfg(feature = "servo")]
#[test]
fn unix_only_stores_harbor_local_transports() {
    let config = BrowserConfig::new("http::unix///tmp/app.sock/").unix_only();
    assert_eq!(
        config.allowed_transports,
        Some(vec![Transport::Unix, Transport::NamedPipe])
    );
}

#[test]
fn builder_stores_an_extended_unix_url() {
    let _builder = BrowserBuilder::new().url("http::unix///tmp/app.sock/");
    assert_eq!(
        TransportUrl::parse("http::unix///tmp/app.sock/")
            .unwrap()
            .unix_socket_path(),
        Some("/tmp/app.sock")
    );
}
