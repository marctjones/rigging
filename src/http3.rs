/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! QUIC and HTTP/3 on the UDP egress.
//!
//! HTTP/3 runs only on UDP. TCP, Tor, Unix, pipe, and file keep HTTP/1.1 and
//! HTTP/2 on the stream or the file read those egresses already provide.
//! UDP off refuses before any QUIC socket opens.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};

use bytes::{Buf, Bytes};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};

use crate::dns_tcp;
use crate::dns_udp;
use crate::http_exchange::{decode_body, HttpResponse};
use crate::policy::Policy;
use crate::tls::quic_rustls_client_config;
use crate::types::TransportError;
use crate::udp;
use crate::Peer;

/// Alt-Svc HTTP/3 offers remembered from a TCP HTTPS response.
static ALT_H3: RwLock<Option<HashMap<(String, u16), (String, u16)>>> = RwLock::new(None);

/// Remember an HTTP/3 Alt-Svc offer from a stream response.
pub fn remember_alt_svc(host: &str, port: u16, headers: &[(String, Vec<u8>)]) {
    let Some((alt_host, alt_port)) = parse_h3_alt_svc(host, headers) else {
        return;
    };
    alt_map()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert((host.to_ascii_lowercase(), port), (alt_host, alt_port));
}

/// HTTP/3 target advertised for this host and port, if one was remembered.
pub fn alt_svc_h3(host: &str, port: u16) -> Option<(String, u16)> {
    alt_map()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .and_then(|map| map.get(&(host.to_ascii_lowercase(), port)).cloned())
}

fn alt_map() -> &'static RwLock<Option<HashMap<(String, u16), (String, u16)>>> {
    &ALT_H3
}

fn parse_h3_alt_svc(origin_host: &str, headers: &[(String, Vec<u8>)]) -> Option<(String, u16)> {
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("alt-svc") {
            continue;
        }
        let text = String::from_utf8_lossy(value);
        for part in text.split(',') {
            let part = part.trim();
            let Some(rest) = part
                .strip_prefix("h3=")
                .or_else(|| part.strip_prefix("h3-29="))
            else {
                continue;
            };
            let authority = rest
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            if authority.is_empty() {
                continue;
            }
            if let Some(port) = authority.strip_prefix(':') {
                let port = port.parse().ok()?;
                return Some((origin_host.to_string(), port));
            }
            if let Some((host, port)) = authority.rsplit_once(':') {
                let port = port.parse().ok()?;
                let host = host.trim_matches(|ch| ch == '[' || ch == ']');
                if !host.is_empty() {
                    return Some((host.to_string(), port));
                }
            }
        }
    }
    None
}

