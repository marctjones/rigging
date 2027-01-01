/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Name lookup over TCP. Used when UDP is off so DNS cannot open a UDP socket.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::types::TransportError;

/// Resolve `host` with DNS over TCP. IP literals are returned as-is.
pub async fn resolve(host: &str) -> Result<Vec<IpAddr>, TransportError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    if let Some(ip) = crate::hosts::lookup(host) {
        return Ok(vec![ip]);
    }

    let servers = nameservers()?;
    let mut last_error = TransportError::ConnectionFailed("no DNS server answered over TCP".into());
    for server in servers {
        match query_server(server, host).await {
            Ok(addrs) if !addrs.is_empty() => return Ok(addrs),
            Ok(_) => {
                last_error = TransportError::ConnectionFailed("TCP DNS returned no address".into());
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
        let host = rest.trim();
        if let Ok(ip) = host.parse::<IpAddr>() {
            servers.push(SocketAddr::new(ip, 53));
        }
    }
    if servers.is_empty() {
        return Err(TransportError::ConnectionFailed(
            "resolver config names no DNS server".into(),
        ));
    }
    Ok(servers)
}

async fn query_server(server: SocketAddr, host: &str) -> Result<Vec<IpAddr>, TransportError> {
    let mut addrs = Vec::new();
    addrs.extend(query_type(server, host, 1).await?);
    addrs.extend(query_type(server, host, 28).await?);
    Ok(addrs)
}

async fn query_type(
    server: SocketAddr,
    host: &str,
    qtype: u16,
) -> Result<Vec<IpAddr>, TransportError> {
    let mut stream = TcpStream::connect(server)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let query = encode_query(host, qtype)?;
    let mut framed = Vec::with_capacity(query.len() + 2);
    framed.extend_from_slice(&(query.len() as u16).to_be_bytes());
    framed.extend_from_slice(&query);
    stream
        .write_all(&framed)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;

    let mut len_buf = [0u8; 2];
    stream
        .read_exact(&mut len_buf)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let len = u16::from_be_bytes(len_buf) as usize;
    let mut response = vec![0u8; len];
    stream
        .read_exact(&mut response)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    decode_answers(&response, qtype)
}

fn encode_query(host: &str, qtype: u16) -> Result<Vec<u8>, TransportError> {
    let mut out = Vec::new();
    out.extend_from_slice(&0x1234u16.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(TransportError::InvalidUrl("DNS name is invalid".into()));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    Ok(out)
}

fn decode_answers(message: &[u8], qtype: u16) -> Result<Vec<IpAddr>, TransportError> {
    if message.len() < 12 {
        return Err(TransportError::ConnectionFailed(
            "TCP DNS response is truncated".into(),
        ));
    }
    let questions = u16::from_be_bytes([message[4], message[5]]) as usize;
    let answers = u16::from_be_bytes([message[6], message[7]]) as usize;
    let mut offset = 12;
    for _ in 0..questions {
        offset = skip_name(message, offset)?;
        offset = offset.saturating_add(4);
        if offset > message.len() {
            return Err(TransportError::ConnectionFailed(
                "TCP DNS question is truncated".into(),
            ));
        }
    }
    let mut addrs = Vec::new();
    for _ in 0..answers {
        offset = skip_name(message, offset)?;
        if offset + 10 > message.len() {
            return Err(TransportError::ConnectionFailed(
                "TCP DNS answer is truncated".into(),
            ));
        }
        let rtype = u16::from_be_bytes([message[offset], message[offset + 1]]);
        let rdlen = u16::from_be_bytes([message[offset + 8], message[offset + 9]]) as usize;
        offset += 10;
        if offset + rdlen > message.len() {
            return Err(TransportError::ConnectionFailed(
                "TCP DNS rdata is truncated".into(),
            ));
        }
        if rtype == qtype && qtype == 1 && rdlen == 4 {
            addrs.push(IpAddr::V4(Ipv4Addr::new(
                message[offset],
                message[offset + 1],
                message[offset + 2],
                message[offset + 3],
            )));
        } else if rtype == qtype && qtype == 28 && rdlen == 16 {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&message[offset..offset + 16]);
            addrs.push(IpAddr::V6(Ipv6Addr::from(octets)));
        }
        offset += rdlen;
    }
    Ok(addrs)
}

fn skip_name(message: &[u8], mut offset: usize) -> Result<usize, TransportError> {
    loop {
        if offset >= message.len() {
            return Err(TransportError::ConnectionFailed(
                "TCP DNS name is truncated".into(),
            ));
        }
        let len = message[offset];
        if len & 0xC0 == 0xC0 {
            if offset + 1 >= message.len() {
                return Err(TransportError::ConnectionFailed(
                    "TCP DNS pointer is truncated".into(),
                ));
            }
            return Ok(offset + 2);
        }
        offset += 1;
        if len == 0 {
            return Ok(offset);
        }
        offset += len as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn query_encodes_a_hostname() {
        let query = encode_query("example.com", 1).unwrap();
        assert!(query.windows(7).any(|window| window == b"example"));
        assert_eq!(&query[query.len() - 4..], &[0, 1, 0, 1]);
    }

    #[tokio::test]
    async fn tcp_dns_reads_an_a_record_from_a_local_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut len_buf = [0u8; 2];
            stream.read_exact(&mut len_buf).await.unwrap();
            let len = u16::from_be_bytes(len_buf) as usize;
            let mut query = vec![0u8; len];
            stream.read_exact(&mut query).await.unwrap();
            let mut response = query.clone();
            response[2] = 0x81;
            response[3] = 0x80;
            response[6] = 0;
            response[7] = 1;
            response.extend_from_slice(&[0xC0, 0x0C]);
            response.extend_from_slice(&1u16.to_be_bytes());
            response.extend_from_slice(&1u16.to_be_bytes());
            response.extend_from_slice(&60u32.to_be_bytes());
            response.extend_from_slice(&4u16.to_be_bytes());
            response.extend_from_slice(&[93, 184, 216, 34]);
            let mut framed = Vec::new();
            framed.extend_from_slice(&(response.len() as u16).to_be_bytes());
            framed.extend_from_slice(&response);
            stream.write_all(&framed).await.unwrap();
        });

        let addrs = query_type(addr, "example.com", 1).await.unwrap();
        assert_eq!(addrs, vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]);
    }

    #[tokio::test]
    async fn ip_literal_skips_dns() {
        let addrs = resolve("127.0.0.1").await.unwrap();
        assert_eq!(addrs, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    }

    #[tokio::test]
    async fn host_file_skips_dns() {
        let _guard = crate::hosts::ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("rigging-dns-hosts-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("hosts");
        std::fs::write(&path, "127.0.0.1 web-platform.test\n").unwrap();
        std::env::set_var("HOST_FILE", &path);
        let addrs = resolve("web-platform.test").await.unwrap();
        std::env::remove_var("HOST_FILE");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(addrs, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    }
}
