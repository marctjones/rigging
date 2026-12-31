/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Install Rigging as Servo's network. Servo keeps CORS, cookies, and redirects.
//! Page loads ask this network. Rigging does not install leftover Servo dialers.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use servo::net::network_hook::{self, DataRequest, DataResponse, Network, ParsedUrl, Peer};
use servo::{ExtendedUrl, ExtendedUrlParser};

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
    ) -> Pin<Box<dyn Future<Output = Result<DataResponse, String>> + Send + '_>> {
        Box::pin(async move {
            // A successful open would still need a live stream. Rigging cannot
            // return that stream, so the open stays refused.
            match self.inner.open_websocket(request_from_servo(request)).await {
                Ok(_) => Err("WebSocket stream is not available".into()),
                Err(error) => Err(error.to_string()),
            }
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
    ) -> Pin<Box<dyn Future<Output = Result<servo::net::network_hook::DirectoryListing, String>> + Send + '_>>
    {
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

fn request_from_servo(request: DataRequest) -> crate::DataRequest {
    let parsed_url = crate::ParsedUrl::parse(&request.url).unwrap_or_else(|_| crate::ParsedUrl {
        original: request.parsed_url.original.clone(),
        scheme: request.parsed_url.scheme.clone(),
        egress: None,
        username: None,
        password: None,
        host: request.parsed_url.host.clone(),
        port: request.parsed_url.port,
        path: request.parsed_url.path.clone(),
        query: request.parsed_url.query.clone(),
        fragment: request.parsed_url.fragment.clone(),
    });
    crate::DataRequest {
        url: request.url,
        parsed_url,
        method: request.method,
        headers: request.headers,
        body: request.body,
    }
}

fn parsed_from_servo(url: &ParsedUrl) -> crate::ParsedUrl {
    crate::ParsedUrl::parse(&url.original).unwrap_or_else(|_| crate::ParsedUrl {
        original: url.original.clone(),
        scheme: url.scheme.clone(),
        egress: None,
        username: None,
        password: None,
        host: url.host.clone(),
        port: url.port,
        path: url.path.clone(),
        query: url.query.clone(),
        fragment: url.fragment.clone(),
    })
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

struct ServoUrlParser;

impl ExtendedUrlParser for ServoUrlParser {
    fn parse(&self, input: &str) -> Option<ExtendedUrl> {
        crate::ParsedUrl::parse(input)
            .ok()
            .map(extended_from_parsed)
    }

    fn join(&self, base: &str, input: &str) -> Option<ExtendedUrl> {
        let base = crate::ParsedUrl::parse(base).ok()?;
        base.join(input).ok().map(extended_from_parsed)
    }
}

fn extended_from_parsed(url: crate::ParsedUrl) -> ExtendedUrl {
    ExtendedUrl {
        original: url.serialize(),
        scheme: url.scheme,
        host: url.host,
        port: url.port,
        path: url.path,
        query: url.query,
        fragment: url.fragment,
    }
}

/// Install `policy` as the process network.
///
/// Compass and Harbor defaults keep UDP and WebRTC off through that policy.
/// Leftover dial, DNS, and Tor install APIs are not called.
pub fn install_servo_network(policy: Policy) -> Result<(), TransportError> {
    servo::install_extended_url_parser(Arc::new(ServoUrlParser))
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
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

/// Resolve a hovered or typed href with the same path a click would use.
pub fn resolve_link(base: &str, href: &str) -> Result<crate::ResolvedLink, TransportError> {
    let Some(network) = INSTALLED_NETWORK.get() else {
        return Err(TransportError::ConnectionFailed(
            "Rigging network is not installed".into(),
        ));
    };
    network.resolve_link(base, href)
}
