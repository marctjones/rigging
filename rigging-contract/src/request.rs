/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::parsed_url::ParsedUrl;
use crate::peer::Peer;

/// One request from the engine. The egress receives the whole parsed URL.
#[derive(Debug, Clone)]
pub struct DataRequest {
    /// Original URL spelling.
    pub url: String,
    /// Whole parsed URL, including an absent host and the full path.
    pub parsed_url: ParsedUrl,
    pub method: String,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

impl DataRequest {
    /// Build a request from a URL spelling. Parse failure leaves parsed fields empty
    /// only when the caller already validated the URL; this constructor panics only
    /// if parse fails, so tests should use `try_from_url`.
    pub fn try_from_url(url: impl Into<String>) -> Result<Self, crate::NetError> {
        let url = url.into();
        let parsed_url = ParsedUrl::parse(&url)?;
        Ok(Self {
            url,
            parsed_url,
            method: "GET".into(),
            headers: Vec::new(),
            body: Vec::new(),
        })
    }
}

/// One response returned to the engine.
#[derive(Debug, Clone)]
pub struct DataResponse {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
    pub peer: Peer,
}

/// File bytes returned for a `file:` URL.
#[derive(Debug, Clone)]
pub struct FileBody {
    pub path: String,
    pub bytes: Vec<u8>,
    pub mime: String,
}

/// One name in a directory listing. The listing does not include file bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: String,
    pub is_dir: bool,
}

/// Directory names returned through the embedder network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryListing {
    pub path: String,
    pub entries: Vec<DirectoryEntry>,
}

/// Placeholder until Rigging carries a live WebSocket.
#[derive(Debug)]
pub struct WebSocket;

/// UDP datagram endpoint request. The embedder opens the socket.
#[derive(Debug, Clone)]
pub struct UdpBindRequest {
    pub parsed_url: ParsedUrl,
    pub host: Option<String>,
    pub port: u16,
}

/// Bound UDP endpoint identity. Missing facts stay absent.
#[derive(Debug, Clone)]
pub struct UdpBind {
    pub local_name: Option<String>,
    pub ip: Option<String>,
    pub port: Option<u16>,
}
