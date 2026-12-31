//! Public extended-URL behavior.
//!
//! These tests use the crate API only. They do not open network connections.

use rigging::{ParsedUrl, Transport, TransportError, TransportUrl};

#[test]
fn ordinary_https_is_implicit_tcp() {
    let url = TransportUrl::parse("https://example.com/docs?q=1#top").unwrap();
    assert_eq!(url.transport(), Transport::Tcp);
    assert!(!url.is_explicit_transport());
    assert_eq!(url.host_str(), Some("example.com"));
    assert_eq!(url.path(), "/docs");
    assert_eq!(url.url().query(), Some("q=1"));
    assert_eq!(url.url().fragment(), Some("top"));
}

#[test]
fn explicit_tcp_keeps_host_and_port() {
    let url = TransportUrl::parse("http::tcp//127.0.0.1:8080/status").unwrap();
    assert_eq!(url.transport(), Transport::Tcp);
    assert!(url.is_explicit_transport());
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert_eq!(url.port(), Some(8080));
    assert_eq!(url.path(), "/status");
}

#[test]
fn unix_absolute_and_relative_paths() {
    let absolute = TransportUrl::parse("http::unix///tmp/app.sock/api/v1").unwrap();
    assert_eq!(absolute.transport(), Transport::Unix);
    assert_eq!(absolute.unix_socket_path(), Some("/tmp/app.sock"));
    assert_eq!(absolute.path(), "/api/v1");
    assert!(absolute.is_local());

    let relative = TransportUrl::parse("http::unix//var/run/app.sock/health").unwrap();
    assert_eq!(relative.unix_socket_path(), Some("var/run/app.sock"));
    assert_eq!(relative.path(), "/health");
}

#[test]
fn https_unix_downgrades_scheme_and_keeps_original() {
    let url = TransportUrl::parse("https::unix///tmp/app.sock/").unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.original_scheme(), "https");
}

#[test]
fn onion_and_explicit_tor_select_tor() {
    let onion = TransportUrl::parse("https://example.onion/").unwrap();
    assert_eq!(onion.transport(), Transport::Tor);
    assert!(!onion.is_explicit_transport());
    assert!(onion.requires_tor());

    let explicit = TransportUrl::parse("https::tor//example.com/").unwrap();
    assert_eq!(explicit.transport(), Transport::Tor);
    assert!(explicit.is_explicit_transport());
    assert_eq!(explicit.host_str(), Some("example.com"));
}

#[test]
fn named_pipe_is_local_and_not_tcp() {
    let url = TransportUrl::parse("http::pipe//myapp/api").unwrap();
    assert_eq!(url.transport(), Transport::NamedPipe);
    assert!(url.is_local());
    assert_ne!(url.transport(), Transport::Tcp);
}

#[test]
fn invalid_extended_urls_are_errors() {
    assert!(matches!(
        TransportUrl::parse("http::nope//example.com/"),
        Err(TransportError::InvalidTransport(_))
    ));
    assert!(matches!(
        TransportUrl::parse("http::unix/tmp/app.sock"),
        Err(TransportError::InvalidUrl(_))
    ));
    assert!(matches!(
        TransportUrl::parse(""),
        Err(TransportError::InvalidUrl(_))
    ));
}

#[test]
fn about_blank_is_accepted() {
    let url = TransportUrl::parse("about:blank").unwrap();
    assert_eq!(url.as_str(), "about:blank");
}

#[test]
fn contract_parser_keeps_unix_path_whole() {
    let url = ParsedUrl::parse("http::unix///tmp/app.sock/api/v1").unwrap();
    assert_eq!(url.egress.as_deref(), Some("unix"));
    assert_eq!(url.host, None);
    assert_eq!(url.path, "/tmp/app.sock/api/v1");
}

#[test]
fn contract_parser_omits_mapped_egress() {
    let url = ParsedUrl::parse("https://example.com/path").unwrap();
    assert_eq!(url.egress, None);
    assert_eq!(url.serialize(), "https://example.com/path");
}

#[test]
fn about_blank_serialize_stays_about_blank() {
    let url = ParsedUrl::parse("about:blank").unwrap();
    assert_eq!(url.serialize(), "about:blank");
    assert_eq!(url.serialize_standard(), "about:blank");
}

#[test]
fn chrome_display_names_the_mapped_egress() {
    let url = ParsedUrl::parse("https://example.com/").unwrap();
    assert_eq!(url.chrome_display("tor"), "https::tor//example.com/");
}
