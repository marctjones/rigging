/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! In-process Tor connector backed by Arti.
//!
//! Bootstrap and `connect` run inside Rigging. There is no Corsair daemon and
//! no localhost SOCKS hop. Each site gets its own isolation token. New identity
//! asks Arti for an isolated client and drops the previous site tokens.

use crate::types::TransportError;
use arti_client::{IsolationToken, StreamPrefs, TorClient, TorClientConfig};
use futures::future::BoxFuture;
use hyper::Uri;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::OnceCell;
use tor_rtcompat::PreferredRuntime;
use tower_service::Service;

/// Circuit facts Rigging can report for one site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorCircuit {
    /// Host the stream connected to.
    pub host: String,
    /// Isolation id assigned to this site for the current identity.
    pub isolation: u64,
}

/// Tor status the host window can show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorStatus {
    /// True after Arti has bootstrapped in this process.
    pub bootstrapped: bool,
    /// True when Arti reports it can take traffic.
    pub ready: bool,
    /// Identity generation. New identity increments this.
    pub identity: u64,
    /// Last circuit recorded for each site, in host order.
    pub circuits: Vec<TorCircuit>,
}

impl TorStatus {
    /// One line for a control socket or a status bar. Hosts stay as names.
    pub fn line(&self) -> String {
        let circuits = self
            .circuits
            .iter()
            .map(|circuit| format!("{}:{}", circuit.host.replace(' ', "_"), circuit.isolation))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "tor_bootstrapped={} tor_ready={} identity={} circuits={}",
            self.bootstrapped as u8,
            self.ready as u8,
            self.identity,
            circuits
        )
    }
}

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

struct SiteIsolation {
    token: IsolationToken,
    id: u64,
}

struct TorInner {
    boot: OnceCell<Arc<TorClient<PreferredRuntime>>>,
    client: Mutex<Option<Arc<TorClient<PreferredRuntime>>>>,
    sites: Mutex<HashMap<String, SiteIsolation>>,
    next_isolation: AtomicU64,
    identity: AtomicU64,
}

/// Tor connector that dials through an in-process Arti client.
#[derive(Clone)]
pub struct TorConnector {
    inner: Arc<TorInner>,
}

impl TorConnector {
    /// Create a Tor connector. The Arti client bootstraps on the first use.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(TorInner {
                boot: OnceCell::new(),
                client: Mutex::new(None),
                sites: Mutex::new(HashMap::new()),
                next_isolation: AtomicU64::new(1),
                identity: AtomicU64::new(0),
            }),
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
        if let Some(client) = self
            .inner
            .client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return Ok(client);
        }
        let client = self
            .inner
            .boot
            .get_or_try_init(|| async {
                let config = TorClientConfig::default();
                TorClient::create_bootstrapped(config)
                    .await
                    .map_err(|error| TransportError::ConnectionFailed(error.to_string()))
            })
            .await?
            .clone();
        *self
            .inner
            .client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(client.clone());
        Ok(client)
    }

    /// Whether Arti has already bootstrapped in this process.
    pub async fn is_available(&self) -> bool {
        self.inner.boot.get().is_some()
            || self
                .inner
                .client
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_some()
    }

    /// Isolation token for `host`. The same site reuses the token. A different
    /// site gets a new token, so the two loads do not share a circuit.
    pub fn isolation_for_host(&self, host: &str) -> u64 {
        let site = site_key(host);
        let mut sites = self
            .inner
            .sites
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = sites.get(&site) {
            return existing.id;
        }
        let id = self.inner.next_isolation.fetch_add(1, Ordering::SeqCst);
        sites.insert(
            site,
            SiteIsolation {
                token: IsolationToken::new(),
                id,
            },
        );
        id
    }

    fn token_for_host(&self, host: &str) -> IsolationToken {
        let site = site_key(host);
        let mut sites = self
            .inner
            .sites
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = sites.get(&site) {
            return existing.token;
        }
        let id = self.inner.next_isolation.fetch_add(1, Ordering::SeqCst);
        let token = IsolationToken::new();
        sites.insert(site, SiteIsolation { token, id });
        token
    }

    /// Status Rigging can show. Hop names are absent when Arti does not report them.
    pub fn status(&self) -> TorStatus {
        let client = self
            .inner
            .client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let bootstrapped = client.is_some() || self.inner.boot.get().is_some();
        let ready = client
            .as_ref()
            .map(|client| client.bootstrap_status().ready_for_traffic())
            .unwrap_or(false);
        let mut circuits: Vec<TorCircuit> = self
            .inner
            .sites
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(host, site)| TorCircuit {
                host: host.clone(),
                isolation: site.id,
            })
            .collect();
        circuits.sort_by(|left, right| left.host.cmp(&right.host));
        TorStatus {
            bootstrapped,
            ready,
            identity: self.inner.identity.load(Ordering::SeqCst),
            circuits,
        }
    }

    /// Give later streams a new isolated client and drop the site tokens.
    pub fn new_identity(&self) {
        let current = self
            .inner
            .client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(client) = current {
            *self
                .inner
                .client
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(client.isolated_client());
        }
        self.inner
            .sites
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.inner.identity.fetch_add(1, Ordering::SeqCst);
    }

    /// Connect to a host through Tor. The site isolation token is applied.
    pub async fn connect(&self, host: &str, port: u16) -> Result<TorConnection, TransportError> {
        let client = self.client().await?;
        let token = self.token_for_host(host);
        let mut prefs = StreamPrefs::new();
        prefs.set_isolation(token);
        let stream = client
            .connect_with_prefs((host, port), &prefs)
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        log::debug!("Tor connection established");
        Ok(TorConnection::new(stream))
    }
}

/// Site key used for circuit isolation. The host name is the site.
pub fn site_key(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_hosts_get_different_isolation_ids() {
        let connector = TorConnector::new();
        let first = connector.isolation_for_host("example.com");
        let again = connector.isolation_for_host("EXAMPLE.com");
        let other = connector.isolation_for_host("check.torproject.org");
        assert_eq!(first, again);
        assert_ne!(first, other);
        let status = connector.status();
        assert_eq!(status.circuits.len(), 2);
        assert_eq!(status.identity, 0);
    }

    #[test]
    fn new_identity_drops_site_tokens_and_bumps_generation() {
        let connector = TorConnector::new();
        let before = connector.isolation_for_host("example.com");
        connector.new_identity();
        let after = connector.isolation_for_host("example.com");
        assert_ne!(before, after);
        assert_eq!(connector.status().identity, 1);
        assert_eq!(connector.status().circuits.len(), 1);
    }

    #[test]
    fn site_key_keeps_onion_hosts() {
        assert_eq!(
            site_key("ExAmPle.onion."),
            "example.onion"
        );
    }
}
