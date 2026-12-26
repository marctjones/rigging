/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Default map and host rules. Policy chooses egress. It does not dial.

use crate::parsed_url::ParsedUrl;
use crate::types::TransportError;

/// Which egress plugins and capabilities this process loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub file: bool,
    pub tor: bool,
    pub unix: bool,
    pub pipe: bool,
    pub tcp: bool,
    pub udp: bool,
    pub webrtc: bool,
    /// When true, a `.onion` host whose candidate egress is TCP is moved to Tor.
    pub onion_to_tor: bool,
    pub block_hosts: Vec<String>,
}

impl Policy {
    /// Compass defaults: TCP, UDP, and WebRTC off. Tor, file, Unix, and pipe on.
    pub fn compass() -> Self {
        Self {
            file: true,
            tor: true,
            unix: true,
            pipe: true,
            tcp: false,
            udp: false,
            webrtc: false,
            onion_to_tor: true,
            block_hosts: Vec::new(),
        }
    }

    /// Harbor defaults: local Unix and pipe only.
    pub fn harbor() -> Self {
        Self {
            file: false,
            tor: false,
            unix: true,
            pipe: true,
            tcp: false,
            udp: false,
            webrtc: false,
            onion_to_tor: false,
            block_hosts: Vec::new(),
        }
    }

    pub fn loaded(&self, egress: &str) -> bool {
        let controller = egress.split('+').next().unwrap_or(egress);
        match controller {
            "tcp" => self.tcp,
            "tor" => self.tor,
            "unix" => self.unix,
            "pipe" => self.pipe,
            "file" => self.file,
            _ => false,
        }
    }
}

/// Choose the egress for `url`. File loads return `file`.
pub fn select_egress(url: &ParsedUrl, policy: &Policy) -> Result<String, TransportError> {
    if let Some(host) = &url.host {
        if host_blocked(host, &policy.block_hosts) {
            return Err(TransportError::ConnectionFailed(
                "host is blocked".into(),
            ));
        }
    }

    if url.scheme == "file" {
        if !policy.file {
            return Err(TransportError::ConnectionFailed("file is not loaded".into()));
        }
        return Ok("file".into());
    }

    if !matches!(url.scheme.as_str(), "http" | "https" | "ws" | "wss") {
        return Err(TransportError::NotAvailable(url.scheme.clone()));
    }

    let mut candidate = match &url.egress {
        Some(pinned) => pinned.clone(),
        None => default_map(policy)?,
    };

    if policy.onion_to_tor
        && candidate == "tcp"
        && url
            .host
            .as_deref()
            .is_some_and(|host| host.ends_with(".onion"))
    {
        if !policy.tor {
            return Err(TransportError::ConnectionFailed(
                "onion host requires Tor".into(),
            ));
        }
        candidate = "tor".into();
    }

    if candidate.contains('+') {
        return Err(TransportError::ConnectionFailed(format!(
            "egress chain {candidate} is not loaded"
        )));
    }

    if !policy.loaded(&candidate) {
        return Err(TransportError::ConnectionFailed(format!(
            "{candidate} is not loaded"
        )));
    }

    Ok(candidate)
}

fn default_map(policy: &Policy) -> Result<String, TransportError> {
    if policy.tcp {
        Ok("tcp".into())
    } else if policy.tor {
        Ok("tor".into())
    } else {
        Err(TransportError::ConnectionFailed(
            "no egress is loaded for this URL".into(),
        ))
    }
}

fn host_blocked(host: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| {
        if let Some(suffix) = pattern.strip_prefix("*.") {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else {
            host == pattern
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> ParsedUrl {
        ParsedUrl::parse(input).unwrap()
    }

    #[test]
    fn compass_tcp_off_sends_clearnet_to_tor() {
        let policy = Policy::compass();
        assert_eq!(
            select_egress(&parse("https://example.com/"), &policy).unwrap(),
            "tor"
        );
        assert_eq!(
            select_egress(&parse("https://example.onion/"), &policy).unwrap(),
            "tor"
        );
    }

    #[test]
    fn pinned_tcp_fails_when_tcp_is_off() {
        let policy = Policy::compass();
        assert!(select_egress(&parse("https::tcp//example.com/"), &policy).is_err());
    }

    #[test]
    fn onion_pinned_to_tcp_moves_to_tor() {
        let mut policy = Policy::compass();
        policy.tcp = true;
        assert_eq!(
            select_egress(&parse("https::tcp//example.onion/"), &policy).unwrap(),
            "tor"
        );
    }

    #[test]
    fn onion_on_unix_stays_on_unix() {
        let policy = Policy::compass();
        assert_eq!(
            select_egress(&parse("http::unix//example.onion/tmp/app.sock"), &policy).unwrap(),
            "unix"
        );
    }

    #[test]
    fn harbor_refuses_public_https() {
        let policy = Policy::harbor();
        assert!(select_egress(&parse("https://example.com/"), &policy).is_err());
        assert_eq!(
            select_egress(&parse("http::unix///tmp/app.sock/"), &policy).unwrap(),
            "unix"
        );
    }

    #[test]
    fn blocked_host_fails_before_egress() {
        let mut policy = Policy::compass();
        policy.block_hosts.push("tracker.example".into());
        assert!(select_egress(&parse("https://tracker.example/"), &policy).is_err());
    }

    #[test]
    fn tcp_on_sends_clearnet_over_tcp() {
        let mut policy = Policy::compass();
        policy.tcp = true;
        assert_eq!(
            select_egress(&parse("https://example.com/"), &policy).unwrap(),
            "tcp"
        );
        assert_eq!(
            select_egress(&parse("https://example.onion/"), &policy).unwrap(),
            "tor"
        );
    }
}
