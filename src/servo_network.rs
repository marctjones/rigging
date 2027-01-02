/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Install Rigging as Servo's network. Servo keeps CORS, cookies, and redirects.
//! Page loads ask this network. Rigging does not install leftover Servo dialers.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use servo::net::network_hook::{
    self, DataRequest, DataResponse, Network, ParsedUrl, Peer, WebSocket, WebSocketMessage,
};

use crate::network::RiggingNetwork;
use crate::policy::Policy;
use crate::types::TransportError;

struct ServoNetwork {
    inner: Arc<RiggingNetwork>,
}

static INSTALLED_NETWORK: OnceLock<Arc<RiggingNetwork>> = OnceLock::new();

impl Network for ServoNetwork {
    fn fetch(
        &self,
        request: DataRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DataResponse, String>> + Send + '_>> {
        Box::pin(async move {
            let response = self
                .inner
                .fetch(request_from_servo(request))
                .await
                .map_err(|error| error.to_string())?;
            Ok(response_to_servo(response))
        })
    }

    fn read_file(
        &self,
        url: String,
    ) -> Pin<Box<dyn Future<Output = Result<DataResponse, String>> + Send + '_>> {
        Box::pin(async move {
            let response = self
                .inner
                .read_file_url(&url)
                .await
                .map_err(|error| error.to_string())?;
            Ok(response_to_servo(response))
        })
    }

    fn open_websocket(
        &self,
        request: DataRequest,
    ) -> Pin<Box<dyn Future<Output = Result<WebSocket, String>> + Send + '_>> {
        Box::pin(async move {
            let socket = self
                .inner
                .open_websocket(request_from_servo(request))
                .await
                .map_err(|error| error.to_string())?;
            Ok(websocket_to_servo(socket))
        })
    }

    fn udp_allowed(&self) -> bool {
        self.inner.udp_allowed()
    }

    fn webrtc_allowed(&self) -> bool {
        self.inner.webrtc_allowed()
    }

    fn list_directory(
        &self,
        url: String,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<servo::net::network_hook::DirectoryListing, String>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            let listing = self
                .inner
                .list_directory_url(&url)
                .await
                .map_err(|error| error.to_string())?;
            Ok(servo::net::network_hook::DirectoryListing {
                path: listing.path,
                entries: listing
                    .entries
                    .into_iter()
                    .map(|entry| servo::net::network_hook::DirectoryEntry {
                        name: entry.name,
                        is_dir: entry.is_dir,
                    })
                    .collect(),
            })
        })
    }

    fn bind_udp(
        &self,
        request: servo::net::network_hook::UdpBindRequest,
    ) -> Pin<Box<dyn Future<Output = Result<servo::net::network_hook::UdpBind, String>> + Send + '_>>
    {
        Box::pin(async move {
            let bound = self
                .inner
                .bind_udp(crate::UdpBindRequest {
                    parsed_url: parsed_from_servo(&request.parsed_url),
                    host: request.host,
                    port: request.port,
                })
                .await
                .map_err(|error| error.to_string())?;
            Ok(servo::net::network_hook::UdpBind {
                local_name: bound.local_name,
                ip: bound.ip,
                port: bound.port,
            })
        })
    }
}

/// Trust the parsed URL Servo stored, including a pin, userinfo, and an absent host.
fn request_from_servo(request: DataRequest) -> crate::DataRequest {
    let parsed_url = if request.parsed_url.scheme.is_empty() {
        crate::ParsedUrl::parse(&request.url)
            .unwrap_or_else(|_| parsed_from_servo(&request.parsed_url))
    } else {
        parsed_from_servo(&request.parsed_url)
    };
    crate::DataRequest {
        url: request.url,
        parsed_url,
        method: request.method,
        headers: request.headers,
        body: request.body,
    }
}

fn parsed_from_servo(url: &ParsedUrl) -> crate::ParsedUrl {
    crate::ParsedUrl {
        original: url.original.clone(),
        scheme: url.scheme.clone(),
        egress: url.egress.clone(),
        username: url.username.clone(),
        password: url.password.clone(),
        host: url.host.clone(),
        port: url.port,
        path: url.path.clone(),
        query: url.query.clone(),
        fragment: url.fragment.clone(),
    }
}

