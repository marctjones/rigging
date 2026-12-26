/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! URL parsing for the Rigging embed host.
//!
//! Extended URLs such as `http::unix///tmp/app.sock/` and `http::tor//example.onion/`
//! are split into a Servo URL plus the transport Servo should use for the load.
//! Transports Servo cannot dial, including named pipes, are rejected. They are
//! not rewritten onto TCP.

use servo::{RequestTransport, ServoUrl};

use crate::{Transport, TransportUrl};

fn blank_page() -> (ServoUrl, RequestTransport, Option<String>) {
    (
        ServoUrl::parse("about:blank").unwrap(),
        RequestTransport::Tcp,
        None,
    )
}

/// Parse the startup URL into the Servo URL, transport, and optional Unix socket path.
pub fn get_default_url(url: Option<&str>) -> (ServoUrl, RequestTransport, Option<String>) {
    let Some(url_str) = url else {
        return blank_page();
    };

    if url_str.contains("::") {
        if let Ok(transport_url) = TransportUrl::parse(url_str) {
            let Some(transport) = request_transport(transport_url.transport()) else {
                eprintln!(
                    "[Parser] Rejected {} URL: Servo cannot load that transport",
                    transport_url.transport()
                );
                return blank_page();
            };
            let socket_path = transport_url.unix_socket_path().map(str::to_string);
            let servo_url = ServoUrl::from_url(transport_url.url().clone());
            return (servo_url, transport, socket_path);
        }
    }

    let servo_url = ServoUrl::parse(url_str).unwrap_or_else(|error| {
        eprintln!("[Parser] Failed to parse URL: {error}");
        ServoUrl::parse("about:blank").unwrap()
    });
    let transport = if servo_url
        .host_str()
        .is_some_and(|host| host.ends_with(".onion"))
    {
        RequestTransport::Tor
    } else {
        RequestTransport::Tcp
    };
    (servo_url, transport, None)
}

fn request_transport(transport: Transport) -> Option<RequestTransport> {
    match transport {
        Transport::Tcp => Some(RequestTransport::Tcp),
        Transport::Unix => Some(RequestTransport::Unix),
        Transport::Tor => Some(RequestTransport::Tor),
        Transport::Quic => Some(RequestTransport::Quic),
        Transport::NamedPipe | Transport::Ssh => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_pipe_url_is_rejected() {
        let (url, transport, socket) = get_default_url(Some("http::pipe//myapp/api"));
        assert_eq!(url.as_str(), "about:blank");
        assert_eq!(transport, RequestTransport::Tcp);
        assert_eq!(socket, None);
        assert_ne!(url.host_str(), Some("localhost"));
    }

    #[test]
    fn ssh_url_is_rejected() {
        let (url, transport, _) = get_default_url(Some("http::ssh//example.com/path"));
        assert_eq!(url.as_str(), "about:blank");
        assert_eq!(transport, RequestTransport::Tcp);
    }

    #[test]
    fn unix_url_keeps_socket_transport() {
        let (url, transport, socket) = get_default_url(Some("http::unix///tmp/app.sock/api"));
        assert_eq!(transport, RequestTransport::Unix);
        assert_eq!(socket.as_deref(), Some("/tmp/app.sock"));
        assert_eq!(url.host_str(), Some("localhost"));
        assert_eq!(url.path(), "/api");
    }

    #[test]
    fn tcp_and_tor_urls_keep_their_transport() {
        let (_, tcp, _) = get_default_url(Some("https::tcp//example.com/path"));
        assert_eq!(tcp, RequestTransport::Tcp);

        let (onion, tor, _) = get_default_url(Some("http::tor//example.onion/"));
        assert_eq!(tor, RequestTransport::Tor);
        assert_eq!(onion.host_str(), Some("example.onion"));
    }
}