/// Fetch HTTPS over QUIC and HTTP/3. UDP off refuses before a socket opens.
pub async fn fetch_https(
    policy: &Policy,
    host: &str,
    port: u16,
    method: &str,
    path_and_query: &str,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> Result<(HttpResponse, Peer), TransportError> {
    if !policy.udp {
        return Err(TransportError::ConnectionFailed("UDP is off".into()));
    }

    let addrs = resolve_host(host, policy.udp).await?;
    let mut last_error = TransportError::ConnectionFailed("QUIC connect failed".into());
    for ip in addrs {
        match exchange_one(
            policy,
            host,
            SocketAddr::new(ip, port),
            method,
            path_and_query,
            headers,
            body,
        )
        .await
        {
            Ok(result) => return Ok(result),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

async fn resolve_host(host: &str, udp_allowed: bool) -> Result<Vec<IpAddr>, TransportError> {
    if udp_allowed {
        dns_udp::resolve(host).await
    } else {
        dns_tcp::resolve(host).await
    }
}

async fn exchange_one(
    policy: &Policy,
    server_name: &str,
    dest: SocketAddr,
    method: &str,
    path_and_query: &str,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> Result<(HttpResponse, Peer), TransportError> {
    let bind_host = if dest.is_ipv4() { "0.0.0.0" } else { "::" };
    let (socket, _) = udp::bind(policy, Some(bind_host), 0).await?;
    let std_socket = socket
        .into_std()
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    std_socket
        .set_nonblocking(true)
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;

    let runtime = quinn::default_runtime()
        .ok_or_else(|| TransportError::ConnectionFailed("QUIC runtime is unavailable".into()))?;
    let mut endpoint =
        quinn::Endpoint::new(quinn::EndpointConfig::default(), None, std_socket, runtime)
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;

    let crypto = quic_rustls_client_config()?;
    let quic_crypto = QuicClientConfig::try_from(crypto)
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(quic_crypto)));

    let connecting = endpoint
        .connect(dest, server_name)
        .map_err(|error| TransportError::ConnectionFailed(format!("ssl: {error}")))?;
    let quic = connecting
        .await
        .map_err(|error| TransportError::ConnectionFailed(format!("ssl: {error}")))?;

    let h3_conn = h3_quinn::Connection::new(quic);
    let (mut driver, mut sender) = h3::client::new(h3_conn)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    tokio::spawn(async move {
        let _ = driver.wait_idle().await;
    });

    let authority = if dest.port() == 443 {
        server_name.to_string()
    } else {
        format!("{server_name}:{}", dest.port())
    };
    let uri = format!("https://{authority}{path_and_query}");
    let mut builder = http::Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        if skip_request_header(name) {
            continue;
        }
        let header_name = http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        let header_value = http::HeaderValue::from_bytes(value)
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        builder = builder.header(header_name, header_value);
    }
    let request = builder
        .body(())
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;

    let mut stream = sender
        .send_request(request)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    if !body.is_empty() {
        stream
            .send_data(Bytes::copy_from_slice(body))
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    }
    stream
        .finish()
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;

    let response = stream
        .recv_response()
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let status = response.status().as_u16();
    let mut response_headers = Vec::new();
    for (name, value) in response.headers() {
        response_headers.push((name.as_str().to_string(), value.as_bytes().to_vec()));
    }
    let mut response_body = Vec::new();
    while let Some(mut chunk) = stream
        .recv_data()
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?
    {
        while chunk.has_remaining() {
            let bytes = chunk.chunk();
            response_body.extend_from_slice(bytes);
            let len = bytes.len();
            chunk.advance(len);
        }
    }
    let response_body = decode_body(&mut response_headers, response_body)?;
    endpoint.close(0u32.into(), b"done");

    Ok((
        HttpResponse {
            status,
            headers: response_headers,
            body: response_body,
        },
        Peer {
            remote_name: Some(server_name.to_string()),
            ip: Some(dest.ip().to_string()),
            port: Some(dest.port()),
            ..Peer::absent()
        },
    ))
}

fn skip_request_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("host")
        || name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("upgrade")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("http2-settings")
}

/// Build a QUIC server config for tests and the live proof helper.
pub fn quic_server_config(
    certs: Vec<rustls::pki_types::CertificateDer<'static>>,
    key: rustls::pki_types::PrivateKeyDer<'static>,
) -> Result<quinn::ServerConfig, TransportError> {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let mut crypto = rustls::ServerConfig::builder_with_provider(provider.into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    crypto.alpn_protocols = vec![b"h3".to_vec()];
    let quic = QuicServerConfig::try_from(crypto)
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    Ok(quinn::ServerConfig::with_crypto(Arc::new(quic)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_svc_h3_port_keeps_the_origin_host() {
        let headers = vec![("Alt-Svc".into(), b"h3=\":443\"; ma=86400".to_vec())];
        assert_eq!(
            parse_h3_alt_svc("example.com", &headers),
            Some(("example.com".into(), 443))
        );
    }

    #[test]
    fn alt_svc_h3_can_name_another_port() {
        let headers = vec![("alt-svc".into(), b"h3=\"cdn.example:8443\"".to_vec())];
        assert_eq!(
            parse_h3_alt_svc("example.com", &headers),
            Some(("cdn.example".into(), 8443))
        );
    }
}
