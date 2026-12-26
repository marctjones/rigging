/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! In-process Tor connector backed by Arti.
//!
//! Bootstrap and `connect` run inside Rigging. There is no Corsair daemon and
//! no localhost SOCKS hop.

use crate::types::TransportError;
use arti_client::{TorClient, TorClientConfig};
use futures::future::BoxFuture;
use hyper::Uri;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::OnceCell;
use tor_rtcompat::PreferredRuntime;
use tower_service::Service;

/// A connection through the Tor network.
pub struct TorConnection {
    stream: arti_client::DataStream,
}

impl TorConnection {
    fn new(stream: arti_client::DataStream) -> Self {
        Self { stream }
    }
}

impl AsyncRead for TorConnection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for TorConnection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

impl hyper::rt::Read for TorConnection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        let mut read_buf = tokio::io::ReadBuf::uninit(unsafe { buf.as_mut() });
        match Pin::new(&mut self.get_mut().stream).poll_read(cx, &mut read_buf) {
            Poll::Ready(Ok(())) => {
                let filled = read_buf.filled().len();
                unsafe { buf.advance(filled) };
                Poll::Ready(Ok(()))
            },
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl hyper::rt::Write for TorConnection {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, std::io::Error>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

/// Tor connector that dials through an in-process Arti client.
#[derive(Clone)]
pub struct TorConnector {
    client: Arc<OnceCell<Arc<TorClient<PreferredRuntime>>>>,
}

impl TorConnector {
    /// Create a Tor connector. The Arti client bootstraps on the first use.
    pub fn new() -> Self {
        Self {
            client: Arc::new(OnceCell::new()),
        }
    }

    /// Kept so existing callers that passed a Corsair socket path still compile.
    /// The path is unused: Tor now runs inside this process.
    pub fn with_socket<P: AsRef<std::path::Path>>(_socket_path: P) -> Self {
        Self::new()
    }

    /// Bootstrap Arti if needed.
    pub async fn bootstrap(&self) -> Result<(), TransportError> {
        self.client().await.map(|_| ())
    }

    async fn client(&self) -> Result<Arc<TorClient<PreferredRuntime>>, TransportError> {
        let client = self
            .client
            .get_or_try_init(|| async {
                let config = TorClientConfig::default();
                TorClient::create_bootstrapped(config)
                    .await
                    .map_err(|error| TransportError::ConnectionFailed(error.to_string()))
            })
            .await?;
        Ok(client.clone())
    }

    /// Whether Arti has already bootstrapped in this process.
    pub async fn is_available(&self) -> bool {
        self.client.get().is_some()
    }

    /// Connect to a host through Tor.
    pub async fn connect(&self, host: &str, port: u16) -> Result<TorConnection, TransportError> {
        let client = self.client().await?;
        let stream = client
            .connect((host, port))
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        log::debug!("Tor connection established");
        Ok(TorConnection::new(stream))
    }
}

impl Default for TorConnector {
    fn default() -> Self {
        Self::new()
    }
}

impl Service<Uri> for TorConnector {
    type Response = TorConnection;
    type Error = TransportError;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let connector = self.clone();
        Box::pin(async move {
            let host = uri
                .host()
                .ok_or_else(|| TransportError::InvalidUrl("No host in URI".to_string()))?;

            let port = uri.port_u16().unwrap_or_else(|| match uri.scheme_str() {
                Some("https") => 443,
                Some("http") => 80,
                _ => 80,
            });

            connector.connect(host, port).await
        })
    }
}

/// Register this connector's Arti client as Servo's Tor dialer.
#[cfg(feature = "servo")]
pub fn install_servo_dialer() -> Result<(), TransportError> {
    let connector = TorConnector::new();
    servo::net::tor_connector::install_tor_dialer(Arc::new(ServoArtiDialer { connector }))
        .map_err(|_| TransportError::ConnectionFailed("Tor dialer already installed".into()))
}

#[cfg(feature = "servo")]
struct ServoArtiDialer {
    connector: TorConnector,
}

#[cfg(feature = "servo")]
impl servo::net::tor_connector::TorDialer for ServoArtiDialer {
    fn bootstrap(
        &self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            self.connector
                .bootstrap()
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn connect(
        &self,
        host: String,
        port: u16,
    ) -> Pin<
        Box<
            dyn std::future::Future<
                    Output = std::io::Result<
                        Box<dyn servo::net::tor_connector::TorByteStream>,
                    >,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            let connection = self
                .connector
                .connect(&host, port)
                .await
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            Ok(Box::new(connection) as Box<dyn servo::net::tor_connector::TorByteStream>)
        })
    }
}
