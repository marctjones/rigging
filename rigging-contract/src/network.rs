/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::future::Future;
use std::pin::Pin;

use crate::error::NetError;
use crate::parsed_url::ParsedUrl;
use crate::request::{
    DataRequest, DataResponse, DirectoryListing, FileBody, UdpBind, UdpBindRequest,
};
use crate::websocket::WebSocket;

/// Future returned by the process network.
pub type NetworkFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, NetError>> + Send + 'a>>;

/// Process network the engine calls for every data request.
pub trait Network: Send + Sync {
    fn fetch(&self, request: DataRequest) -> NetworkFuture<'_, DataResponse>;
    fn open_websocket(&self, request: DataRequest) -> NetworkFuture<'_, WebSocket>;
    fn read_file(&self, url: &ParsedUrl) -> NetworkFuture<'_, FileBody>;

    /// List a directory through the embedder. The default refuses.
    fn list_directory(&self, url: &ParsedUrl) -> NetworkFuture<'_, DirectoryListing> {
        let _ = url;
        Box::pin(async { Err(NetError::NotAvailable("directory listing is not available".into())) })
    }

    /// Bind a UDP socket through the embedder. The default refuses.
    fn bind_udp(&self, request: UdpBindRequest) -> NetworkFuture<'_, UdpBind> {
        let _ = request;
        Box::pin(async { Err(NetError::Refused("UDP is off".into())) })
    }

    fn udp_allowed(&self) -> bool;
    fn webrtc_allowed(&self) -> bool;
}
