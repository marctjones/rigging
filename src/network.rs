/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Rigging network. Servo asks for bytes. This module parses, applies policy,
//! opens the chosen egress, and performs HTTP or a file read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use tokio::sync::Mutex;

use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use crate::dns_tcp;
use crate::dns_udp;
use crate::http_exchange::{exchange, read_http_response, request_bytes, HttpResponse};
use crate::pipe;
use crate::policy::{select_egress_with_sticky, Policy, StickyHosts};
use crate::types::TransportError;
use crate::udp;
use crate::{
    DataRequest, DataResponse, DirectoryEntry, DirectoryListing, FileBody, NetError, Network,
    NetworkFuture, ParsedUrl, Peer, UdpBind, UdpBindRequest, WebSocket,
};

static TCP_FETCHES: AtomicUsize = AtomicUsize::new(0);
static TOR_FETCHES: AtomicUsize = AtomicUsize::new(0);
static UNIX_FETCHES: AtomicUsize = AtomicUsize::new(0);
static PIPE_FETCHES: AtomicUsize = AtomicUsize::new(0);
static FILE_READS: AtomicUsize = AtomicUsize::new(0);
static UDP_BINDS: AtomicUsize = AtomicUsize::new(0);
/// One named pipe carries one HTTP exchange at a time.
static FIFO_FETCH: Mutex<()> = Mutex::const_new(());

/// How many fetches each egress has completed in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EgressCounts {
    pub tcp: usize,
    pub tor: usize,
    pub unix: usize,
    pub pipe: usize,
    pub file: usize,
    pub udp: usize,
}

/// Clear the fetch counts. A live TCP switch uses this before the next load.
pub fn reset_egress_counts() {
    TCP_FETCHES.store(0, Ordering::SeqCst);
    TOR_FETCHES.store(0, Ordering::SeqCst);
    UNIX_FETCHES.store(0, Ordering::SeqCst);
    PIPE_FETCHES.store(0, Ordering::SeqCst);
    FILE_READS.store(0, Ordering::SeqCst);
    UDP_BINDS.store(0, Ordering::SeqCst);
}

/// Return the fetch counts recorded since the last reset.
pub fn egress_counts() -> EgressCounts {
    EgressCounts {
        tcp: TCP_FETCHES.load(Ordering::SeqCst),
        tor: TOR_FETCHES.load(Ordering::SeqCst),
        unix: UNIX_FETCHES.load(Ordering::SeqCst),
        pipe: PIPE_FETCHES.load(Ordering::SeqCst),
        file: FILE_READS.load(Ordering::SeqCst),
        udp: UDP_BINDS.load(Ordering::SeqCst),
    }
}

fn record_egress(egress: &str) {
    let counter = match egress {
        "tcp" => &TCP_FETCHES,
        "tor" => &TOR_FETCHES,
        "unix" => &UNIX_FETCHES,
        "pipe" => &PIPE_FETCHES,
        "file" => &FILE_READS,
        _ => return,
    };
    counter.fetch_add(1, Ordering::SeqCst);
}

/// Egress that carried one committed document load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedLoad {
    pub host: Option<String>,
    /// Stored URL spelling. Policy does not write a mapped egress here.
    pub stored_url: String,
    /// Chrome display spelling, including the egress actually used.
    pub chrome_url: String,
    pub egress: String,
}

/// Egress a click on a resolved link would use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLink {
    pub stored_url: String,
    pub chrome_url: String,
    pub egress: String,
    pub host: Option<String>,
}

/// Process network installed into Servo.
pub struct RiggingNetwork {
    policy: RwLock<Policy>,
    sticky: RwLock<StickyHosts>,
    committed: RwLock<Option<CommittedLoad>>,
    #[cfg(feature = "tor")]
    tor: crate::tor_connector::TorConnector,
}

