/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Rigging network. Servo asks for bytes. This module parses, applies policy,
//! opens the chosen egress, and performs HTTP or a file read.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::RwLock;

use tokio::sync::Mutex;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::dns_tcp;
use crate::dns_udp;
use crate::http_client::exchange_on_stream;
use crate::http_exchange::{read_http_response, request_bytes, HttpResponse};
use crate::pipe;
use crate::policy::{select_egress_with_sticky, Policy, StickyHosts};
use crate::tls::tls_connect_with_security;
use crate::types::TransportError;
use crate::udp;
use crate::websocket::open_on_stream;
use crate::{
    DataRequest, DataResponse, DirectoryEntry, DirectoryListing, FileBody, NetError, Network,
    NetworkFuture, ParsedUrl, Peer, UdpBind, UdpBindRequest, WebSocket,
};

static TCP_FETCHES: AtomicUsize = AtomicUsize::new(0);
static TOR_FETCHES: AtomicUsize = AtomicUsize::new(0);
static UNIX_FETCHES: AtomicUsize = AtomicUsize::new(0);
static PIPE_FETCHES: AtomicUsize = AtomicUsize::new(0);
static FILE_READS: AtomicUsize = AtomicUsize::new(0);
static UDP_FETCHES: AtomicUsize = AtomicUsize::new(0);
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
    UDP_FETCHES.store(0, Ordering::SeqCst);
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
        udp: UDP_FETCHES.load(Ordering::SeqCst) + UDP_BINDS.load(Ordering::SeqCst),
    }
}

