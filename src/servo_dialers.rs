/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Install Rigging connectors as Servo's TCP, Unix, and Tor dialers.
//!
//! After this runs, Servo does not open those sockets itself.

use crate::types::{Transport, TransportError};

/// Refuse every remaining Servo dial. Rigging's network hook owns page loads.
#[cfg(feature = "servo")]
pub fn refuse_servo_dials() -> Result<(), TransportError> {
    install_servo_transports(Some(&[]))
}

/// Require Rigging dialers and register the connectors this build can provide.
///
/// `allowed` is `None` when every compiled transport may dial. A transport that
/// is missing from `allowed` is installed as a dialer that refuses the connection.
#[cfg(feature = "servo")]
pub fn install_servo_transports(allowed: Option<&[Transport]>) -> Result<(), TransportError> {
    servo::net::transport_dialer::require_embedder_dials();

    if servo::net::transport_dialer::tcp_dialer().is_none() {
        let tcp_allowed = transport_allowed(allowed, Transport::Tcp) && cfg!(feature = "tcp");
        servo::net::transport_dialer::install_tcp_dialer(std::sync::Arc::new(ServoTcpDialer {
            allowed: tcp_allowed,
        }))
        .map_err(|_| TransportError::ConnectionFailed("TCP dialer already installed".into()))?;
    }

    if servo::net::transport_dialer::unix_dialer().is_none() {
        let unix_allowed = transport_allowed(allowed, Transport::Unix) && cfg!(feature = "unix");
        servo::net::transport_dialer::install_unix_dialer(std::sync::Arc::new(ServoUnixDialer {
            allowed: unix_allowed,
        }))
        .map_err(|_| TransportError::ConnectionFailed("Unix dialer already installed".into()))?;
    }

    #[cfg(feature = "tor")]
    if transport_allowed(allowed, Transport::Tor) {
        crate::tor_connector::install_servo_dialer()?;
    }

    Ok(())
}

#[cfg(feature = "servo")]
fn transport_allowed(allowed: Option<&[Transport]>, transport: Transport) -> bool {
    allowed
        .map(|list| list.contains(&transport))
        .unwrap_or(true)
}

#[cfg(feature = "servo")]
struct ServoTcpDialer {
    allowed: bool,
}

#[cfg(feature = "servo")]
impl servo::net::transport_dialer::TcpDialer for ServoTcpDialer {
    fn connect(
        &self,
        host: String,
        port: u16,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::io::Result<tokio::net::TcpStream>> + Send + '_>,
    > {
        let allowed = self.allowed;
        Box::pin(async move {
            if !allowed {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "TCP transport is disabled",
                ));
            }
            #[cfg(feature = "tcp")]
            {
                let connection = crate::tcp_connector::TcpConnector::new()
                    .connect(&host, port)
                    .await
                    .map_err(|error| std::io::Error::other(error.to_string()))?;
                Ok(connection.into_inner())
            }
            #[cfg(not(feature = "tcp"))]
            {
                let _ = (host, port);
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "TCP transport is not compiled in",
                ))
            }
        })
    }
}

#[cfg(feature = "servo")]
struct ServoUnixDialer {
    allowed: bool,
}

#[cfg(feature = "servo")]
impl servo::net::transport_dialer::UnixDialer for ServoUnixDialer {
    fn connect(
        &self,
        path: String,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::io::Result<tokio::net::UnixStream>> + Send + '_>,
    > {
        let allowed = self.allowed;
        Box::pin(async move {
            if !allowed {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Unix transport is disabled",
                ));
            }
            #[cfg(feature = "unix")]
            {
                let connection = crate::unix_connector::UnixConnector::new(&path)
                    .connect()
                    .await
                    .map_err(|error| std::io::Error::other(error.to_string()))?;
                Ok(connection.into_inner())
            }
            #[cfg(not(feature = "unix"))]
            {
                let _ = path;
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Unix transport is not compiled in",
                ))
            }
        })
    }
}
