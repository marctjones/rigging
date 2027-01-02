/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Rigging - Transport layer and embedding API for Servo-based applications
//!
//! Rigging provides two main capabilities:
//!
//! 1. **Transport Layer** - Connect to servers over various protocols
//! 2. **Embedding API** - Stable interface for embedding Servo browser engine
//!
//! # Transport Layer
//!
//! Rigging extends standard URLs with transport specifications:
//!
//! - **TCP** - Standard TCP/IP connections
//! - **Unix Domain Sockets** - Local IPC on Unix systems
//! - **Named Pipes** - Local IPC on Windows
//! - **Tor** - Anonymous connections via in-process Arti
//!
//! ## Transport URL Syntax
//!
//! ```text
//! http::unix///tmp/app.sock/api/data    # Unix socket (absolute path)
//! http::unix//var/run/app.sock          # Unix socket (relative path)
//! http::tcp//localhost:8080             # Explicit TCP
//! http::tor//example.onion              # Tor network
//! ```
//!
//! ## Transport Example
//!
//! ```rust,ignore
//! use rigging::{TransportUrl, Transport};
//!
//! let url = TransportUrl::parse("http::unix///tmp/app.sock/api")?;
//! assert_eq!(url.transport(), Transport::Unix);
//! assert_eq!(url.unix_socket_path(), Some("/tmp/app.sock"));
//! ```
//!
//! # Embedding API
//!
//! Rigging provides a stable API for embedding the Servo browser engine.
//! This isolates applications from Servo's internal APIs, making upgrades easier.
//!
//! ## Embedding Example
//!
//! ```rust,ignore
//! use rigging::embed::{BrowserBuilder, BrowserConfig};
//!
//! // Simple usage
//! BrowserBuilder::new()
//!     .url("http::unix///tmp/app.sock/")
//!     .title("My App")
//!     .size(1200, 800)
//!     .run()?;
//!
//! // With full configuration
//! let config = BrowserConfig::new("http://localhost/")
//!     .with_title("My App")
//!     .with_size(1200, 800)
//!     .with_devtools(true);
//!
//! BrowserBuilder::new()
//!     .config(config)
//!     .on_event(|event| println!("Event: {:?}", event))
//!     .run()?;
//! ```
//!
//! # Feature Flags
//!
//! - `unix` - Unix Domain Socket support (default)
//! - `tcp` - TCP transport support (default)
//! - `tor` - Tor transport via in-process Arti
//! - `named-pipe` - Windows Named Pipe support
//! - `servo` - Enable embedded Servo browser engine

// Transport layer modules
pub mod dns_tcp;
pub mod dns_udp;
pub mod hosts;
pub mod http_client;
pub mod http_exchange;
pub mod http3;
pub mod network;
pub mod tls;
pub mod websocket;
pub mod parsed_url;
pub mod peer;
pub mod pipe;
pub mod policy;
pub mod privacy_rules;
pub mod transport_url;
pub mod types;
pub mod udp;

#[cfg(feature = "unix")]
pub mod unix_connector;

#[cfg(feature = "tcp")]
pub mod tcp_connector;

#[cfg(feature = "tor")]
pub mod tor_connector;
#[cfg(feature = "tor")]
pub use tor_connector::{TorCircuit, TorStatus};

#[cfg(feature = "servo")]
mod servo_network;

pub mod composed;
pub mod download;

// Embedding API module
pub mod embed;

// Servoshell embedding code (forked from servo/ports/servoshell)
#[cfg(feature = "servo")]
pub mod servoshell;

// Transport layer re-exports
pub use network::{
    egress_counts, reset_egress_counts, CommittedLoad, EgressCounts, LoadFailure, ResolvedLink,
    RiggingNetwork,
};
pub use tls::{current_tls_trust, set_tls_trust, TlsTrust};
pub use download::{clear_pending_download, pending_download, PendingDownload};
pub use policy::{select_egress, select_egress_with_sticky, Policy, StickyHosts};
pub use privacy_rules::{
    block_third_party_cookies, fingerprint_resistance, set_privacy_rules, FINGERPRINT_SCRIPT,
};
pub use rigging_contract::{
    DataRequest, DataResponse, DirectoryEntry, DirectoryListing, FileBody, NetError, Network,
    NetworkFuture, ParsedUrl, Peer, UdpBind, UdpBindRequest, WebSocket, WebSocketMessage,
};
pub use transport_url::TransportUrl;
pub use types::{Transport, TransportChain, TransportError};

#[cfg(feature = "servo")]
pub use servo_network::{
    chrome_url_for_stored, committed_load, current_policy, install_servo_network, last_load_failure,
    resolve_link, restore_committed_for_stored, set_policy, show_committed_for_stored,
    stop_active_loads,
};
#[cfg(all(feature = "servo", feature = "tor"))]
pub use servo_network::{tor_new_identity, tor_status};

#[cfg(feature = "unix")]
pub use unix_connector::UnixConnector;

// Embedding API re-exports (for convenience)
pub use embed::{BrowserBuilder, BrowserConfig, BrowserEvent, EmbedError, is_browser_available};
#[cfg(feature = "servo")]
pub use embed::{ChromeCommand, ChromeTab, ChromeView, HostChrome};
#[cfg(feature = "servo")]
pub use egui;
