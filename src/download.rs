/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Document responses the engine should save instead of rendering.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::{DataResponse, ParsedUrl};

static NEXT_DOWNLOAD_ID: AtomicU64 = AtomicU64::new(1);
static PENDING: Mutex<Option<PendingDownload>> = Mutex::new(None);

/// One document the person can save from the window.
#[derive(Debug, Clone)]
pub struct PendingDownload {
    /// Distinguishes a later download of the same name.
    pub id: u64,
    /// Suggested file name. Path separators are already removed.
    pub filename: String,
    /// Chrome spelling of the download URL, including the egress used.
    pub chrome_url: String,
    /// Egress that carried the bytes.
    pub egress: String,
    /// Response body to write.
    pub bytes: Vec<u8>,
}

/// True when a document response should be saved rather than rendered.
pub fn document_is_download(headers: &[(String, Vec<u8>)]) -> bool {
    if let Some(disposition) = header_text(headers, "content-disposition") {
        if disposition.to_ascii_lowercase().contains("attachment") {
            return true;
        }
    }
    let mime = header_text(headers, "content-type").unwrap_or_default();
    let essence = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    !essence.is_empty() && !engine_renders(&essence)
}

/// Suggested save name from Content-Disposition, then the URL path.
pub fn suggested_filename(url: &ParsedUrl, headers: &[(String, Vec<u8>)]) -> String {
    if let Some(disposition) = header_text(headers, "content-disposition") {
        if let Some(name) = filename_from_disposition(&disposition) {
            return sanitize_filename(&name);
        }
    }
    let path = url.path.trim_end_matches('/');
    let leaf = path.rsplit('/').next().unwrap_or("");
    if leaf.is_empty() {
        "download".into()
    } else {
        sanitize_filename(leaf)
    }
}

/// Keep a document download for the host window and return a page the engine can show.
pub fn offer_document_download(
    url: &ParsedUrl,
    egress: &str,
    response: &DataResponse,
) -> Option<DataResponse> {
    if !document_is_download(&response.headers) {
        return None;
    }
    let filename = suggested_filename(url, &response.headers);
    let pending = PendingDownload {
        id: NEXT_DOWNLOAD_ID.fetch_add(1, Ordering::SeqCst),
        filename: filename.clone(),
        chrome_url: url.chrome_display(egress),
        egress: egress.to_string(),
        bytes: response.body.clone(),
    };
    *PENDING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(pending);
    Some(download_page(url, &filename))
}

/// Latest document download waiting in this process.
pub fn pending_download() -> Option<PendingDownload> {
    PENDING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Drop the waiting download after the host saved or cancelled it.
pub fn clear_pending_download() {
    *PENDING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

fn download_page(url: &ParsedUrl, filename: &str) -> DataResponse {
    let safe_name = html_escape(filename);
    let body = format!(
        "<!doctype html><html><head><title>Download</title></head><body><p>Choose where to save {safe_name}.</p></body></html>"
    )
    .into_bytes();
    DataResponse {
        url: url.serialize(),
        status: 200,
        headers: vec![
            ("Content-Type".into(), b"text/html; charset=utf-8".to_vec()),
            ("Content-Length".into(), body.len().to_string().into_bytes()),
        ],
        body,
        peer: crate::Peer::absent(),
    }
}

fn engine_renders(mime: &str) -> bool {
    mime.starts_with("text/")
        || mime.starts_with("image/")
        || mime.starts_with("audio/")
        || mime.starts_with("video/")
        || matches!(
            mime,
            "application/xhtml+xml"
                | "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/ecmascript"
        )
}

fn header_text(headers: &[(String, Vec<u8>)], name: &str) -> Option<String> {
    headers.iter().find_map(|(header, value)| {
        header
            .eq_ignore_ascii_case(name)
            .then(|| String::from_utf8_lossy(value).into_owned())
    })
}

fn filename_from_disposition(disposition: &str) -> Option<String> {
    for part in disposition.split(';') {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("filename")
            || key.trim().eq_ignore_ascii_case("filename*")
        {
            let value = value.trim().trim_matches('"');
            let value = value.rsplit("''").next().unwrap_or(value);
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn sanitize_filename(name: &str) -> String {
    let leaf = name
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty() && *part != "." && *part != "..")
        .unwrap_or("download");
    let cleaned: String = leaf
        .chars()
        .map(|ch| if ch == '\0' { '_' } else { ch })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    if cleaned.is_empty() {
        "download".into()
    } else {
        cleaned.to_string()
    }
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), value.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn html_documents_are_not_downloads() {
        assert!(!document_is_download(&headers(&[(
            "Content-Type",
            "text/html; charset=utf-8"
        )])));
    }

    #[test]
    fn attachments_and_octet_streams_are_downloads() {
        assert!(document_is_download(&headers(&[
            ("Content-Type", "text/html"),
            ("Content-Disposition", "attachment; filename=\"page.html\"")
        ])));
        assert!(document_is_download(&headers(&[(
            "Content-Type",
            "application/octet-stream"
        )])));
    }

    #[test]
    fn filename_comes_from_disposition_then_the_path() {
        let url = ParsedUrl::parse("http://example.com/files/report.bin").unwrap();
        assert_eq!(
            suggested_filename(
                &url,
                &headers(&[("Content-Disposition", "attachment; filename=\"saved.bin\"")])
            ),
            "saved.bin"
        );
        assert_eq!(suggested_filename(&url, &[]), "report.bin");
        assert_eq!(sanitize_filename("../escape.bin"), "escape.bin");
    }
}