impl RiggingNetwork {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy: RwLock::new(policy),
            sticky: RwLock::new(StickyHosts::default()),
            committed: RwLock::new(None),
            #[cfg(feature = "tor")]
            tor: crate::tor_connector::TorConnector::new(),
        }
    }

    /// Snapshot of the policy in force for the next fetch.
    pub fn policy(&self) -> Policy {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Replace the policy of a running process. The next fetch uses `policy`.
    /// Sticky host records stay in place. Turning sticky host off stops applying them.
    pub fn set_policy(&self, policy: Policy) {
        *self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }

    /// Snapshot of the first-used egress records.
    pub fn sticky_hosts(&self) -> StickyHosts {
        self.sticky
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Egress that carried the last committed document load.
    pub fn committed_load(&self) -> Option<CommittedLoad> {
        self.committed
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Resolve `href` against `base` with the same parse, join, sticky host, and
    /// policy path a click would use, and report the egress that click would use.
    pub fn resolve_link(&self, base: &str, href: &str) -> Result<ResolvedLink, TransportError> {
        let base = ParsedUrl::parse(base)?;
        let joined = base.join(href)?;
        let policy = self.policy();
        let sticky = self.sticky_hosts();
        let egress = select_egress_with_sticky(&joined, &policy, Some(&sticky))?;
        Ok(ResolvedLink {
            stored_url: joined.serialize(),
            chrome_url: joined.chrome_display(&egress),
            egress,
            host: joined.host.clone(),
        })
    }

    fn choose_egress(&self, url: &ParsedUrl) -> Result<String, TransportError> {
        let policy = self.policy();
        let sticky = self.sticky_hosts();
        select_egress_with_sticky(url, &policy, Some(&sticky))
    }

    fn note_committed_load(&self, url: &ParsedUrl, egress: &str, document: bool) {
        if !document {
            return;
        }
        if let Some(host) = url.host.as_deref() {
            self.sticky
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .record(host, egress);
        }
        let report = CommittedLoad {
            host: url.host.clone(),
            stored_url: url.serialize(),
            chrome_url: url.chrome_display(egress),
            egress: egress.to_string(),
        };
        *self
            .committed
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(report);
    }

    pub async fn fetch(&self, request: DataRequest) -> Result<DataResponse, TransportError> {
        // Every egress receives the whole parsed URL the engine already parsed.
        let url = if request.parsed_url.scheme.is_empty() {
            ParsedUrl::parse(&request.url)?
        } else {
            request.parsed_url.clone()
        };
        if is_about_blank(&request.url, &url) {
            return Ok(about_blank_response(&request.url));
        }
        let egress = self.choose_egress(&url)?;
        record_egress(&egress);
        log::info!("fetch used {egress} {}", request.method);
        let document = is_document_fetch(&request);
        let response = match egress.as_str() {
            "file" => self.read_file(&url).await,
            "unix" => self.fetch_unix(&url, &request).await,
            "pipe" => self.fetch_pipe(&url, &request).await,
            "tcp" => self.fetch_tcp(&url, &request).await,
            "tor" => self.fetch_tor(&url, &request).await,
            other => Err(TransportError::NotAvailable(other.to_string())),
        }?;
        self.note_committed_load(&url, &egress, document);
        Ok(response)
    }

    pub async fn read_file_url(&self, url: &str) -> Result<DataResponse, TransportError> {
        let parsed = ParsedUrl::parse(url)?;
        if parsed.scheme != "file" {
            return Err(TransportError::InvalidUrl(
                "file read requires a file URL".into(),
            ));
        }
        let egress = self.choose_egress(&parsed)?;
        let response = self.read_file(&parsed).await?;
        self.note_committed_load(&parsed, &egress, true);
        Ok(response)
    }

    async fn read_file(&self, url: &ParsedUrl) -> Result<DataResponse, TransportError> {
        let path = file_path(url)?;
        let metadata = tokio::fs::metadata(&path)
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        if metadata.is_dir() {
            let listing = self.list_directory_path(&path).await?;
            let body = directory_html(&listing).into_bytes();
            return Ok(DataResponse {
                url: url.serialize(),
                status: 200,
                headers: vec![
                    ("Content-Type".into(), b"text/html; charset=utf-8".to_vec()),
                    ("Content-Length".into(), body.len().to_string().into_bytes()),
                ],
                body,
                peer: Peer {
                    remote_name: Some(path.display().to_string()),
                    ..Peer::absent()
                },
            });
        }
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

    async fn list_directory_path(&self, path: &Path) -> Result<DirectoryListing, TransportError> {
        let mut reader = tokio::fs::read_dir(path)
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        let mut entries = Vec::new();
        while let Some(entry) = reader
            .next_entry()
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry
                .file_type()
                .await
                .map(|kind| kind.is_dir())
                .unwrap_or(false);
            entries.push(DirectoryEntry { name, is_dir });
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(DirectoryListing {
            path: path.display().to_string(),
            entries,
        })
    }

    pub async fn list_directory_url(&self, url: &str) -> Result<DirectoryListing, TransportError> {
        let parsed = ParsedUrl::parse(url)?;
        if parsed.scheme != "file" {
            return Err(TransportError::InvalidUrl(
                "directory listing requires a file URL".into(),
            ));
        }
        self.choose_egress(&parsed)?;
        let path = file_path(&parsed)?;
        self.list_directory_path(&path).await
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
            let peer = unix_peer(&stream, &socket);
            let path_and_query = path_and_query(&http_path, url.query.as_deref());
            let response = self
                .speak(stream, url, request, &path_and_query, url.host.is_some())
                .await?;
            Ok(finish(url, response, peer))
        }
        #[cfg(not(unix))]
        {
            let _ = (url, request);
            Err(TransportError::ConnectionFailed(
                "unix sockets are unavailable".into(),
            ))
        }
    }

    async fn fetch_pipe(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<DataResponse, TransportError> {
        #[cfg(unix)]
        {
            let (endpoint, http_path, identity) = pipe_target(url)?;
            let path_and_query = path_and_query(&http_path, url.query.as_deref());
            let send_host = url.host.is_some();
            if pipe::is_fifo(&endpoint) {
                let _fifo_guard = FIFO_FETCH.lock().await;
                let response = self
                    .speak_fifo(&endpoint, url, request, &path_and_query, send_host)
                    .await?;
                return Ok(finish(url, response, pipe::peer_for_pipe(&identity)));
            }
            let stream = tokio::net::UnixStream::connect(&endpoint)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let response = self
                .speak(stream, url, request, &path_and_query, send_host)
                .await?;
            Ok(finish(url, response, pipe::peer_for_pipe(&identity)))
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ClientOptions;
            let name = pipe::pipe_name(url)?;
            let endpoint = pipe::endpoint_path(&name);
            let http_path = pipe::http_path(url, &name);
            let path_and_query = path_and_query(&http_path, url.query.as_deref());
            let stream = ClientOptions::new()
                .open(endpoint.as_os_str())
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let response = self
                .speak(stream, url, request, &path_and_query, url.host.is_some())
                .await?;
            Ok(finish(url, response, pipe::peer_for_pipe(&name)))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (url, request);
            Err(TransportError::ConnectionFailed(
                "named pipes are unavailable".into(),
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
        let stream = connect_tcp(host, port, self.policy().udp).await?;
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

    /// A named pipe is one direction at a time. Write the request, close that
    /// half, then read the response so the client cannot read its own bytes.
    async fn speak_fifo(
        &self,
        endpoint: &Path,
        url: &ParsedUrl,
        request: &DataRequest,
        path_and_query: &str,
        send_host: bool,
    ) -> Result<HttpResponse, TransportError> {
        let host_header = if send_host {
            url.host.as_deref().map(|host| match url.port {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
        } else {
            None
        };
        let bytes = request_bytes(
            &request.method,
            path_and_query,
            host_header.as_deref(),
            &request.headers,
            &request.body,
        );
        let endpoint = endpoint.to_path_buf();
        let response = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut writer = std::fs::OpenOptions::new()
                .write(true)
                .open(&endpoint)
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            writer
                .write_all(&bytes)
                .and_then(|_| writer.flush())
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            drop(writer);
            let mut reader = std::fs::OpenOptions::new()
                .read(true)
                .open(&endpoint)
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let mut response = Vec::new();
            reader
                .read_to_end(&mut response)
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            Ok::<_, TransportError>(response)
        })
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))??;
        let mut reader = SliceReader(&response);
        read_http_response(&mut reader).await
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

    /// UDP follows policy. Compass and Harbor defaults leave it off.
    pub fn udp_allowed(&self) -> bool {
        self.policy().udp
    }

    /// WebRTC stays refused while UDP is off. Both must be on.
    pub fn webrtc_allowed(&self) -> bool {
        self.policy().webrtc && self.policy().udp
    }

    pub async fn bind_udp(&self, request: UdpBindRequest) -> Result<UdpBind, TransportError> {
        if !self.policy().udp {
            return Err(TransportError::ConnectionFailed("UDP is off".into()));
        }
        let (_socket, bound) =
            udp::bind(&self.policy(), request.host.as_deref(), request.port).await?;
        UDP_BINDS.fetch_add(1, Ordering::SeqCst);
        Ok(bound)
    }

    /// WebSockets fail closed until the Servo hook can open them through Rigging.
    pub async fn open_websocket(&self, request: DataRequest) -> Result<WebSocket, TransportError> {
        let url = ParsedUrl::parse(&request.url)?;
        self.choose_egress(&url)?;
        Err(TransportError::NotAvailable(
            "WebSocket is not available".into(),
        ))
    }
}

impl Network for RiggingNetwork {
    fn fetch(&self, request: DataRequest) -> NetworkFuture<'_, DataResponse> {
        Box::pin(async move {
            RiggingNetwork::fetch(self, request)
                .await
                .map_err(net_error)
        })
    }

    fn open_websocket(&self, request: DataRequest) -> NetworkFuture<'_, WebSocket> {
        Box::pin(async move {
            RiggingNetwork::open_websocket(self, request)
                .await
                .map_err(net_error)
        })
    }

    fn read_file(&self, url: &ParsedUrl) -> NetworkFuture<'_, FileBody> {
        let serialized = url.serialize();
        let fallback_path = url.path.clone();
        Box::pin(async move {
            let response = self.read_file_url(&serialized).await.map_err(net_error)?;
            Ok(FileBody {
                path: response.peer.remote_name.clone().unwrap_or(fallback_path),
                bytes: response.body,
                mime: response
                    .headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                    .map(|(_, value)| String::from_utf8_lossy(value).into_owned())
                    .unwrap_or_else(|| "application/octet-stream".into()),
            })
        })
    }

    fn list_directory(&self, url: &ParsedUrl) -> NetworkFuture<'_, DirectoryListing> {
        let serialized = if url.original.is_empty() {
            url.serialize()
        } else {
            url.original.clone()
        };
        Box::pin(async move {
            self.list_directory_url(&serialized)
                .await
                .map_err(net_error)
        })
    }

    fn bind_udp(&self, request: UdpBindRequest) -> NetworkFuture<'_, UdpBind> {
        Box::pin(async move {
            RiggingNetwork::bind_udp(self, request)
                .await
                .map_err(net_error)
        })
    }

    fn udp_allowed(&self) -> bool {
        RiggingNetwork::udp_allowed(self)
    }

    fn webrtc_allowed(&self) -> bool {
        RiggingNetwork::webrtc_allowed(self)
    }
}

fn net_error(error: TransportError) -> NetError {
    match error {
        TransportError::InvalidUrl(message) => NetError::InvalidUrl(message),
        TransportError::NotAvailable(message) => NetError::NotAvailable(message),
        other => NetError::ConnectionFailed(other.to_string()),
    }
}

async fn connect_tcp(
    host: &str,
    port: u16,
    udp_allowed: bool,
) -> Result<TcpStream, TransportError> {
    // Name lookup stays inside Rigging. UDP DNS runs only when UDP is on.
    let addrs = if udp_allowed {
        dns_udp::resolve(host).await?
    } else {
        dns_tcp::resolve(host).await?
    };
    let mut last_error = TransportError::ConnectionFailed("TCP connect failed".into());
    for ip in addrs {
        match TcpStream::connect((ip, port)).await {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = TransportError::ConnectionFailed(error.to_string()),
        }
    }
    Err(last_error)
}

#[cfg(unix)]
fn unix_peer(stream: &tokio::net::UnixStream, socket: &Path) -> Peer {
    let mut peer = Peer {
        remote_name: Some(socket.display().to_string()),
        ..Peer::absent()
    };
    if let Ok(addr) = stream.local_addr() {
        if let Some(path) = addr.as_pathname() {
            peer.local_name = Some(path.display().to_string());
        }
    }
    if let Ok(cred) = stream.peer_cred() {
        peer.unix_uid = Some(cred.uid());
        peer.unix_gid = Some(cred.gid());
        peer.unix_pid = cred.pid().map(|pid| pid as u32);
    }
    peer
}

fn is_document_fetch(request: &DataRequest) -> bool {
    for (name, value) in &request.headers {
        if name.eq_ignore_ascii_case("sec-fetch-dest") {
            let dest = String::from_utf8_lossy(value).to_ascii_lowercase();
            return matches!(
                dest.as_str(),
                "document" | "iframe" | "frame" | "embed" | "object"
            );
        }
    }
    if request.method.eq_ignore_ascii_case("GET") {
        for (name, value) in &request.headers {
            if name.eq_ignore_ascii_case("accept") {
                let accept = String::from_utf8_lossy(value).to_ascii_lowercase();
                if accept.contains("text/html") {
                    return true;
                }
            }
        }
        // Direct fetches in tests often omit headers. Treat those as documents.
        if request.headers.is_empty() {
            return true;
        }
    }
    false
}

fn is_about_blank(raw: &str, url: &ParsedUrl) -> bool {
    let raw = raw.trim();
    raw == "about:blank"
        || raw == "about://blank"
        || raw == "about://blank/"
        || (url.scheme == "about"
            && (url.host.as_deref() == Some("blank")
                || matches!(url.path.as_str(), "blank" | "/blank")))
}

fn about_blank_response(url: &str) -> DataResponse {
    let body = b"<!DOCTYPE html><html><head><title>Compass</title></head><body></body></html>";
    DataResponse {
        url: url.to_string(),
        status: 200,
        headers: vec![
            ("Content-Type".into(), b"text/html".to_vec()),
            ("Content-Length".into(), body.len().to_string().into_bytes()),
        ],
        body: body.to_vec(),
        peer: Peer::absent(),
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

fn directory_html(listing: &DirectoryListing) -> String {
    let mut out = String::from("<!doctype html><title>Index of ");
    out.push_str(&html_escape(&listing.path));
    out.push_str("</title><h1>Index of ");
    out.push_str(&html_escape(&listing.path));
    out.push_str("</h1><ul>");
    for entry in &listing.entries {
        out.push_str("<li>");
        out.push_str(&html_escape(&entry.name));
        if entry.is_dir {
            out.push('/');
        }
        out.push_str("</li>");
    }
    out.push_str("</ul>");
    out
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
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

struct SliceReader<'a>(&'a [u8]);

impl AsyncRead for SliceReader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let n = std::cmp::min(buf.remaining(), self.0.len());
        buf.put_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Poll::Ready(Ok(()))
    }
}

/// Resolve a pipe URL to an endpoint and the HTTP path after it.
///
/// A hosted URL keeps the test host. When the path names a FIFO or socket,
/// that endpoint wins over treating the host as the pipe name.
#[cfg(unix)]
fn pipe_target(url: &ParsedUrl) -> Result<(PathBuf, String, String), TransportError> {
    if let Ok((endpoint, http_path)) = pipe::navigate_pipe_path(&url.path) {
        let identity = endpoint.to_string_lossy().into_owned();
        return Ok((endpoint, http_path, identity));
    }
    if url.host.is_some() {
        let name = pipe::pipe_name(url)?;
        let endpoint = pipe::endpoint_path(&name);
        let http_path = pipe::http_path(url, &name);
        return Ok((endpoint, http_path, name));
    }
    pipe::navigate_pipe_path(&url.path).map(|(endpoint, http_path)| {
        let identity = endpoint.to_string_lossy().into_owned();
        (endpoint, http_path, identity)
    })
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
    use crate::policy::{select_egress, Policy};

    fn request_for(
        url: &str,
        method: &str,
        headers: Vec<(String, Vec<u8>)>,
        body: Vec<u8>,
    ) -> DataRequest {
        DataRequest {
            url: url.to_string(),
            parsed_url: ParsedUrl::parse(url).unwrap(),
            method: method.into(),
            headers,
            body,
        }
    }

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

        let listing = network
            .list_directory_url(&format!("file://{}", dir.display()))
            .await
            .unwrap();
        assert!(listing
            .entries
            .iter()
            .any(|entry| entry.name == "page.html"));
        let dir_page = network
            .read_file_url(&format!("file://{}", dir.display()))
            .await
            .unwrap();
        let html = String::from_utf8(dir_page.body).unwrap();
        assert!(html.contains("page.html"), "{html}");
        assert_eq!(dir_page.peer.ip, None);
        assert!(!network.udp_allowed());
        assert!(!network.webrtc_allowed());
        assert!(!Policy::compass().udp);
        assert!(!Policy::compass().webrtc);
        assert!(!Policy::harbor().udp);
        assert!(!Policy::harbor().webrtc);
        assert!(!RiggingNetwork::new(Policy::harbor()).udp_allowed());
        assert!(!RiggingNetwork::new(Policy::harbor()).webrtc_allowed());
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
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"<html>Harbor Unix socket</html>");
        assert_eq!(response.peer.ip, None);
        assert_eq!(response.peer.port, None);
        assert_eq!(
            response.peer.remote_name.as_deref(),
            Some(path.to_str().unwrap())
        );
        // An unbound client socket has no local pathname.
        assert_eq!(response.peer.local_name, None);
        assert!(response.peer.unix_uid.is_some());
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_fetch_sends_host_when_the_url_carries_one() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-unix-host.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let read = stream.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            assert!(
                request
                    .lines()
                    .any(|line| line.eq_ignore_ascii_case("Host: web-platform.test:8000")),
                "{request}"
            );
            assert!(
                request.starts_with("GET /js/builtins/Math.max.html "),
                "{request}"
            );
            let body = b"ok";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        });

        let mut policy = Policy::compass();
        policy.tcp = false;
        policy.tor = false;
        policy.file = false;
        policy.unix = true;
        let network = RiggingNetwork::new(policy);
        let url = format!(
            "http::unix//web-platform.test:8000{}/js/builtins/Math.max.html",
            path.display()
        );
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pipe_fetch_sends_host_when_the_url_carries_one() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-pipe-host.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let read = stream.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            assert!(
                request
                    .lines()
                    .any(|line| line.eq_ignore_ascii_case("Host: web-platform.test:8000")),
                "{request}"
            );
            assert!(
                request.starts_with("GET /js/builtins/Math.max.html "),
                "{request}"
            );
            let body = b"ok";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        });

        let mut policy = Policy::compass();
        policy.tcp = false;
        policy.tor = false;
        policy.file = false;
        policy.unix = false;
        policy.pipe = true;
        let network = RiggingNetwork::new(policy);
        let url = format!(
            "http::pipe//web-platform.test:8000{}/js/builtins/Math.max.html",
            path.display()
        );
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pipe_fetch_loads_over_a_real_fifo() {
        use std::io::{Read, Write};
        use std::os::unix::fs::FileTypeExt;
        let path = std::env::temp_dir().join("rigging-pipe-fifo");
        let _ = std::fs::remove_file(&path);
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(std::fs::metadata(&path).unwrap().file_type().is_fifo());
        let server_path = path.clone();
        let server = tokio::task::spawn_blocking(move || {
            let mut reader = std::fs::OpenOptions::new()
                .read(true)
                .open(&server_path)
                .unwrap();
            let mut request = Vec::new();
            reader.read_to_end(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request).into_owned();
            assert!(
                request
                    .lines()
                    .any(|line| line.eq_ignore_ascii_case("Host: web-platform.test:8000")),
                "{request}"
            );
            assert!(
                request.starts_with("GET /js/builtins/Math.max.html "),
                "{request}"
            );
            let mut writer = std::fs::OpenOptions::new()
                .write(true)
                .open(&server_path)
                .unwrap();
            let body = b"ok";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            writer.write_all(response.as_bytes()).unwrap();
            writer.write_all(body).unwrap();
        });

        let mut policy = Policy::compass();
        policy.tcp = false;
        policy.tor = false;
        policy.file = false;
        policy.unix = false;
        policy.pipe = true;
        let network = RiggingNetwork::new(policy);
        let url = format!(
            "http::pipe//web-platform.test:8000{}/js/builtins/Math.max.html",
            path.display()
        );
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_put_sends_the_request_body() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-unix-put.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let read = stream.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let body = b"replaced";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
            request
        });

        let network = RiggingNetwork::new(Policy::harbor());
        let url = format!("http::unix//{}/", path.display());
        let response = network
            .fetch(request_for(
                &url,
                "PUT",
                vec![("Content-Type".into(), b"text/plain".to_vec())],
                b"value=2".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"replaced");
        let seen = server.await.unwrap();
        assert!(seen.starts_with("PUT "), "{seen}");
        assert!(seen.contains("value=2"), "{seen}");
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_post_sends_the_request_body() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-unix-post.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let read = stream.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let body = b"posted";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
            request
        });

        let network = RiggingNetwork::new(Policy::harbor());
        let url = format!("http::unix//{}/", path.display());
        let response = network
            .fetch(request_for(
                &url,
                "POST",
                vec![("Content-Type".into(), b"text/plain".to_vec())],
                b"form=1".to_vec(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"posted");
        let seen = server.await.unwrap();
        assert!(seen.starts_with("POST "), "{seen}");
        assert!(seen.contains("form=1"), "{seen}");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn websocket_fails_closed() {
        let network = RiggingNetwork::new(Policy::compass());
        let error = network
            .open_websocket(request_for(
                "wss://example.com/socket",
                "GET",
                vec![],
                vec![],
            ))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("WebSocket"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pipe_fetch_loads_when_pipe_is_on_and_fails_when_off() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-pipe-test.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 1024];
            let _ = stream.read(&mut buf).await.unwrap();
            let body = b"<html>pipe</html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        });

        let url = format!("http::pipe//{}/", path.display());
        let mut on = Policy::compass();
        on.pipe = true;
        on.tor = false;
        let network = RiggingNetwork::new(on);
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"<html>pipe</html>");
        assert_eq!(response.peer.ip, None);
        assert_eq!(response.peer.port, None);
        assert_eq!(
            response.peer.remote_name.as_deref(),
            Some(path.to_str().unwrap())
        );
        server.await.unwrap();

        let off = RiggingNetwork::new(Policy::compass());
        let error = off
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("pipe is not loaded"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn udp_bind_is_refused_while_udp_is_off() {
        let network = RiggingNetwork::new(Policy::compass());
        let error = network
            .bind_udp(UdpBindRequest {
                parsed_url: ParsedUrl::parse("https://example.com/").unwrap(),
                host: Some("127.0.0.1".into()),
                port: 0,
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("UDP is off"), "{error}");
        assert!(!network.udp_allowed());
        assert!(!network.webrtc_allowed());
    }

    #[tokio::test]
    async fn harbor_fetch_refuses_https() {
        let network = RiggingNetwork::new(Policy::harbor());
        let error = network
            .fetch(request_for("https://example.com/", "GET", vec![], vec![]))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no egress") || error.to_string().contains("not loaded")
        );
    }

    #[tokio::test]
    async fn about_blank_loads_without_tcp_or_tor() {
        reset_egress_counts();
        let network = RiggingNetwork::new(Policy::compass());
        for url in ["about:blank", "about://blank"] {
            let response = network
                .fetch(request_for(url, "GET", vec![], vec![]))
                .await
                .unwrap();
            assert_eq!(response.status, 200);
            assert!(response.body.starts_with(b"<!DOCTYPE html>"));
        }
        let counts = egress_counts();
        assert_eq!(counts.tcp, 0);
        assert_eq!(counts.tor, 0);
    }

    #[test]
    fn live_policy_change_turns_tcp_off_and_on() {
        let network = RiggingNetwork::new(Policy::compass());
        assert!(!network.policy().tcp);
        let mut tcp_on = Policy::compass();
        tcp_on.tcp = true;
        network.set_policy(tcp_on);
        assert!(network.policy().tcp);
        assert!(network.policy().tor);
        assert_eq!(
            select_egress(
                &ParsedUrl::parse("https://example.com/").unwrap(),
                &network.policy()
            )
            .unwrap(),
            "tcp"
        );
        network.set_policy(Policy::compass());
        assert!(!network.policy().tcp);
        assert_eq!(
            select_egress(
                &ParsedUrl::parse("https://example.com/").unwrap(),
                &network.policy()
            )
            .unwrap(),
            "tor"
        );
        assert!(select_egress(
            &ParsedUrl::parse("https::tcp//example.com/").unwrap(),
            &network.policy()
        )
        .is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn committed_load_reports_the_egress_actually_used() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-egress-report.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let body = b"<html>ok</html>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.write_all(body).await;
            }
        });

        let mut policy = Policy::compass();
        policy.tor = false;
        let network = RiggingNetwork::new(policy);
        let url = format!("http::unix//{}/", path.display());
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        let report = network.committed_load().expect("committed load");
        assert_eq!(report.egress, "unix");
        assert_eq!(
            report.stored_url,
            ParsedUrl::parse(&url).unwrap().serialize()
        );
        assert_eq!(report.chrome_url, report.stored_url);
        assert_eq!(report.host, None);

        let image = network
            .fetch(request_for(
                &url,
                "GET",
                vec![("Sec-Fetch-Dest".into(), b"image".to_vec())],
                vec![],
            ))
            .await
            .unwrap();
        assert_eq!(image.status, 200);
        let after_image = network.committed_load().expect("document report stays");
        assert_eq!(after_image.stored_url, report.stored_url);

        let link = network.resolve_link(&url, "other").unwrap();
        assert_eq!(link.egress, "unix");
        assert!(
            link.chrome_url.starts_with("http::unix///"),
            "{}",
            link.chrome_url
        );
        server.abort();
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn file_load_reports_file_egress() {
        let dir = std::env::temp_dir().join("rigging-egress-file-report");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("page.html");
        std::fs::write(&path, b"<html>ok</html>").unwrap();
        let network = RiggingNetwork::new(Policy::compass());
        let url = format!("file://{}", path.display());
        network.read_file_url(&url).await.unwrap();
        let report = network.committed_load().expect("file report");
        assert_eq!(report.egress, "file");
        assert_eq!(
            report.chrome_url,
            ParsedUrl::parse(&url).unwrap().serialize_standard()
        );
        assert!(!report.chrome_url.contains("::"));
    }

    #[tokio::test]
    async fn resolve_link_reports_policy_egress_for_a_standard_href() {
        let network = RiggingNetwork::new(Policy::compass());
        let link = network
            .resolve_link("https://example.com/dir/page", "other")
            .unwrap();
        assert_eq!(link.stored_url, "https://example.com/dir/other");
        assert_eq!(link.egress, "tor");
        assert_eq!(link.chrome_url, "https::tor//example.com/dir/other");
    }

    #[tokio::test]
    async fn hovered_standard_href_reports_the_chrome_spelling_a_click_would_use() {
        let network = RiggingNetwork::new(Policy::compass());
        let link = network
            .resolve_link(
                "https://example.com/",
                "https://www.iana.org/help/example-domains",
            )
            .unwrap();
        assert_eq!(link.stored_url, "https://www.iana.org/help/example-domains");
        assert_eq!(link.egress, "tor");
        assert_eq!(
            link.chrome_url,
            "https::tor//www.iana.org/help/example-domains"
        );
    }

    #[tokio::test]
    async fn sticky_host_keeps_first_unix_record_from_changing_policy_map() {
        // Policy selection with a Tor-first record is covered in policy tests.
        // A Compass network with sticky host on refuses a later TCP candidate
        // for a host recorded on Tor, even after TCP is turned on, until Tor
        // is the transport that must still be loaded.
        let network = RiggingNetwork::new(Policy::compass());
        {
            let mut sticky = network
                .sticky
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            sticky.record("example.com", "tor");
        }
        let mut tcp_on = Policy::compass();
        tcp_on.tcp = true;
        network.set_policy(tcp_on);
        let link = network
            .resolve_link("https://example.com/", "https://example.com/")
            .unwrap();
        assert_eq!(link.egress, "tor");
        assert_eq!(link.chrome_url, "https::tor//example.com/");

        let mut sticky_off = Policy::compass();
        sticky_off.tcp = true;
        sticky_off.sticky_host = false;
        network.set_policy(sticky_off);
        let moved = network.resolve_link("https://example.com/", "/").unwrap();
        assert_eq!(moved.egress, "tcp");
        assert_eq!(moved.chrome_url, "https::tcp//example.com/");

        network.set_policy(Policy::compass());
        let mut tor_off = Policy::compass();
        tor_off.tor = false;
        tor_off.tcp = true;
        tor_off.sticky_host = true;
        network.set_policy(tor_off);
        let error = network
            .resolve_link("https://example.com/", "/")
            .unwrap_err();
        assert!(error.to_string().contains("tor is not loaded"), "{error}");
    }
}