/// Servo and Rigging each compile the contract, so the live handles are distinct types.
fn websocket_to_servo(socket: crate::WebSocket) -> WebSocket {
    use futures::StreamExt;
    let (to_network, mut from_engine, to_engine, from_network) = WebSocket::channels();
    let url = socket.url.clone();
    let protocol = socket.protocol.clone();
    let headers = socket.headers.clone();
    let peer = peer_to_servo(socket.peer.clone());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                incoming = socket.recv() => {
                    match incoming {
                        Ok(Some(message)) => {
                            if to_engine.unbounded_send(message_to_servo(message)).is_err() {
                                break;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
                outgoing = from_engine.next() => {
                    match outgoing {
                        Some(message) => {
                            if socket.send(message_from_servo(message)).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    });
    WebSocket::from_parts(url, protocol, headers, peer, to_network, from_network)
}

fn message_to_servo(message: crate::WebSocketMessage) -> WebSocketMessage {
    match message {
        crate::WebSocketMessage::Text(text) => WebSocketMessage::Text(text),
        crate::WebSocketMessage::Binary(bytes) => WebSocketMessage::Binary(bytes),
        crate::WebSocketMessage::Close { code, reason } => WebSocketMessage::Close { code, reason },
    }
}

fn message_from_servo(message: WebSocketMessage) -> crate::WebSocketMessage {
    match message {
        WebSocketMessage::Text(text) => crate::WebSocketMessage::Text(text),
        WebSocketMessage::Binary(bytes) => crate::WebSocketMessage::Binary(bytes),
        WebSocketMessage::Close { code, reason } => crate::WebSocketMessage::Close { code, reason },
    }
}

fn response_to_servo(response: crate::DataResponse) -> DataResponse {
    DataResponse {
        url: response.url,
        status: response.status,
        headers: response.headers,
        body: response.body,
        peer: peer_to_servo(response.peer),
    }
}

/// Copy the peer the egress returned. Absent fields stay absent.
fn peer_to_servo(peer: crate::Peer) -> Peer {
    Peer {
        local_name: peer.local_name,
        remote_name: peer.remote_name,
        ip: peer.ip,
        port: peer.port,
        unix_uid: peer.unix_uid,
        unix_gid: peer.unix_gid,
        unix_pid: peer.unix_pid,
    }
}

/// Install `policy` as the process network.
///
/// Compass and Harbor defaults keep UDP and WebRTC off through that policy.
/// Leftover dial, DNS, and Tor install APIs are not called.
pub fn install_servo_network(policy: Policy) -> Result<(), TransportError> {
    let inner = Arc::new(RiggingNetwork::new(policy));
    network_hook::install(Arc::new(ServoNetwork {
        inner: inner.clone(),
    }))
    .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let _ = INSTALLED_NETWORK.set(inner);
    Ok(())
}

/// Policy of the process network, if it is installed.
pub fn current_policy() -> Option<Policy> {
    INSTALLED_NETWORK.get().map(|network| network.policy())
}

/// Change the policy of a running window. The next fetch uses `policy`.
pub fn set_policy(policy: Policy) -> Result<(), TransportError> {
    let Some(network) = INSTALLED_NETWORK.get() else {
        return Err(TransportError::ConnectionFailed(
            "Rigging network is not installed".into(),
        ));
    };
    network.set_policy(policy);
    Ok(())
}

/// Egress that carried the last committed document load, if the network is installed.
pub fn committed_load() -> Option<crate::CommittedLoad> {
    INSTALLED_NETWORK
        .get()
        .and_then(|network| network.committed_load())
}

/// Tor status Rigging reports for the installed network.
#[cfg(feature = "tor")]
pub fn tor_status() -> crate::TorStatus {
    INSTALLED_NETWORK
        .get()
        .map(|network| network.tor_status())
        .unwrap_or(crate::TorStatus {
            bootstrapped: false,
            ready: false,
            identity: 0,
            circuits: Vec::new(),
        })
}

/// Give later Tor streams a new identity. Session data is cleared by the host.
#[cfg(feature = "tor")]
pub fn tor_new_identity() {
    if let Some(network) = INSTALLED_NETWORK.get() {
        network.tor_new_identity();
    }
}

/// Last document load that failed, if the process network is installed.
pub fn last_load_failure() -> Option<crate::LoadFailure> {
    INSTALLED_NETWORK
        .get()
        .and_then(|network| network.last_load_failure())
}

/// Stop in-flight document fetches. A later fetch starts on a new epoch.
pub fn stop_active_loads() {
    if let Some(network) = INSTALLED_NETWORK.get() {
        network.stop_loads();
    }
}

/// Restore the committed-load report for a stored URL after Back or Forward.
pub fn restore_committed_for_stored(stored: &str) {
    if let Some(network) = INSTALLED_NETWORK.get() {
        network.restore_committed_for_stored(stored);
    }
}

/// Show the committed-load report for the document now on screen.
pub fn show_committed_for_stored(stored: &str) {
    if let Some(network) = INSTALLED_NETWORK.get() {
        network.show_committed_for_stored(stored);
    }
}

/// Resolve a hovered or typed href with the same path a click would use.
pub fn resolve_link(base: &str, href: &str) -> Result<crate::ResolvedLink, TransportError> {
    let Some(network) = INSTALLED_NETWORK.get() else {
        return Err(TransportError::ConnectionFailed(
            "Rigging network is not installed".into(),
        ));
    };
    network.resolve_link(base, href)
}

/// Chrome display spelling for a stored page URL.
///
/// The committed-load report supplies the egress actually used. A stored
/// standard URL is not written into chrome.
pub fn chrome_url_for_stored(stored: &str) -> String {
    if stored.is_empty() {
        return String::new();
    }
    if let Some(report) = committed_load() {
        if report.stored_url == stored {
            return report.chrome_url;
        }
    }
    if let Some(network) = INSTALLED_NETWORK.get() {
        if let Some(report) = network.committed_load_for(stored) {
            return report.chrome_url;
        }
    }
    let Ok(parsed) = crate::ParsedUrl::parse(stored) else {
        return stored.to_string();
    };
    if let Some(egress) = parsed.egress.as_deref() {
        return parsed.chrome_display(egress);
    }
    parsed.serialize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_parsed_url_keeps_a_pin_when_the_spelling_does_not_reparse() {
        let stored = ParsedUrl {
            original: "https::tor//example.com/".into(),
            scheme: "https".into(),
            egress: Some("tor".into()),
            username: Some("user".into()),
            password: Some("secret".into()),
            host: Some("example.com".into()),
            port: None,
            path: "/".into(),
            query: None,
            fragment: None,
        };
        let request = DataRequest {
            url: "not a url".into(),
            parsed_url: stored,
            method: "GET".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let converted = request_from_servo(request);
        assert_eq!(converted.parsed_url.egress.as_deref(), Some("tor"));
        assert_eq!(converted.parsed_url.username.as_deref(), Some("user"));
        assert_eq!(converted.parsed_url.password.as_deref(), Some("secret"));
        assert_eq!(converted.parsed_url.host.as_deref(), Some("example.com"));
    }

    #[test]
    fn stored_standard_url_stays_unpinned() {
        let parsed = crate::ParsedUrl::parse("https://example.com/").unwrap();
        let stored = ParsedUrl {
            original: parsed.serialize(),
            scheme: parsed.scheme.clone(),
            egress: parsed.egress.clone(),
            username: parsed.username.clone(),
            password: parsed.password.clone(),
            host: parsed.host.clone(),
            port: parsed.port,
            path: parsed.path.clone(),
            query: parsed.query.clone(),
            fragment: parsed.fragment.clone(),
        };
        let converted = parsed_from_servo(&stored);
        assert_eq!(converted.serialize(), "https://example.com/");
        assert_eq!(converted.egress, None);
        assert_eq!(converted.chrome_display("tor"), "https::tor//example.com/");
    }
}