fn record_egress(egress: &str) {
    let counter = match egress {
        "tcp" => &TCP_FETCHES,
        "tor" => &TOR_FETCHES,
        "unix" => &UNIX_FETCHES,
        "pipe" => &PIPE_FETCHES,
        "file" => &FILE_READS,
        "udp" => &UDP_FETCHES,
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

/// A document load that failed, kept so the window can name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadFailure {
    pub url: String,
    pub message: String,
    pub certificate: bool,
}

impl LoadFailure {
    /// One line the chrome and the error overlay can show.
    pub fn chrome_line(&self) -> String {
        if self.certificate {
            let reason = self
                .message
                .strip_prefix("ssl:")
                .map(str::trim)
                .unwrap_or(self.message.as_str());
            format!("Certificate error loading {}: {reason}", self.url)
        } else {
            format!("Load failed: {} — {}", self.url, self.message)
        }
    }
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
    /// Chrome report for each stored document URL, so Back can restore the egress used.
    committed_by_stored: RwLock<HashMap<String, CommittedLoad>>,
    last_failure: RwLock<Option<LoadFailure>>,
    /// Incremented by Stop. An in-flight fetch that started on an older epoch fails.
    load_epoch: AtomicU64,
    /// Unix sockets and pipes already used for a host and port.
    local_endpoints: RwLock<HashMap<(String, u16), PathBuf>>,
    /// Last local endpoint used for a host, so a later port can find a sibling.
    host_endpoints: RwLock<HashMap<String, (u16, PathBuf)>>,
    #[cfg(feature = "tor")]
    tor: crate::tor_connector::TorConnector,
}

impl RiggingNetwork {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy: RwLock::new(policy),
            sticky: RwLock::new(StickyHosts::default()),
            committed: RwLock::new(None),
            committed_by_stored: RwLock::new(HashMap::new()),
            last_failure: RwLock::new(None),
            load_epoch: AtomicU64::new(0),
            local_endpoints: RwLock::new(HashMap::new()),
            host_endpoints: RwLock::new(HashMap::new()),
            #[cfg(feature = "tor")]
            tor: crate::tor_connector::TorConnector::new(),
        }
    }

    /// Tor status for the host window. Absent when Tor is not compiled in.
    #[cfg(feature = "tor")]
    pub fn tor_status(&self) -> crate::tor_connector::TorStatus {
        self.tor.status()
    }

    /// Ask Arti for a new isolated client and drop the site tokens.
    #[cfg(feature = "tor")]
    pub fn tor_new_identity(&self) {
        self.tor.new_identity();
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

    /// Chrome report recorded for `stored`, if that document already loaded.
    pub fn committed_load_for(&self, stored: &str) -> Option<CommittedLoad> {
        self.committed_by_stored
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(stored)
            .cloned()
    }

    /// Make `stored` the current committed document after Back or Forward.
    pub fn restore_committed_for_stored(&self, stored: &str) {
        let Some(report) = self.committed_load_for(stored) else {
            return;
        };
        *self
            .committed
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(report);
    }

    /// Show the committed report for `stored`, or clear it when that document has none.
    pub fn show_committed_for_stored(&self, stored: &str) {
        let report = self.committed_load_for(stored);
        *self
            .committed
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = report;
    }

    /// Stop in-flight fetches. A fetch that started before this call fails.
    pub fn stop_loads(&self) {
        self.load_epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn load_epoch(&self) -> u64 {
        self.load_epoch.load(Ordering::SeqCst)
    }

    fn stopped_since(&self, epoch: u64) -> bool {
        self.load_epoch() != epoch
    }

    /// Last document load that failed, if the window has not loaded a document since.
    pub fn last_load_failure(&self) -> Option<LoadFailure> {
        self.last_failure
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn note_load_failure(&self, url: &ParsedUrl, error: &TransportError) {
        let message = error.to_string();
        let failure = LoadFailure {
            url: url.serialize(),
            certificate: matches!(error, TransportError::Certificate(_))
                || message.starts_with("ssl:"),
            message,
        };
        *self
            .last_failure
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(failure);
    }

    fn clear_load_failure(&self) {
        *self
            .last_failure
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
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
        self.committed_by_stored
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(report.stored_url.clone(), report.clone());
        *self
            .committed
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(report);
    }

    pub async fn fetch(&self, request: DataRequest) -> Result<DataResponse, TransportError> {
        let epoch = self.load_epoch();
        // Every egress receives the whole parsed URL the engine already parsed.
        let url = if request.parsed_url.scheme.is_empty() {
            ParsedUrl::parse(&request.url)?
        } else {
            request.parsed_url.clone()
        };
        if is_about_blank(&request.url, &url) {
            return Ok(about_blank_response(&request.url));
        }
        let document = is_document_fetch(&request);
        let mut request = request;
        crate::privacy_rules::filter_request(&mut request);
        let mut egress = match self.choose_egress(&url) {
            Ok(egress) => egress,
            Err(error) => {
                if document {
                    self.note_load_failure(&url, &error);
                }
                return Err(error);
            }
        };
        if self.should_upgrade_to_http3(&url, &egress) {
            egress = "udp".into();
        }
        let (response, used) = match self.fetch_on_egress(&url, &request, &egress).await {
            Ok(response) => (response, egress),
            Err(error) if self.may_retry_http3(&url, &egress) => {
                match self.fetch_udp(&url, &request).await {
                    Ok(response) => (response, "udp".into()),
                    Err(_) => {
                        if document {
                            self.note_load_failure(&url, &error);
                        }
                        return Err(error);
                    }
                }
            }
            Err(error) => {
                if document {
                    self.note_load_failure(&url, &error);
                }
                return Err(error);
            }
        };
        if self.stopped_since(epoch) {
            return Err(TransportError::ConnectionFailed("load stopped".into()));
        }
        record_egress(&used);
        log::info!("fetch used {used} {}", request.method);
        if document {
            self.clear_load_failure();
        }
        self.note_committed_load(&url, &used, document);
        let mut response = response;
        crate::privacy_rules::filter_response(&request, &mut response);
        if document {
            if let Some(page) = crate::download::offer_document_download(&url, &used, &response) {
                return Ok(page);
            }
        }
        Ok(response)
    }

    fn should_upgrade_to_http3(&self, url: &ParsedUrl, egress: &str) -> bool {
        url.egress.is_none()
            && egress == "tcp"
            && self.policy().udp
            && needs_tls(url)
            && url
                .host
                .as_deref()
                .is_some_and(|host| crate::http3::alt_svc_h3(host, port_for(url)).is_some())
    }

    fn may_retry_http3(&self, url: &ParsedUrl, egress: &str) -> bool {
        url.egress.is_none() && egress == "tcp" && self.policy().udp && needs_tls(url)
    }

    async fn fetch_on_egress(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
        egress: &str,
    ) -> Result<DataResponse, TransportError> {
        match egress {
            "file" => self.read_file(url).await,
            "unix" => self.fetch_unix(url, request).await,
            "pipe" => self.fetch_pipe(url, request).await,
            "tcp" => self.fetch_tcp(url, request).await,
            "tor" => self.fetch_tor(url, request).await,
            "udp" => self.fetch_udp(url, request).await,
            other => Err(TransportError::NotAvailable(other.to_string())),
        }
    }

    async fn fetch_udp(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<DataResponse, TransportError> {
        if !self.policy().udp {
            return Err(TransportError::ConnectionFailed("UDP is off".into()));
        }
        if !needs_tls(url) {
            return Err(TransportError::ConnectionFailed(
                "HTTP/3 needs HTTPS on UDP".into(),
            ));
        }
        let origin_host = url
            .host
            .as_deref()
            .ok_or_else(|| TransportError::ConnectionFailed("UDP egress needs a host".into()))?;
        let origin_port = port_for(url);
        let (host, port) = if url.egress.is_none() {
            crate::http3::alt_svc_h3(origin_host, origin_port)
                .unwrap_or_else(|| (origin_host.to_string(), origin_port))
        } else {
            (origin_host.to_string(), origin_port)
        };
        let path_and_query = path_and_query(&url.path, url.query.as_deref());
        let (response, peer) = crate::http3::fetch_https(
            &self.policy(),
            &host,
            port,
            &request.method,
            &path_and_query,
            &request.headers,
            &request.body,
        )
        .await?;
        Ok(finish(url, response, peer))
    }

    pub async fn read_file_url(&self, url: &str) -> Result<DataResponse, TransportError> {
        let parsed = ParsedUrl::parse(url)?;
        if parsed.scheme != "file" {
            return Err(TransportError::InvalidUrl(
                "file read requires a file URL".into(),
            ));
        }
        let epoch = self.load_epoch();
        let egress = self.choose_egress(&parsed)?;
        let response = match self.read_file(&parsed).await {
            Ok(response) => response,
            Err(error) => {
                self.note_load_failure(&parsed, &error);
                return Err(error);
            }
        };
        if self.stopped_since(epoch) {
            return Err(TransportError::ConnectionFailed("load stopped".into()));
        }
        self.clear_load_failure();
        self.note_committed_load(&parsed, &egress, true);
        if let Some(page) = crate::download::offer_document_download(&parsed, &egress, &response) {
            return Ok(page);
        }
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
            let (socket, http_path) = self.resolve_unix(url)?;
            let stream = tokio::net::UnixStream::connect(&socket)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let peer = unix_peer(&stream, &socket);
            let path_and_query = path_and_query(&http_path, url.query.as_deref());
            let response = self
                .speak_maybe_tls(stream, url, request, &path_and_query, url.host.is_some())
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
            let (endpoint, http_path, identity) = self.resolve_pipe(url)?;
            let path_and_query = path_and_query(&http_path, url.query.as_deref());
            let send_host = url.host.is_some();
            if pipe::is_fifo(&endpoint) {
                let _fifo_guard = FIFO_FETCH.lock().await;
                let response = if needs_tls(url) {
                    self.speak_fifo_tls(&endpoint, url, request, &path_and_query, send_host)
                        .await?
                } else {
                    self.speak_fifo(&endpoint, url, request, &path_and_query, send_host)
                        .await?
                };
                return Ok(finish(url, response, pipe::peer_for_pipe(&identity)));
            }
            let stream = tokio::net::UnixStream::connect(&endpoint)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let response = self
                .speak_maybe_tls(stream, url, request, &path_and_query, send_host)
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
                .speak_maybe_tls(stream, url, request, &path_and_query, url.host.is_some())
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
        let response = self
            .speak_maybe_tls(stream, url, request, &path_and_query, true)
            .await?;
        crate::http3::remember_alt_svc(host, port, &response.headers);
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
            let response = self
                .speak_maybe_tls(stream, url, request, &path_and_query, true)
                .await?;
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
            use std::io::Write;
            let mut writer = std::fs::OpenOptions::new()
                .write(true)
                .open(&endpoint)
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            writer
                .write_all(&bytes)
                .and_then(|_| writer.flush())
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            drop(writer);
            let reader = std::fs::OpenOptions::new()
                .read(true)
                .open(&endpoint)
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            Ok::<_, TransportError>(reader)
        })
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))??;
        let mut reader = tokio::fs::File::from_std(response);
        read_http_response(&mut reader).await
    }

    /// HTTPS and WSS on a FIFO need a duplex stream so TLS can handshake.
    #[cfg(unix)]
    async fn speak_fifo_tls(
        &self,
        endpoint: &Path,
        url: &ParsedUrl,
        request: &DataRequest,
        path_and_query: &str,
        send_host: bool,
    ) -> Result<HttpResponse, TransportError> {
        let file = open_fifo_duplex(endpoint).await?;
        self.speak_maybe_tls(file, url, request, path_and_query, send_host)
            .await
    }

    async fn speak_maybe_tls<S>(
        &self,
        stream: S,
        url: &ParsedUrl,
        request: &DataRequest,
        path_and_query: &str,
        send_host: bool,
    ) -> Result<HttpResponse, TransportError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        if needs_tls(url) {
            let server_name = tls_server_name(url)?;
            let session = tls_connect_with_security(
                stream,
                server_name,
                true,
                self.policy().security_on(&url.scheme),
            )
            .await?;
            self.speak(
                session.stream,
                url,
                request,
                path_and_query,
                send_host,
                session.http2,
            )
            .await
        } else {
            self.speak(stream, url, request, path_and_query, send_host, false)
                .await
        }
    }

    async fn speak<S>(
        &self,
        stream: S,
        url: &ParsedUrl,
        request: &DataRequest,
        path_and_query: &str,
        send_host: bool,
        http2: bool,
    ) -> Result<HttpResponse, TransportError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let host_header = host_header_for(url, send_host);
        let scheme = if needs_tls(url) { "https" } else { "http" };
        exchange_on_stream(
            stream,
            http2,
            &request.method,
            path_and_query,
            host_header.as_deref(),
            &request.headers,
            &request.body,
            scheme,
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

    /// Open a WebSocket on the same egress the page would use.
    pub async fn open_websocket(&self, request: DataRequest) -> Result<WebSocket, TransportError> {
        let url = if request.parsed_url.scheme.is_empty() {
            ParsedUrl::parse(&request.url)?
        } else {
            request.parsed_url.clone()
        };
        let egress = self.choose_egress(&url)?;
        record_egress(&egress);
        log::info!("websocket used {egress}");
        match egress.as_str() {
            "unix" => self.websocket_unix(&url, &request).await,
            "pipe" => self.websocket_pipe(&url, &request).await,
            "tcp" => self.websocket_tcp(&url, &request).await,
            "tor" => self.websocket_tor(&url, &request).await,
            "udp" => Err(TransportError::ConnectionFailed(
                "HTTP/3 does not carry this WebSocket".into(),
            )),
            other => Err(TransportError::NotAvailable(other.to_string())),
        }
    }

    async fn websocket_tcp(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<WebSocket, TransportError> {
        let host = url
            .host
            .as_deref()
            .ok_or_else(|| TransportError::ConnectionFailed("TCP egress needs a host".into()))?;
        let port = port_for(url);
        let stream = connect_tcp(host, port, self.policy().udp).await?;
        let peer_addr = stream.peer_addr().ok();
        let mut peer = Peer {
            remote_name: Some(host.to_string()),
            port: Some(port),
            ..Peer::absent()
        };
        if let Some(addr) = peer_addr {
            peer.ip = Some(addr.ip().to_string());
        }
        self.websocket_maybe_tls(stream, url, request, true, peer, &url.path)
            .await
    }

    async fn websocket_tor(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<WebSocket, TransportError> {
        #[cfg(feature = "tor")]
        {
            let host = url.host.as_deref().ok_or_else(|| {
                TransportError::ConnectionFailed("Tor egress needs a host".into())
            })?;
            let port = port_for(url);
            let stream = self.tor.connect(host, port).await?;
            let peer = Peer {
                remote_name: Some(host.to_string()),
                ..Peer::absent()
            };
            self.websocket_maybe_tls(stream, url, request, true, peer, &url.path)
                .await
        }
        #[cfg(not(feature = "tor"))]
        {
            let _ = (url, request);
            Err(TransportError::ConnectionFailed("Tor is not loaded".into()))
        }
    }

    async fn websocket_unix(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<WebSocket, TransportError> {
        #[cfg(unix)]
        {
            let (socket, http_path) = self.resolve_unix(url)?;
            let stream = tokio::net::UnixStream::connect(&socket)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let peer = unix_peer(&stream, &socket);
            self.websocket_maybe_tls(stream, url, request, url.host.is_some(), peer, &http_path)
                .await
        }
        #[cfg(not(unix))]
        {
            let _ = (url, request);
            Err(TransportError::ConnectionFailed(
                "unix sockets are unavailable".into(),
            ))
        }
    }

    async fn websocket_pipe(
        &self,
        url: &ParsedUrl,
        request: &DataRequest,
    ) -> Result<WebSocket, TransportError> {
        #[cfg(unix)]
        {
            let (endpoint, http_path, identity) = self.resolve_pipe(url)?;
            let peer = pipe::peer_for_pipe(&identity);
            if pipe::is_fifo(&endpoint) {
                let stream = open_fifo_duplex(&endpoint).await?;
                return self
                    .websocket_maybe_tls(stream, url, request, url.host.is_some(), peer, &http_path)
                    .await;
            }
            let stream = tokio::net::UnixStream::connect(&endpoint)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            self.websocket_maybe_tls(stream, url, request, url.host.is_some(), peer, &http_path)
                .await
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ClientOptions;
            let name = pipe::pipe_name(url)?;
            let endpoint = pipe::endpoint_path(&name);
            let stream = ClientOptions::new()
                .open(endpoint.as_os_str())
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            let http_path = pipe::http_path(url, &name);
            self.websocket_maybe_tls(
                stream,
                url,
                request,
                url.host.is_some(),
                pipe::peer_for_pipe(&name),
                &http_path,
            )
            .await
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (url, request);
            Err(TransportError::ConnectionFailed(
                "named pipes are unavailable".into(),
            ))
        }
    }

    async fn websocket_maybe_tls<S>(
        &self,
        stream: S,
        url: &ParsedUrl,
        request: &DataRequest,
        send_host: bool,
        peer: Peer,
        http_path: &str,
    ) -> Result<WebSocket, TransportError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let host_header = host_header_for(url, send_host);
        let handshake = websocket_handshake_url(url, http_path);
        if needs_tls(url) {
            let server_name = tls_server_name(url)?;
            let session = tls_connect_with_security(
                stream,
                server_name,
                false,
                self.policy().security_on(&url.scheme),
            )
            .await?;
            open_on_stream(
                session.stream,
                &handshake,
                request,
                host_header.as_deref(),
                peer,
            )
            .await
        } else {
            open_on_stream(stream, &handshake, request, host_header.as_deref(), peer).await
        }
    }

    #[cfg(unix)]
    fn resolve_unix(&self, url: &ParsedUrl) -> Result<(PathBuf, String), TransportError> {
        if let Ok((socket, http_path)) = navigate_unix(&url.path) {
            self.remember_local_endpoint(url, &socket);
            return Ok((socket, http_path));
        }
        if let Some(socket) = self.recorded_local_endpoint(url, false) {
            self.remember_local_endpoint(url, &socket);
            return Ok((socket, http_path_for_local(url)));
        }
        navigate_unix(&url.path)
    }

    #[cfg(unix)]
    fn resolve_pipe(&self, url: &ParsedUrl) -> Result<(PathBuf, String, String), TransportError> {
        if let Ok((endpoint, http_path)) = pipe::navigate_pipe_path(&url.path) {
            self.remember_local_endpoint(url, &endpoint);
            let identity = endpoint.to_string_lossy().into_owned();
            return Ok((endpoint, http_path, identity));
        }
        if let Some(endpoint) = self.recorded_local_endpoint(url, true) {
            self.remember_local_endpoint(url, &endpoint);
            let identity = endpoint.to_string_lossy().into_owned();
            return Ok((endpoint, http_path_for_local(url), identity));
        }
        pipe_target(url)
    }

    fn remember_local_endpoint(&self, url: &ParsedUrl, endpoint: &Path) {
        let Some(host) = url.host.as_deref() else {
            return;
        };
        let host = host.to_ascii_lowercase();
        let port = port_for(url);
        self.local_endpoints
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert((host.clone(), port), endpoint.to_path_buf());
        self.host_endpoints
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(host, (port, endpoint.to_path_buf()));
    }

    fn recorded_local_endpoint(&self, url: &ParsedUrl, allow_fifo: bool) -> Option<PathBuf> {
        let host = url.host.as_deref()?.to_ascii_lowercase();
        let port = port_for(url);
        if let Some(path) = self
            .local_endpoints
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&(host.clone(), port))
            .cloned()
        {
            if local_endpoint_present(&path, allow_fifo) {
                return Some(path);
            }
        }
        let (recorded_port, recorded) = self
            .host_endpoints
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&host)
            .cloned()?;
        if recorded_port == port && local_endpoint_present(&recorded, allow_fifo) {
            return Some(recorded);
        }
        let base = local_endpoint_base(&recorded);
        let sibling = PathBuf::from(format!("{}.{}", base.display(), port));
        if local_endpoint_present(&sibling, allow_fifo) {
            return Some(sibling);
        }
        None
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
    url.port.unwrap_or(if needs_tls(url) { 443 } else { 80 })
}

fn needs_tls(url: &ParsedUrl) -> bool {
    url.scheme == "https" || url.scheme == "wss"
}

fn tls_server_name(url: &ParsedUrl) -> Result<&str, TransportError> {
    url.host
        .as_deref()
        .ok_or_else(|| TransportError::ConnectionFailed("TLS needs a host name on the URL".into()))
}

fn http_path_for_local(url: &ParsedUrl) -> String {
    if url.path.is_empty() {
        "/".into()
    } else {
        url.path.clone()
    }
}

fn websocket_handshake_url(url: &ParsedUrl, http_path: &str) -> String {
    let scheme = if needs_tls(url) { "wss" } else { "ws" };
    let host = url.host.as_deref().unwrap_or("localhost");
    let mut out = format!("{scheme}://{host}");
    if let Some(port) = url.port {
        out.push_str(&format!(":{port}"));
    }
    let path = if http_path.is_empty() { "/" } else { http_path };
    if path.starts_with('/') {
        out.push_str(path);
    } else {
        out.push('/');
        out.push_str(path);
    }
    if let Some(query) = &url.query {
        out.push('?');
        out.push_str(query);
    }
    out
}

fn local_endpoint_base(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some((base, suffix)) = text.rsplit_once('.') {
        if !base.is_empty() && suffix.chars().all(|ch| ch.is_ascii_digit()) {
            return PathBuf::from(base);
        }
    }
    path.to_path_buf()
}

fn local_endpoint_present(path: &Path, allow_fifo: bool) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(path)
            .map(|metadata| {
                let file_type = metadata.file_type();
                file_type.is_socket() || (allow_fifo && file_type.is_fifo())
            })
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, allow_fifo);
        false
    }
}

