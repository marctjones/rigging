/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! UDP carriage. A bind is refused while UDP is off.

use std::net::SocketAddr;

use tokio::net::UdpSocket;

use crate::policy::Policy;
use crate::types::TransportError;
use crate::UdpBind;

/// Bind a UDP socket only when policy leaves UDP on.
pub async fn bind(policy: &Policy, host: Option<&str>, port: u16) -> Result<(UdpSocket, UdpBind), TransportError> {
    if !policy.udp {
        return Err(TransportError::ConnectionFailed("UDP is off".into()));
    }
    let bind_host = host.unwrap_or("0.0.0.0");
    let socket = UdpSocket::bind((bind_host, port))
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let local = socket.local_addr().ok();
    Ok((
        socket,
        UdpBind {
            local_name: None,
            ip: local.map(|addr| addr.ip().to_string()),
            port: local.map(|addr| addr.port()),
        },
    ))
}

/// Send one datagram. UDP off refuses before any socket opens.
pub async fn send_to(
    policy: &Policy,
    socket: &UdpSocket,
    bytes: &[u8],
    dest: SocketAddr,
) -> Result<usize, TransportError> {
    if !policy.udp {
        return Err(TransportError::ConnectionFailed("UDP is off".into()));
    }
    socket
        .send_to(bytes, dest)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;

    #[tokio::test]
    async fn udp_bind_fails_closed_when_udp_is_off() {
        let policy = Policy::compass();
        assert!(!policy.udp);
        let error = bind(&policy, Some("127.0.0.1"), 0).await.unwrap_err();
        assert!(error.to_string().contains("UDP is off"));
    }

    #[tokio::test]
    async fn udp_bind_succeeds_when_udp_is_on() {
        let mut policy = Policy::compass();
        policy.udp = true;
        let (_socket, bound) = bind(&policy, Some("127.0.0.1"), 0).await.unwrap();
        assert!(bound.port.is_some());
        assert_eq!(bound.ip.as_deref(), Some("127.0.0.1"));
    }
}
