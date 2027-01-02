/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! HTTP on a stream the egress already opened. HTTP/1.1 stays the default.
//! When the peer selected HTTP/2, the same stream speaks HTTP/2.

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::http_exchange::{decode_body, exchange, HttpResponse};
use crate::types::TransportError;

/// Speak HTTP on `stream`. `http2` is true only after the peer selected `h2`.
pub async fn exchange_on_stream<S>(
    stream: S,
    http2: bool,
    method: &str,
    path_and_query: &str,
    host_header: Option<&str>,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
    scheme: &str,
) -> Result<HttpResponse, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if http2 {
        exchange_http2(
            stream,
            method,
            path_and_query,
            host_header,
            headers,
            body,
            scheme,
        )
        .await
    } else {
        exchange(
            stream,
            method,
            path_and_query,
            host_header,
            headers,
            body,
        )
        .await
    }
}

async fn exchange_http2<S>(
    stream: S,
    method: &str,
    path_and_query: &str,
    host_header: Option<&str>,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
    scheme: &str,
) -> Result<HttpResponse, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), io)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    // HTTP/2 carries the host in :authority from the URI. A Host header on
    // this request is a protocol error for some servers, including Google.
    let authority = host_header.unwrap_or("localhost");
    let uri = format!("{scheme}://{authority}{path_and_query}");
    let mut builder = http::Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("host")
            || name.eq_ignore_ascii_case("connection")
            || name.eq_ignore_ascii_case("transfer-encoding")
            || name.eq_ignore_ascii_case("upgrade")
            || name.eq_ignore_ascii_case("keep-alive")
        {
            continue;
        }
        let header_name = http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        let header_value = http::HeaderValue::from_bytes(value)
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        builder = builder.header(header_name, header_value);
    }
    let request = builder
        .body(Full::new(Bytes::copy_from_slice(body)))
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    read_hyper_response(response).await
}

async fn read_hyper_response(
    response: http::Response<Incoming>,
) -> Result<HttpResponse, TransportError> {
    let status = response.status().as_u16();
    let mut headers = Vec::new();
    for (name, value) in response.headers() {
        headers.push((name.as_str().to_string(), value.as_bytes().to_vec()));
    }
    let collected = response
        .into_body()
        .collect()
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let body = decode_body(&mut headers, collected.to_bytes().to_vec())?;
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::Full;
    use hyper::body::Bytes;
    use hyper::service::service_fn;
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn http2_sends_authority_from_the_uri_and_omits_host() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(None));
        let seen_server = seen.clone();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let io = TokioIo::new(stream);
            let service = service_fn(move |req: http::Request<hyper::body::Incoming>| {
                let seen_server = seen_server.clone();
                async move {
                    *seen_server.lock().unwrap() = Some((
                        req.uri()
                            .authority()
                            .map(|authority| authority.as_str().to_string()),
                        req.headers()
                            .get(http::header::HOST)
                            .map(|value| value.as_bytes().to_vec()),
                    ));
                    Ok::<_, std::convert::Infallible>(http::Response::new(Full::new(Bytes::from(
                        "h2-ok",
                    ))))
                }
            });
            hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(io, service)
                .await
                .unwrap();
        });

        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let response = exchange_on_stream(
            stream,
            true,
            "GET",
            "/",
            Some("google.com"),
            &[("Host".into(), b"google.com".to_vec())],
            &[],
            "https",
        )
        .await
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"h2-ok");
        let (authority, host) = seen.lock().unwrap().clone().expect("request seen");
        assert_eq!(authority.as_deref(), Some("google.com"));
        assert_eq!(host, None);
    }

    #[tokio::test]
    async fn http1_keeps_the_host_header() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(String::new()));
        let seen_server = seen.clone();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let read = stream.read(&mut buf).await.unwrap();
            *seen_server.lock().unwrap() = String::from_utf8_lossy(&buf[..read]).into_owned();
            let body = b"h1-ok";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        });

        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let response = exchange_on_stream(
            stream,
            false,
            "GET",
            "/",
            Some("google.com"),
            &[],
            &[],
            "https",
        )
        .await
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"h1-ok");
        let request = seen.lock().unwrap().clone();
        assert!(
            request
                .lines()
                .any(|line| line.eq_ignore_ascii_case("Host: google.com")),
            "{request}"
        );
    }
}
