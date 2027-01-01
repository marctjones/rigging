/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! WebSocket handshake and frames on a stream the egress already opened.

use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_tungstenite::WebSocketStream;

use crate::types::TransportError;
use crate::{DataRequest, Peer, WebSocket, WebSocketMessage};

/// Finish the WebSocket handshake on `stream` and return a live handle.
pub async fn open_on_stream<S>(
    stream: S,
    url: &str,
    request: &DataRequest,
    host_header: Option<&str>,
    peer: Peer,
) -> Result<WebSocket, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let handshake_url = handshake_url(url);
    let mut builder = http::Request::builder()
        .method("GET")
        .uri(handshake_url.as_str());
    if let Some(host) = host_header {
        builder = builder.header("Host", host);
    }
    let mut saw_host = host_header.is_some();
    let mut saw_upgrade = false;
    let mut saw_connection = false;
    let mut saw_key = false;
    let mut saw_version = false;
    for (name, value) in &request.headers {
        if name.eq_ignore_ascii_case("host") {
            if saw_host {
                continue;
            }
            saw_host = true;
        }
        if name.eq_ignore_ascii_case("upgrade") {
            saw_upgrade = true;
        }
        if name.eq_ignore_ascii_case("connection") {
            saw_connection = true;
        }
        if name.eq_ignore_ascii_case("sec-websocket-key") {
            saw_key = true;
        }
        if name.eq_ignore_ascii_case("sec-websocket-version") {
            saw_version = true;
        }
        builder = builder.header(name.as_str(), value.as_slice());
    }
    if !saw_upgrade {
        builder = builder.header("Upgrade", "websocket");
    }
    if !saw_connection {
        builder = builder.header("Connection", "Upgrade");
    }
    if !saw_key {
        builder = builder.header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        );
    }
    if !saw_version {
        builder = builder.header("Sec-WebSocket-Version", "13");
    }
    let handshake = builder
        .body(())
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let (ws_stream, response) = tokio_tungstenite::client_async(handshake, stream)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    if response.status().as_u16() != 101 {
        return Err(TransportError::ConnectionFailed(format!(
            "WebSocket handshake returned {}",
            response.status()
        )));
    }

    let mut headers = Vec::new();
    let mut protocol = None;
    for (name, value) in response.headers() {
        if name.as_str().eq_ignore_ascii_case("sec-websocket-protocol") {
            protocol = Some(String::from_utf8_lossy(value.as_bytes()).into_owned());
        }
        headers.push((name.as_str().to_string(), value.as_bytes().to_vec()));
    }

    let (to_network, from_engine, to_engine, from_network) = WebSocket::channels();
    tokio::spawn(pump(ws_stream, from_engine, to_engine));
    Ok(WebSocket::from_parts(
        url.to_string(),
        protocol,
        headers,
        peer,
        to_network,
        from_network,
    ))
}

async fn pump<S>(
    mut stream: WebSocketStream<S>,
    mut from_engine: futures::channel::mpsc::UnboundedReceiver<WebSocketMessage>,
    to_engine: futures::channel::mpsc::UnboundedSender<WebSocketMessage>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            outgoing = from_engine.next() => {
                match outgoing {
                    Some(WebSocketMessage::Text(text)) => {
                        if stream.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(WebSocketMessage::Binary(bytes)) => {
                        if stream.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(WebSocketMessage::Close { code, reason }) => {
                        let frame = close_frame(code, reason);
                        let _ = stream.send(Message::Close(frame)).await;
                        break;
                    }
                    None => {
                        let _ = stream.close(None).await;
                        break;
                    }
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if to_engine.unbounded_send(WebSocketMessage::Text(text.to_string())).is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        if to_engine.unbounded_send(WebSocketMessage::Binary(bytes.to_vec())).is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let (code, reason) = match frame {
                            Some(frame) => (Some(u16::from(frame.code)), frame.reason.to_string()),
                            None => (None, String::new()),
                        };
                        let _ = to_engine.unbounded_send(WebSocketMessage::Close { code, reason });
                        break;
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = stream.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                    Some(Err(_)) | None => {
                        let _ = to_engine.unbounded_send(WebSocketMessage::Close {
                            code: None,
                            reason: String::new(),
                        });
                        break;
                    }
                }
            }
        }
    }
}

fn close_frame(
    code: Option<u16>,
    reason: String,
) -> Option<tokio_tungstenite::tungstenite::protocol::CloseFrame> {
    code.map(|code| tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: code.into(),
        reason: reason.into(),
    })
}

fn handshake_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = url.strip_prefix("http::") {
        format!("ws::{rest}")
    } else if let Some(rest) = url.strip_prefix("https::") {
        format!("wss::{rest}")
    } else {
        url.to_string()
    }
}
