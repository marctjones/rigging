/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::peer::Peer;

/// One request from the engine.
#[derive(Debug, Clone)]
pub struct DataRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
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

/// Placeholder until Rigging carries a live WebSocket.
#[derive(Debug)]
pub struct WebSocket;
