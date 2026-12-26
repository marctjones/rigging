/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Rigging network. Servo asks for bytes. This module parses, applies policy,
//! opens the chosen egress, and performs HTTP or a file read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::http_exchange::{exchange, HttpResponse};
use crate::parsed_url::ParsedUrl;
use crate::peer::Peer;
use crate::policy::{select_egress, Policy};
use crate::types::TransportError;

static TCP_FETCHES: AtomicUsize = AtomicUsize::new(0);
static TOR_FETCHES: AtomicUsize = AtomicUsize::new(0);
static UNIX_FETCHES: AtomicUsize = AtomicUsize::new(0);
static FILE_READS: AtomicUsize = AtomicUsize::new(0);

/// How many fetches each egress has completed in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EgressCounts {
    pub tcp: usize,
    pub tor: usize,
    pub unix: usize,
    pub file: usize,
}

/// Return the fetch counts recorded since the last reset.
pub fn egress_counts() -> EgressCounts {
    EgressCounts {
        tcp: TCP_FETCHES.load(Ordering::SeqCst),
        tor: TOR_FETCHES.load(Ordering::SeqCst),
        unix: UNIX_FETCHES.load(Ordering::SeqCst),
        file: FILE_READS.load(Ordering::SeqCst),
    }
}

fn record_egress(egress: &str) {
    let counter = match egress {
        "tcp" => &TCP_FETCHES,
        "tor" => &TOR_FETCHES,
        "unix" => &UNIX_FETCHES,
        "file" => &FILE_READS,
        _ => return,
    };
    counter.fetch_add(1, Ordering::SeqCst);
}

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

/// Process network installed into Servo.
pub struct RiggingNetwork {
    policy: Policy,
    #[cfg(feature = "tor")]
    tor: crate::tor_connector::TorConnector,
}

