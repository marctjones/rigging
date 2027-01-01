/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::sync::Arc;

use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use futures::lock::Mutex;
use futures::SinkExt;
use futures::StreamExt;

use crate::error::NetError;
use crate::peer::Peer;

/// One WebSocket message carried on the stream the egress opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketMessage {
    Text(String),
    Binary(Vec<u8>),
    Close { code: Option<u16>, reason: String },
}

struct WebSocketInner {
    outgoing: UnboundedSender<WebSocketMessage>,
    incoming: Mutex<UnboundedReceiver<WebSocketMessage>>,
}

/// Live WebSocket on the egress stream. Handshake fields are the ones the
/// server returned. Peer facts that were not observed stay absent.
#[derive(Clone)]
pub struct WebSocket {
    pub url: String,
    pub protocol: Option<String>,
    pub headers: Vec<(String, Vec<u8>)>,
    pub peer: Peer,
    inner: Arc<WebSocketInner>,
}

impl std::fmt::Debug for WebSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSocket")
            .field("url", &self.url)
            .field("protocol", &self.protocol)
            .field("peer", &self.peer)
            .finish()
    }
}

impl WebSocket {
    /// Build a live handle from the channel pair the network pump owns.
    pub fn from_parts(
        url: String,
        protocol: Option<String>,
        headers: Vec<(String, Vec<u8>)>,
        peer: Peer,
        outgoing: UnboundedSender<WebSocketMessage>,
        incoming: UnboundedReceiver<WebSocketMessage>,
    ) -> Self {
        Self {
            url,
            protocol,
            headers,
            peer,
            inner: Arc::new(WebSocketInner {
                outgoing,
                incoming: Mutex::new(incoming),
            }),
        }
    }

    /// Create the channel pair used by [`WebSocket::from_parts`].
    pub fn channels() -> (
        UnboundedSender<WebSocketMessage>,
        UnboundedReceiver<WebSocketMessage>,
        UnboundedSender<WebSocketMessage>,
        UnboundedReceiver<WebSocketMessage>,
    ) {
        let (to_network, from_engine) = mpsc::unbounded();
        let (to_engine, from_network) = mpsc::unbounded();
        (to_network, from_engine, to_engine, from_network)
    }

    /// Send one message on the open socket.
    pub async fn send(&self, message: WebSocketMessage) -> Result<(), NetError> {
        let mut outgoing = self.inner.outgoing.clone();
        outgoing
            .send(message)
            .await
            .map_err(|_| NetError::ConnectionFailed("WebSocket is closed".into()))
    }

    /// Receive the next message. `None` means the socket closed.
    pub async fn recv(&self) -> Result<Option<WebSocketMessage>, NetError> {
        let mut incoming = self.inner.incoming.lock().await;
        Ok(incoming.next().await)
    }

    /// Ask the network pump to close the socket.
    pub async fn close(&self, code: Option<u16>, reason: String) -> Result<(), NetError> {
        self.send(WebSocketMessage::Close { code, reason }).await
    }
}
