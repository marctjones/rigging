/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! URL parsing for the Rigging embed host.
//!
//! Startup URLs go through Rigging's parser and stay in their original form.
//! Servo receives that spelling. Policy and egress run later, inside Rigging.

use servo::{RequestTransport, ServoUrl};

fn blank_page() -> (ServoUrl, RequestTransport, Option<String>) {
    (
        ServoUrl::parse("about:blank").unwrap(),
        RequestTransport::Tcp,
        None,
    )
}

/// Parse the startup URL into the Servo URL, transport, and optional Unix socket path.
pub fn get_default_url(url: Option<&str>) -> (ServoUrl, RequestTransport, Option<String>) {
    let Some(url_str) = url else {
        return blank_page();
    };

    let Ok(parsed) = crate::ParsedUrl::parse(url_str) else {
        eprintln!("[Parser] Failed to parse URL");
        return blank_page();
    };

    let serialized = parsed.serialize();
    let Ok(servo_url) = ServoUrl::parse(&serialized) else {
        eprintln!("[Parser] Failed to parse URL");
        return blank_page();
    };
    (servo_url, RequestTransport::Tcp, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_urls_keep_their_original_spelling() {
        let (url, _, socket) = get_default_url(Some("http::unix///tmp/app.sock/api"));
        assert_eq!(url.as_str(), "http::unix///tmp/app.sock/api");
        assert_eq!(url.host_str(), None);
        assert_eq!(url.path(), "/tmp/app.sock/api");
        assert_eq!(socket, None);
        assert!(url.as_url().is_none());
        let loaded = servo::ServoUrl::parse(url.as_str()).unwrap();
        assert_eq!(loaded.as_str(), "http::unix///tmp/app.sock/api");
        assert!(!loaded.as_str().contains("extended.rigging.invalid"));
    }

    #[test]
    fn pinned_https_keeps_the_stored_pin() {
        let (url, _, _) = get_default_url(Some("https::tor//example.com/"));
        assert_eq!(url.as_str(), "https::tor//example.com/");
        assert_eq!(url.parsed().egress.as_deref(), Some("tor"));
        assert_eq!(url.standard_str(), "https://example.com/");
        assert!(!url.as_str().contains("extended.rigging.invalid"));
    }

    #[test]
    fn standard_https_stays_unpinned() {
        let (url, _, _) = get_default_url(Some("https://example.com/"));
        assert_eq!(url.as_str(), "https://example.com/");
        assert_eq!(url.parsed().egress, None);
    }

    #[test]
    fn relative_join_keeps_a_stored_pin() {
        let (base, _, _) = get_default_url(Some("http::tcp//127.0.0.1:8765/page-a.html"));
        let joined = base.join("page-b.html").unwrap();
        assert_eq!(joined.as_str(), "http::tcp//127.0.0.1:8765/page-b.html");
        assert_eq!(joined.parsed().egress.as_deref(), Some("tcp"));
    }

    #[test]
    fn ordinary_https_keeps_its_host() {
        let (https, _, _) = get_default_url(Some("https://example.com/"));
        assert_eq!(https.host_str(), Some("example.com"));
    }

    #[test]
    fn about_blank_keeps_its_spelling() {
        let (url, _, socket) = get_default_url(Some("about:blank"));
        assert_eq!(url.as_str(), "about:blank");
        assert_eq!(socket, None);
    }

    #[test]
    fn invalid_url_does_not_fall_back_to_another_parser() {
        let (url, _, socket) = get_default_url(Some("http://"));
        assert_eq!(url.as_str(), "about:blank");
        assert_eq!(socket, None);
    }
}