impl RiggingNetwork {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            #[cfg(feature = "tor")]
            tor: crate::tor_connector::TorConnector::new(),
        }
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub async fn fetch(&self, request: DataRequest) -> Result<DataResponse, TransportError> {
        let url = ParsedUrl::parse(&request.url)?;
        let egress = select_egress(&url, &self.policy)?;
        record_egress(&egress);
        log::info!("fetch used {egress}");
        match egress.as_str() {
            "file" => self.read_file(&url).await,
            "unix" => self.fetch_unix(&url, &request).await,
            "tcp" => self.fetch_tcp(&url, &request).await,
            "tor" => self.fetch_tor(&url, &request).await,
            "pipe" => Err(TransportError::ConnectionFailed(
                "pipe egress is not available on this build".into(),
            )),
            other => Err(TransportError::NotAvailable(other.to_string())),
        }
    }

    pub async fn read_file_url(&self, url: &str) -> Result<DataResponse, TransportError> {
        let parsed = ParsedUrl::parse(url)?;
        if parsed.scheme != "file" {
            return Err(TransportError::InvalidUrl(
                "file read requires a file URL".into(),
            ));
        }
        select_egress(&parsed, &self.policy)?;
        self.read_file(&parsed).await
    }

    async fn read_file(&self, url: &ParsedUrl) -> Result<DataResponse, TransportError> {
        let path = file_path(url)?;
        let body = tokio::fs::read(&path)
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        let mime = mime_for_path(&path);
        Ok(DataResponse {
            url: url.serialize(),
            status: 200,
            headers: vec![
                ("Content-Type".into(), mime.into_bytes()),
                ("Content-Length".into(), body.len().to_string().into_bytes()),
            ],
            body,
            peer: Peer {
                remote_name: Some(path.display().to_string()),
                ..Peer::absent()
            },
        })
    }

    async fn fetch_unix(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<DataResponse, TransportError> {
        #[cfg(unix)]
        {
            let (socket, http_path) = navigate_unix(&url.path)?;
            let stream = tokio::net::UnixStream::connect(&socket)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let path_and_query = path_and_query(&http_path, url.query.as_deref());
            let response = self
                .speak(stream, url, request, &path_and_query, false)
                .await?;
            Ok(finish(
                url,
                response,
                Peer {
                    remote_name: Some(socket.display().to_string()),
                    ..Peer::absent()
                },
            ))
        }
        #[cfg(not(unix))]
        {
            let _ = (url, request);
            Err(TransportError::ConnectionFailed(
                "unix sockets are unavailable".into(),
            ))
        }
    }

    async fn fetch_tcp(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<DataResponse, TransportError> {
        let host = url
            .host
            .as_deref()
            .ok_or_else(|| TransportError::ConnectionFailed("TCP egress needs a host".into()))?;
        let port = port_for(url);
        let stream = TcpStream::connect((host, port))
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        let peer_addr = stream.peer_addr().ok();
        let path_and_query = path_and_query(&url.path, url.query.as_deref());
        let tls = url.scheme == "https" || url.scheme == "wss";
        let response = if tls {
            let tls_stream = tls_connect(stream, host).await?;
            self.speak(tls_stream, url, request, &path_and_query, true)
                .await?
        } else {
            self.speak(stream, url, request, &path_and_query, true)
                .await?
        };
        let mut peer = Peer {
            remote_name: Some(host.to_string()),
            port: Some(port),
            ..Peer::absent()
        };
        if let Some(addr) = peer_addr {
            peer.ip = Some(addr.ip().to_string());
        }
        Ok(finish(url, response, peer))
    }

    async fn fetch_tor(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<DataResponse, TransportError> {
        #[cfg(feature = "tor")]
        {
            let host = url.host.as_deref().ok_or_else(|| {
                TransportError::ConnectionFailed("Tor egress needs a host".into())
            })?;
            let port = port_for(url);
            let stream = self.tor.connect(host, port).await?;
            let path_and_query = path_and_query(&url.path, url.query.as_deref());
            let tls = url.scheme == "https" || url.scheme == "wss";
            let response = if tls {
                let tls_stream = tls_connect(stream, host).await?;
                self.speak(tls_stream, url, request, &path_and_query, true)
                    .await?
            } else {
                self.speak(stream, url, request, &path_and_query, true)
                    .await?
            };
            Ok(finish(
                url,
                response,
                Peer {
                    remote_name: Some(host.to_string()),
                    ..Peer::absent()
                },
            ))
        }
        #[cfg(not(feature = "tor"))]
        {
            let _ = (url, request);
            Err(TransportError::ConnectionFailed("Tor is not loaded".into()))
        }
    }

    async fn speak<S>(
        &self,
        stream: S,
        url: &ParsedUrl,
        request: &DataRequest,
        path_and_query: &str,
        send_host: bool,
    ) -> Result<HttpResponse, TransportError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let host_header = if send_host {
            url.host.as_deref().map(|host| match url.port {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
        } else {
            None
        };
        exchange(
            stream,
            &request.method,
            path_and_query,
            host_header.as_deref(),
            &request.headers,
            &request.body,
        )
        .await
    }
}

fn finish(url: &ParsedUrl, response: HttpResponse, peer: Peer) -> DataResponse {
    DataResponse {
        url: url.serialize(),
        status: response.status,
        headers: response.headers,
        body: response.body,
        peer,
    }
}

fn port_for(url: &ParsedUrl) -> u16 {
    url.port
        .unwrap_or(if url.scheme == "https" || url.scheme == "wss" {
            443
        } else {
            80
        })
}

fn path_and_query(path: &str, query: Option<&str>) -> String {
    let path = if path.is_empty() { "/" } else { path };
    match query {
        Some(query) => format!("{path}?{query}"),
        None => path.to_string(),
    }
}

fn file_path(url: &ParsedUrl) -> Result<PathBuf, TransportError> {
    if url.host.is_some() {
        return Err(TransportError::InvalidUrl(
            "file URL host is not a local path".into(),
        ));
    }
    Ok(PathBuf::from(&url.path))
}

fn mime_for_path(path: &Path) -> String {
    match path.extension().and_then(|ext| ext.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" => "text/javascript",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
    .to_string()
}

#[cfg(unix)]
fn navigate_unix(path: &str) -> Result<(PathBuf, String), TransportError> {
    use std::os::unix::fs::FileTypeExt;
    // A trailing slash makes metadata miss the socket and PathBuf::pop then
    // skips the socket component entirely.
    let path = path.trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };
    let mut candidate = PathBuf::from(path);
    loop {
        if let Ok(metadata) = std::fs::metadata(&candidate) {
            if metadata.file_type().is_socket() {
                let socket = candidate.to_string_lossy();
                let rest = path.strip_prefix(socket.as_ref()).unwrap_or("");
                let http_path = if rest.is_empty() { "/" } else { rest };
                return Ok((candidate, http_path.to_string()));
            }
        }
        if !candidate.pop() {
            break;
        }
    }
    Err(TransportError::ConnectionFailed(
        "unix egress found no socket on the path".into(),
    ))
}

async fn tls_connect<S>(
    stream: S,
    server_name: &str,
) -> Result<tokio_rustls::client::TlsStream<S>, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let config = rustls::ClientConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let name = rustls_pki_types::ServerName::try_from(server_name.to_string())
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    connector
        .connect(name, stream)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;

    #[tokio::test]
    async fn file_read_reports_path_and_no_ip() {
        let dir = std::env::temp_dir().join("rigging-network-file-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("page.html");
        std::fs::write(&path, b"<html>ok</html>").unwrap();
        let mut policy = Policy::compass();
        policy.tor = false;
        let network = RiggingNetwork::new(policy);
        let url = format!("file://{}", path.display());
        let response = network.read_file_url(&url).await.unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"<html>ok</html>");
        assert_eq!(response.peer.ip, None);
        assert_eq!(
            response.peer.remote_name.as_deref(),
            Some(path.to_str().unwrap())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_fetch_accepts_a_trailing_slash_on_the_socket() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-unix-slash.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 1024];
            let _ = stream.read(&mut buf).await.unwrap();
            let body = b"<html>Harbor Unix socket</html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        });

        let network = RiggingNetwork::new(Policy::harbor());
        let url = format!("http::unix//{}/", path.display());
        let response = network
            .fetch(DataRequest {
                url,
                method: "GET".into(),
                headers: vec![],
                body: vec![],
            })
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"<html>Harbor Unix socket</html>");
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn harbor_fetch_refuses_https() {
        let network = RiggingNetwork::new(Policy::harbor());
        let error = network
            .fetch(DataRequest {
                url: "https://example.com/".into(),
                method: "GET".into(),
                headers: vec![],
                body: vec![],
            })
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no egress") || error.to_string().contains("not loaded")
        );
    }
}
