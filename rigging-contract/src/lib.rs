/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Contract types shared by Rigging and the Servo fork.
//!
//! The fork cannot depend on the Rigging crate, because Rigging depends on the
//! fork. These types are the request boundary.

mod error;
mod network;
mod parsed_url;
mod peer;
mod request;
mod websocket;

pub use error::NetError;
pub use network::{Network, NetworkFuture};
pub use parsed_url::ParsedUrl;
pub use peer::Peer;
pub use request::{
    DataRequest, DataResponse, DirectoryEntry, DirectoryListing, FileBody, UdpBind, UdpBindRequest,
};
pub use websocket::{WebSocket, WebSocketMessage};
