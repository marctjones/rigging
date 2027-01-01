/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! HTTP/1.1 on a stream the egress already opened. TLS, when required, is
//! terminated here. Redirects are returned as one hop.

use std::io::Read;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::types::TransportError;

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

pub async fn exchange<S>(
    mut stream: S,
    method: &str,
    path_and_query: &str,
    host_header: Option<&str>,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> Result<HttpResponse, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let request = request_bytes(method, path_and_query, host_header, headers, body);
    write_request(&mut stream, &request).await?;
    read_response(&mut stream).await
}

/// Write one HTTP request. A named-pipe client closes this half before reading.
pub async fn write_request<S>(stream: &mut S, request: &[u8]) -> Result<(), TransportError>
where
    S: AsyncWrite + Unpin,
{
    stream
        .write_all(request)
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    stream
        .flush()
        .await
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    Ok(())
}

/// Build the HTTP/1.1 request bytes used by [`exchange`].
pub fn request_bytes(
    method: &str,
    path_and_query: &str,
    host_header: Option<&str>,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> Vec<u8> {
    let mut request = Vec::new();
    request.extend_from_slice(method.as_bytes());
    request.extend_from_slice(b" ");
    request.extend_from_slice(path_and_query.as_bytes());
    request.extend_from_slice(b" HTTP/1.1\r\n");
    if let Some(host) = host_header {
        request.extend_from_slice(b"Host: ");
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    let mut saw_host = host_header.is_some();
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("host") {
            if saw_host {
                continue;
            }
            saw_host = true;
        }
        if hop_by_hop(name) {
            continue;
        }
        request.extend_from_slice(name.as_bytes());
        request.extend_from_slice(b": ");
        request.extend_from_slice(value);
        request.extend_from_slice(b"\r\n");
    }
    if !body.is_empty() {
        request.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    request.extend_from_slice(b"Connection: close\r\n\r\n");
    request.extend_from_slice(body);
    request
}

pub async fn read_http_response<S>(stream: &mut S) -> Result<HttpResponse, TransportError>
where
    S: AsyncRead + Unpin,
{
    read_response(stream).await
}

async fn read_response<S>(stream: &mut S) -> Result<HttpResponse, TransportError>
where
    S: AsyncRead + Unpin,
{
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let read = stream
            .read(&mut tmp)
            .await
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..read]);
        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 1024 * 1024 {
            return Err(TransportError::ConnectionFailed(
                "response headers are too large".into(),
            ));
        }
    }

    let Some(header_end) = buf.windows(4).position(|window| window == b"\r\n\r\n") else {
        return Err(TransportError::ConnectionFailed(
            "response ended before headers".into(),
        ));
    };
    let header_bytes = &buf[..header_end];
    let mut rest = buf[header_end + 4..].to_vec();
    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| TransportError::ConnectionFailed("response headers are not UTF-8".into()))?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| TransportError::ConnectionFailed("response status is missing".into()))?;

    let mut headers = Vec::new();
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_string();
        let value = value.trim().as_bytes().to_vec();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = std::str::from_utf8(&value)
                .ok()
                .and_then(|text| text.parse::<usize>().ok());
        }
        if name.eq_ignore_ascii_case("transfer-encoding")
            && std::str::from_utf8(&value)
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("chunked")
        {
            chunked = true;
        }
        headers.push((name, value));
    }

    if chunked {
        rest = read_chunked(stream, rest).await?;
    } else if let Some(length) = content_length {
        while rest.len() < length {
            let read = stream
                .read(&mut tmp)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            if read == 0 {
                break;
            }
            rest.extend_from_slice(&tmp[..read]);
        }
        rest.truncate(length);
    } else {
        loop {
            let read = stream
                .read(&mut tmp)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            if read == 0 {
                break;
            }
            rest.extend_from_slice(&tmp[..read]);
        }
    }

    let body = decode_body(&mut headers, rest)?;
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