fn host_header_for(url: &ParsedUrl, send_host: bool) -> Option<String> {
    if !send_host {
        return None;
    }
    url.host.as_deref().map(|host| match url.port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// Two FIFO descriptors. A single read-write open would read this process's own bytes.
#[cfg(unix)]
struct FifoDuplex {
    reader: tokio::fs::File,
    writer: tokio::fs::File,
}

#[cfg(unix)]
impl AsyncRead for FifoDuplex {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.reader).poll_read(cx, buf)
    }
}

#[cfg(unix)]
impl AsyncWrite for FifoDuplex {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.writer).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.writer).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.writer).poll_shutdown(cx)
    }
}

#[cfg(unix)]
fn fifo_back_path(endpoint: &Path) -> PathBuf {
    PathBuf::from(format!("{}.back", endpoint.display()))
}

#[cfg(unix)]
async fn open_fifo_duplex(endpoint: &Path) -> Result<FifoDuplex, TransportError> {
    let endpoint = endpoint.to_path_buf();
    let (reader, writer) = tokio::task::spawn_blocking(move || {
        // One FIFO is one direction. The client writes `endpoint` and reads `endpoint.back`.
        let writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&endpoint)
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        let back = fifo_back_path(&endpoint);
        let reader = std::fs::OpenOptions::new()
            .read(true)
            .open(&back)
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        Ok::<_, TransportError>((reader, writer))
    })
    .await
    .map_err(|error| TransportError::ConnectionFailed(error.to_string()))??;
    Ok(FifoDuplex {
        reader: tokio::fs::File::from_std(reader),
        writer: tokio::fs::File::from_std(writer),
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

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_fails_a_fetch_that_started_before_stop() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::sync::Notify;
        let path = std::env::temp_dir().join("rigging-stop-fetch.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let accepted = std::sync::Arc::new(Notify::new());
        let release = std::sync::Arc::new(Notify::new());
        let accepted_server = accepted.clone();
        let release_server = release.clone();
        let first = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 1024];
                let _ = stream.read(&mut buf).await;
                if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    accepted_server.notify_one();
                    release_server.notified().await;
                }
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
        let network = std::sync::Arc::new(RiggingNetwork::new(policy));
        let url = format!("http::unix//{}/", path.display());
        let fetch_network = network.clone();
        let fetch_url = url.clone();
        let fetch = tokio::spawn(async move {
            fetch_network
                .fetch(request_for(&fetch_url, "GET", vec![], vec![]))
                .await
        });
        accepted.notified().await;
        network.stop_loads();
        release.notify_one();
        let stopped = fetch.await.unwrap();
        assert!(
            stopped
                .as_ref()
                .err()
                .is_some_and(|error| error.to_string().contains("load stopped")),
            "{stopped:?}"
        );
        assert!(network.committed_load().is_none());

        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .expect("a fetch that starts after Stop still completes");
        assert_eq!(response.status, 200);
        server.abort();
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
    async fn websocket_opens_on_the_tcp_stream() {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            use futures::StreamExt;
            if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) = ws.next().await {
                use futures::SinkExt;
                ws.send(tokio_tungstenite::tungstenite::Message::Text(text))
                    .await
                    .unwrap();
            }
        });

        let mut policy = Policy::compass();
        policy.tcp = true;
        policy.tor = false;
        let network = RiggingNetwork::new(policy);
        let url = format!("ws://127.0.0.1:{port}/echo");
        let socket = network
            .open_websocket(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        socket
            .send(crate::WebSocketMessage::Text("ping".into()))
            .await
            .unwrap();
        let reply = socket.recv().await.unwrap();
        assert_eq!(reply, Some(crate::WebSocketMessage::Text("ping".into())));
        server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn websocket_reuses_the_unix_socket_from_the_page() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = std::env::temp_dir().join("rigging-unix-ws.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut page, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 1024];
            let _ = page.read(&mut buf).await.unwrap();
            let body = b"<html>unix</html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            page.write_all(response.as_bytes()).await.unwrap();
            page.write_all(body).await.unwrap();
            drop(page);

            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            use futures::StreamExt;
            if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) = ws.next().await {
                use futures::SinkExt;
                ws.send(tokio_tungstenite::tungstenite::Message::Text(text))
                    .await
                    .unwrap();
            }
        });

        let mut policy = Policy::compass();
        policy.tcp = false;
        policy.tor = false;
        policy.unix = true;
        let network = RiggingNetwork::new(policy);
        let page = format!(
            "http::unix//web-platform.test:8000{}/index.html",
            path.display()
        );
        let response = network
            .fetch(request_for(&page, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.body, b"<html>unix</html>");

        let socket = network
            .open_websocket(request_for(
                "ws://web-platform.test:8000/echo",
                "GET",
                vec![],
                vec![],
            ))
            .await
            .unwrap();
        socket
            .send(crate::WebSocketMessage::Text("ping".into()))
            .await
            .unwrap();
        let reply = socket.recv().await.unwrap();
        assert_eq!(reply, Some(crate::WebSocketMessage::Text("ping".into())));
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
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

        let first_stored = report.stored_url.clone();
        let second = format!("http::unix//{}/other", path.display());
        network
            .fetch(request_for(&second, "GET", vec![], vec![]))
            .await
            .unwrap();
        network.restore_committed_for_stored(&first_stored);
        let restored = network.committed_load().expect("restored load");
        assert_eq!(restored.stored_url, first_stored);
        assert_eq!(restored.egress, "unix");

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

    static TLS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn install_test_crypto() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }

    fn localhost_tls_config(alpn_h2: bool) -> std::sync::Arc<rustls::ServerConfig> {
        install_test_crypto();
        let cert = include_bytes!("../tests/certs/cert.pem");
        let key = include_bytes!("../tests/certs/key.pem");
        let certs = rustls_pemfile::certs(&mut &cert[..])
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = rustls_pemfile::private_key(&mut &key[..]).unwrap().unwrap();
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let mut config = rustls::ServerConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        if alpn_h2 {
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        } else {
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
        }
        std::sync::Arc::new(config)
    }

    fn tcp_policy() -> Policy {
        let mut policy = Policy::compass();
        policy.tcp = true;
        policy.tor = false;
        policy
    }

    #[tokio::test]
    async fn https_off_refuses_the_fetch_and_does_not_use_http() {
        let mut policy = tcp_policy();
        policy.https = false;
        let network = RiggingNetwork::new(policy);
        crate::reset_egress_counts();
        let error = network
            .fetch(request_for("https://example.com/", "GET", vec![], vec![]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("https is off"), "{error}");
        assert_eq!(crate::egress_counts().tcp, 0);
        assert_eq!(crate::egress_counts().tor, 0);
    }

    #[tokio::test]
    async fn https_without_runner_flags_rejects_the_test_certificate() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_test_crypto();
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(localhost_tls_config(false));
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(mut tls) = acceptor.accept(stream).await {
                    let mut buf = [0u8; 1024];
                    let _ = tls.read(&mut buf).await;
                    let body = b"ok";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = tls.write_all(response.as_bytes()).await;
                    let _ = tls.write_all(body).await;
                }
            }
        });

        let network = RiggingNetwork::new(tcp_policy());
        let url = format!("https://127.0.0.1:{port}/");
        let error = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with("ssl:"),
            "certificate failures must keep the ssl prefix Servo reads: {error}"
        );
        assert!(
            error.to_string().to_ascii_lowercase().contains("cert")
                || error.to_string().contains("ssl")
                || error.to_string().contains("UnknownIssuer"),
            "{error}"
        );
        let failure = network
            .last_load_failure()
            .expect("failed document load is recorded");
        assert!(failure.certificate, "{failure:?}");
        assert!(
            failure.chrome_line().contains("Certificate error loading"),
            "{}",
            failure.chrome_line()
        );
        assert!(
            failure.chrome_line().contains(&url),
            "{}",
            failure.chrome_line()
        );
    }

    #[tokio::test]
    async fn https_trusts_the_runner_certificate_path() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_test_crypto();
        let ca = std::env::temp_dir().join("rigging-wpt-ca.pem");
        std::fs::write(&ca, include_bytes!("../tests/certs/ca.pem")).unwrap();
        crate::tls::set_tls_trust(crate::tls::TlsTrust {
            ignore_certificate_errors: false,
            certificate_path: Some(ca),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(localhost_tls_config(false));
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(stream).await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = tls.read(&mut buf).await;
            let body = b"<html>https</html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            tls.write_all(response.as_bytes()).await.unwrap();
            tls.write_all(body).await.unwrap();
        });

        let network = RiggingNetwork::new(tcp_policy());
        let url = format!("https://127.0.0.1:{port}/");
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"<html>https</html>");
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
    }

    #[tokio::test]
    async fn https_ignore_certificate_errors_accepts_the_test_certificate() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_test_crypto();
        crate::tls::set_tls_trust(crate::tls::TlsTrust {
            ignore_certificate_errors: true,
            certificate_path: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(localhost_tls_config(false));
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(stream).await.expect("server tls");
            let mut buf = [0u8; 1024];
            let _ = tls.read(&mut buf).await;
            let body = b"ignored";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            tls.write_all(response.as_bytes()).await.unwrap();
            tls.write_all(body).await.unwrap();
        });

        let network = RiggingNetwork::new(tcp_policy());
        let url = format!("https://127.0.0.1:{port}/");
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.body, b"ignored");
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
    }

    #[tokio::test]
    async fn http2_is_used_when_the_server_offers_it() {
        use http_body_util::Full;
        use hyper::body::Bytes;
        use hyper::service::service_fn;
        use hyper_util::rt::{TokioExecutor, TokioIo};

        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_test_crypto();
        crate::tls::set_tls_trust(crate::tls::TlsTrust {
            ignore_certificate_errors: true,
            certificate_path: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(localhost_tls_config(true));
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(stream).await.unwrap();
            let io = TokioIo::new(tls);
            let service = service_fn(|req: http::Request<hyper::body::Incoming>| async move {
                assert!(
                    req.headers().get(http::header::HOST).is_none(),
                    "HTTP/2 requests omit Host"
                );
                assert!(
                    req.uri().authority().is_some(),
                    "HTTP/2 requests send :authority from the URI"
                );
                Ok::<_, std::convert::Infallible>(http::Response::new(Full::new(Bytes::from(
                    "h2-ok",
                ))))
            });
            hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(io, service)
                .await
                .unwrap();
        });

        let network = RiggingNetwork::new(tcp_policy());
        let url = format!("https://127.0.0.1:{port}/h2");
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"h2-ok");
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn https_unix_terminates_tls_on_the_unix_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_test_crypto();
        crate::tls::set_tls_trust(crate::tls::TlsTrust {
            ignore_certificate_errors: true,
            certificate_path: None,
        });
        let path = std::env::temp_dir().join("rigging-unix-https.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(localhost_tls_config(false));
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(stream).await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = tls.read(&mut buf).await;
            let body = b"unix-https";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            tls.write_all(response.as_bytes()).await.unwrap();
            tls.write_all(body).await.unwrap();
        });

        let mut policy = Policy::compass();
        policy.tcp = false;
        policy.tor = false;
        policy.unix = true;
        let network = RiggingNetwork::new(policy);
        let url = format!("https::unix//localhost{}", path.display());
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"unix-https");
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn https_pipe_fifo_terminates_tls_on_the_fifo() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_test_crypto();
        crate::tls::set_tls_trust(crate::tls::TlsTrust {
            ignore_certificate_errors: true,
            certificate_path: None,
        });
        let path = std::env::temp_dir().join("rigging-pipe-https.fifo");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(std::env::temp_dir().join("rigging-pipe-https.fifo.back"));
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let server_path = path.clone();
        let acceptor = tokio_rustls::TlsAcceptor::from(localhost_tls_config(false));
        tokio::spawn(async move {
            let back = std::path::PathBuf::from(format!("{}.back", server_path.display()));
            let _ = std::process::Command::new("mkfifo").arg(&back).status();
            let (reader, writer) = tokio::task::spawn_blocking(move || {
                let reader = std::fs::OpenOptions::new()
                    .read(true)
                    .open(&server_path)
                    .unwrap();
                let writer = std::fs::OpenOptions::new().write(true).open(&back).unwrap();
                (reader, writer)
            })
            .await
            .unwrap();
            let stream = super::FifoDuplex {
                reader: tokio::fs::File::from_std(reader),
                writer: tokio::fs::File::from_std(writer),
            };
            let mut tls = acceptor.accept(stream).await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = tls.read(&mut buf).await;
            let body = b"pipe-https";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            tls.write_all(response.as_bytes()).await.unwrap();
            tls.write_all(body).await.unwrap();
            tls.flush().await.unwrap();
            tls.shutdown().await.unwrap();
        });

        let mut policy = Policy::compass();
        policy.tcp = false;
        policy.tor = false;
        policy.pipe = true;
        let network = RiggingNetwork::new(policy);
        let url = format!("https::pipe//localhost{}", path.display());
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"pipe-https");
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(std::env::temp_dir().join("rigging-pipe-https.fifo.back"));
    }

    fn http3_server_config() -> quinn::ServerConfig {
        install_test_crypto();
        let cert = include_bytes!("../tests/certs/cert.pem");
        let key = include_bytes!("../tests/certs/key.pem");
        let certs = rustls_pemfile::certs(&mut &cert[..])
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = rustls_pemfile::private_key(&mut &key[..]).unwrap().unwrap();
        crate::http3::quic_server_config(certs, key).unwrap()
    }

    async fn spawn_http3_page() -> (u16, tokio::task::JoinHandle<()>) {
        let endpoint =
            quinn::Endpoint::server(http3_server_config(), "127.0.0.1:0".parse().unwrap()).unwrap();
        let port = endpoint.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                tokio::spawn(async move {
                    let Ok(quic) = incoming.await else {
                        return;
                    };
                    let Ok(mut h3) =
                        h3::server::Connection::new(h3_quinn::Connection::new(quic)).await
                    else {
                        return;
                    };
                    loop {
                        match h3.accept().await {
                            Ok(Some(resolver)) => {
                                let Ok((_request, mut stream)) = resolver.resolve_request().await
                                else {
                                    break;
                                };
                                let response = http::Response::builder()
                                    .status(200)
                                    .header("content-type", "text/html")
                                    .body(())
                                    .unwrap();
                                if stream.send_response(response).await.is_err() {
                                    break;
                                }
                                let body = bytes::Bytes::from_static(
                                    b"<html><title>HTTP/3 UDP</title><body>http3-ok</body></html>",
                                );
                                if stream.send_data(body).await.is_err() {
                                    break;
                                }
                                let _ = stream.finish().await;
                            }
                            _ => break,
                        }
                    }
                });
            }
        });
        (port, handle)
    }

    #[tokio::test]
    async fn http3_fetch_is_refused_while_udp_is_off() {
        let network = RiggingNetwork::new(Policy::compass());
        let error = network
            .fetch(request_for("https::udp//127.0.0.1/", "GET", vec![], vec![]))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("udp is not loaded")
                || error.to_string().contains("UDP is off"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn http3_page_loads_over_udp_when_udp_is_on() {
        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        crate::tls::set_tls_trust(crate::tls::TlsTrust {
            ignore_certificate_errors: true,
            certificate_path: None,
        });
        let (port, server) = spawn_http3_page().await;
        let mut policy = Policy::compass();
        policy.udp = true;
        policy.tor = false;
        let network = RiggingNetwork::new(policy);
        reset_egress_counts();
        let url = format!("https::udp//127.0.0.1:{port}/");
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert!(
            String::from_utf8_lossy(&response.body).contains("http3-ok"),
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        assert_eq!(egress_counts().udp, 1);
        assert_eq!(egress_counts().tcp, 0);
        let report = network.committed_load().expect("committed load");
        assert_eq!(report.egress, "udp");
        server.abort();
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
    }

    #[tokio::test]
    async fn http3_does_not_run_on_tcp_when_udp_is_off() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TLS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        install_test_crypto();
        crate::tls::set_tls_trust(crate::tls::TlsTrust {
            ignore_certificate_errors: true,
            certificate_path: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(localhost_tls_config(false));
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(mut tls) = acceptor.accept(stream).await {
                    let mut buf = [0u8; 1024];
                    let _ = tls.read(&mut buf).await;
                    let body = b"tcp-ok";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nAlt-Svc: h3=\":{port}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = tls.write_all(response.as_bytes()).await;
                    let _ = tls.write_all(body).await;
                }
            }
        });

        let network = RiggingNetwork::new(tcp_policy());
        assert!(!network.policy().udp);
        let url = format!("https://127.0.0.1:{port}/");
        let response = network
            .fetch(request_for(&url, "GET", vec![], vec![]))
            .await
            .unwrap();
        assert_eq!(response.body, b"tcp-ok");
        crate::tls::set_tls_trust(crate::tls::TlsTrust::default());
    }
}
