/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! URL parsing for the Rigging embed host.
//!
//! Extended URLs such as `http::unix///tmp/app.sock/` and `http::tor//example.onion/`
//! are split into a Servo URL plus the transport Servo should use for the load.

use servo::{RequestTransport, ServoUrl};

use crate::{Transport, TransportUrl};

/// Parse the startup URL into the Servo URL, transport, and optional Unix socket path.
pub fn get_default_url(url: Option<&str>) -> (ServoUrl, RequestTransport, Option<String>) {
    let Some(url_str) = url else {
        return (
            ServoUrl::parse("about:blank").unwrap(),
            RequestTransport::Tcp,
            None,
        );
    };

    if url_str.contains("::") {
        if let Ok(transport_url) = TransportUrl::parse(url_str) {
            let transport = request_transport(transport_url.transport());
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

fn request_transport(transport: Transport) -> RequestTransport {
    match transport {
        Transport::Unix => RequestTransport::Unix,
        Transport::Tor => RequestTransport::Tor,
        Transport::Quic => RequestTransport::Quic,
        _ => RequestTransport::Tcp,
    }
}