pub(crate) fn decode_body(
    headers: &mut Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
) -> Result<Vec<u8>, TransportError> {
    let encoding = headers.iter().find_map(|(name, value)| {
        name.eq_ignore_ascii_case("content-encoding")
            .then(|| String::from_utf8_lossy(value).trim().to_ascii_lowercase())
    });
    let Some(encoding) = encoding else {
        return Ok(body);
    };
    if encoding.is_empty() || encoding == "identity" {
        return Ok(body);
    }

    let decoded = match encoding.as_str() {
        "gzip" | "x-gzip" => {
            let mut decoder = flate2::read::GzDecoder::new(body.as_slice());
            let mut decoded = Vec::new();
            decoder
                .read_to_end(&mut decoded)
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            decoded
        }
        "deflate" => {
            let mut decoder = flate2::read::ZlibDecoder::new(body.as_slice());
            let mut decoded = Vec::new();
            if decoder.read_to_end(&mut decoded).is_err() {
                decoded.clear();
                let mut decoder = flate2::read::DeflateDecoder::new(body.as_slice());
                decoder
                    .read_to_end(&mut decoded)
                    .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            }
            decoded
        }
        "br" => {
            let mut decoder = brotli::Decompressor::new(body.as_slice(), 4096);
            let mut decoded = Vec::new();
            decoder
                .read_to_end(&mut decoded)
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            decoded
        }
        other => {
            return Err(TransportError::ConnectionFailed(format!(
                "unsupported content encoding {other}"
            )));
        }
    };

    headers.retain(|(name, _)| {
        !name.eq_ignore_ascii_case("content-encoding")
            && !name.eq_ignore_ascii_case("content-length")
    });
    headers.push((
        "Content-Length".into(),
        decoded.len().to_string().into_bytes(),
    ));
    Ok(decoded)
}

async fn read_chunked<S>(stream: &mut S, mut buf: Vec<u8>) -> Result<Vec<u8>, TransportError>
where
    S: AsyncRead + Unpin,
{
    let mut body = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        while !buf.windows(2).any(|window| window == b"\r\n") {
            let read = stream
                .read(&mut tmp)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            if read == 0 {
                return Err(TransportError::ConnectionFailed(
                    "chunked body ended early".into(),
                ));
            }
            buf.extend_from_slice(&tmp[..read]);
        }
        let line_end = buf.windows(2).position(|window| window == b"\r\n").unwrap();
        let size_text = std::str::from_utf8(&buf[..line_end])
            .map_err(|_| TransportError::ConnectionFailed("chunk size is invalid".into()))?;
        let size = usize::from_str_radix(size_text.trim(), 16)
            .map_err(|_| TransportError::ConnectionFailed("chunk size is invalid".into()))?;
        buf.drain(..line_end + 2);
        if size == 0 {
            break;
        }
        while buf.len() < size + 2 {
            let read = stream
                .read(&mut tmp)
                .await
                .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
            if read == 0 {
                return Err(TransportError::ConnectionFailed(
                    "chunked body ended early".into(),
                ));
            }
            buf.extend_from_slice(&tmp[..read]);
        }
        body.extend_from_slice(&buf[..size]);
        buf.drain(..size + 2);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_body_is_decoded_before_servo_sees_it() {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write;
        encoder.write_all(b"<html>Example Domain</html>").unwrap();
        let compressed = encoder.finish().unwrap();
        let mut headers = vec![
            ("Content-Encoding".into(), b"gzip".to_vec()),
            (
                "Content-Length".into(),
                compressed.len().to_string().into_bytes(),
            ),
        ];
        let body = decode_body(&mut headers, compressed).unwrap();
        assert_eq!(body, b"<html>Example Domain</html>");
        assert!(headers
            .iter()
            .all(|(name, _)| !name.eq_ignore_ascii_case("content-encoding")));
    }

    #[test]
    fn brotli_body_is_decoded_before_servo_sees_it() {
        let mut compressed = Vec::new();
        {
            let mut encoder = brotli::CompressorWriter::new(&mut compressed, 4096, 5, 22);
            use std::io::Write;
            encoder.write_all(b"<html>Example Domain</html>").unwrap();
        }
        let mut headers = vec![
            ("Content-Encoding".into(), b"br".to_vec()),
            (
                "Content-Length".into(),
                compressed.len().to_string().into_bytes(),
            ),
        ];
        let body = decode_body(&mut headers, compressed).unwrap();
        assert_eq!(body, b"<html>Example Domain</html>");
        assert!(headers
            .iter()
            .all(|(name, _)| !name.eq_ignore_ascii_case("content-encoding")));
    }
}

fn hop_by_hop(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
    )
}
