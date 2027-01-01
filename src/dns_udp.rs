/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Name lookup over UDP. Used only when UDP is on.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::timeout;

use crate::types::TransportError;

/// Resolve `host` with DNS over UDP. IP literals are returned as-is.
pub async fn resolve(host: &str) -> Result<Vec<IpAddr>, TransportError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    if let Some(ip) = crate::hosts::lookup(host) {
        return Ok(vec![ip]);
    }
    let servers = nameservers()?;
    let mut last_error = TransportError::ConnectionFailed("no DNS server answered over UDP".into());
    for server in servers {
        match query_server(server, host).await {
            Ok(addrs) if !addrs.is_empty() => return Ok(addrs),
            Ok(_) => {
                last_error = TransportError::ConnectionFailed("UDP DNS returned no address".into());
            }
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn nameservers() -> Result<Vec<SocketAddr>, TransportError> {
    let text = std::fs::read_to_string("/etc/resolv.conf").map_err(|error| {
        TransportError::ConnectionFailed(format!("could not read resolver config: {error}"))
    })?;
    let mut servers = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("nameserver") else {
            continue;
        };
        let addr = rest.trim();
        if let Ok(ip) = addr.parse::<IpAddr>() {
            servers.push(SocketAddr::new(ip, 53));
        }
    }
    if servers.is_empty() {
        return Err(TransportError::ConnectionFailed(
            "resolver config lists no nameserver".into(),
        ));
    }
    Ok(servers)
}

async fn query_server(server: SocketAddr, host: &str) -> Result<Vec<IpAddr>, TransportError> {
    let socket = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let query = build_query(host)?;
    socket
        .send_to(&query, server)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let mut buf = [0u8; 512];
    let (len, _) = timeout(Duration::from_secs(3), socket.recv_from(&mut buf))
        .await
        .map_err(|_| TransportError::ConnectionFailed("UDP DNS timed out".into()))?
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    parse_a_aaaa(&buf[..len])
}

fn build_query(host: &str) -> Result<Vec<u8>, TransportError> {
    let mut out = Vec::new();
    out.extend_from_slice(&0x1234u16.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(TransportError::ConnectionFailed(
                "DNS name is invalid".into(),
            ));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&1u16.to_be_bytes()); // A
    out.extend_from_slice(&1u16.to_be_bytes()); // IN
    Ok(out)
}

fn parse_a_aaaa(packet: &[u8]) -> Result<Vec<IpAddr>, TransportError> {
    if packet.len() < 12 {
        return Err(TransportError::ConnectionFailed(
            "UDP DNS response is truncated".into(),
        ));
    }
    let answers = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let mut offset = 12;
    skip_name(packet, &mut offset)?;
    offset = offset.saturating_add(4);
    let mut addrs = Vec::new();
    for _ in 0..answers {
        skip_name(packet, &mut offset)?;
        if offset + 10 > packet.len() {
            break;
        }
        let rtype = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let rdlen = u16::from_be_bytes([packet[offset + 8], packet[offset + 9]]) as usize;
        offset += 10;
        if offset + rdlen > packet.len() {
            break;
        }
        if rtype == 1 && rdlen == 4 {
            addrs.push(IpAddr::from([
                packet[offset],
                packet[offset + 1],
                packet[offset + 2],
                packet[offset + 3],
            ]));
        } else if rtype == 28 && rdlen == 16 {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&packet[offset..offset + 16]);
            addrs.push(IpAddr::from(octets));
        }
        offset += rdlen;
    }
    Ok(addrs)
}

fn skip_name(packet: &[u8], offset: &mut usize) -> Result<(), TransportError> {
    loop {
        if *offset >= packet.len() {
            return Err(TransportError::ConnectionFailed(
                "UDP DNS name is truncated".into(),
            ));
        }
        let len = packet[*offset];
        if len == 0 {
            *offset += 1;
            return Ok(());
        }
        if len & 0xC0 == 0xC0 {
            *offset += 2;
            return Ok(());
        }
        *offset += 1 + len as usize;
    }
}
