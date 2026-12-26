/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use futures::future::BoxFuture;

use crate::error::NetError;
use crate::parsed_url::ParsedUrl;
use crate::request::{DataRequest, DataResponse, FileBody, WebSocket};

/// Process network the engine calls for every data request.
pub trait Network: Send + Sync {
    fn fetch(&self, request: DataRequest) -> BoxFuture<'_, Result<DataResponse, NetError>>;
    fn open_websocket(&self, request: DataRequest) -> BoxFuture<'_, Result<WebSocket, NetError>>;
    fn read_file(&self, url: &ParsedUrl) -> BoxFuture<'_, Result<FileBody, NetError>>;
    fn udp_allowed(&self) -> bool;
    fn webrtc_allowed(&self) -> bool;
}
