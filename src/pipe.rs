/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Named-pipe egress. The pipe name is the identity. No IP is invented.

use std::path::{Path, PathBuf};

use crate::parsed_url::ParsedUrl;
use crate::peer::Peer;
use crate::types::TransportError;

/// Native pipe name from the whole parsed URL.
///
/// A present host is the pipe name. An absent host means the path is the name.
pub fn pipe_name(url: &ParsedUrl) -> Result<String, TransportError> {
    if let Some(host) = url.host.as_deref().filter(|host| !host.is_empty()) {
        return Ok(host.to_string());
    }
    let path = url.path.trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return Err(TransportError::ConnectionFailed(
            "pipe URL has no pipe name".into(),
        ));
    }
    Ok(path.to_string())
}

/// HTTP path after the pipe name. The egress navigates; Rigging does not split earlier.
pub fn http_path(url: &ParsedUrl, name: &str) -> String {
    if url.host.is_some() {
        if url.path.is_empty() {
            "/".into()
        } else {
            url.path.clone()
        }
    } else {
        let rest = url.path.strip_prefix(name).unwrap_or("");
        if rest.is_empty() {
            "/".into()
        } else if rest.starts_with('/') {
            rest.to_string()
        } else {
            format!("/{rest}")
        }
    }
}

/// Local endpoint for `name`. Windows uses `\\.\pipe\`. Unix uses the path, or
/// `/tmp/rigging-pipes/<name>` when the name is not a path.
pub fn endpoint_path(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if name.starts_with(r"\\.\pipe\") {
            PathBuf::from(name)
        } else {
            PathBuf::from(format!(r"\\.\pipe\{name}"))
        }
    }
    #[cfg(not(windows))]
    {
        if name.starts_with('/') {
            PathBuf::from(name)
        } else {
            PathBuf::from(format!("/tmp/rigging-pipes/{name}"))
        }
    }
}

/// Walk `path` until a FIFO or local socket is found, matching Unix navigation.
#[cfg(unix)]
pub fn navigate_pipe_path(path: &str) -> Result<(PathBuf, String), TransportError> {
    use std::os::unix::fs::FileTypeExt;
    let path = path.trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };
    let mut candidate = PathBuf::from(path);
    loop {
        if let Ok(metadata) = std::fs::metadata(&candidate) {
            let file_type = metadata.file_type();
            if file_type.is_fifo() || file_type.is_socket() {
                let name = candidate.to_string_lossy();
                let rest = path.strip_prefix(name.as_ref()).unwrap_or("");
                let http_path = if rest.is_empty() { "/" } else { rest };
                return Ok((candidate, http_path.to_string()));
            }
        }
        if !candidate.pop() {
            break;
        }
    }
    Err(TransportError::ConnectionFailed(
        "pipe egress found no named pipe on the path".into(),
    ))
}

pub fn peer_for_pipe(name: &str) -> Peer {
    Peer {
        remote_name: Some(name.to_string()),
        ..Peer::absent()
    }
}

pub fn is_fifo(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(path)
            .map(|metadata| metadata.file_type().is_fifo())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_is_the_pipe_name() {
        let url = ParsedUrl::parse("http::pipe//myapp/api").unwrap();
        assert_eq!(pipe_name(&url).unwrap(), "myapp");
        assert_eq!(http_path(&url, "myapp"), "/api");
        assert_eq!(peer_for_pipe("myapp").ip, None);
        assert_eq!(peer_for_pipe("myapp").remote_name.as_deref(), Some("myapp"));
    }

    #[test]
    fn absent_host_uses_the_path() {
        let url = ParsedUrl::parse("http::pipe///tmp/rigging-pipe/index.html").unwrap();
        let name = pipe_name(&url).unwrap();
        assert_eq!(name, "/tmp/rigging-pipe/index.html");
        assert!(url.host.is_none());
    }
}
