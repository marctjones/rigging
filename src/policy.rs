/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Default map and host rules. Policy chooses egress. It does not dial.

use std::collections::HashMap;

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
    /// When true, a host stays on the egress first used for that host.
    pub sticky_host: bool,
    pub block_hosts: Vec<String>,
    /// Inner `http` loads. Off refuses `http://` and does not rewrite the scheme.
    pub http: bool,
    /// Inner `https` loads. Off refuses `https://` and does not send them as `http`.
    pub https: bool,
    /// Inner `ws` loads. Off refuses `ws://`.
    pub ws: bool,
    /// Inner `wss` loads. Off refuses `wss://` and does not send them as `ws`.
    pub wss: bool,
    /// HTTPS secure session. On by default. Off is an explicit skip of certificate checks.
    pub https_security: bool,
    /// WSS secure session. On by default. Off is an explicit skip of certificate checks.
    pub wss_security: bool,
}

/// First-used egress for each host. Sticky host reads this after the default map.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StickyHosts {
    records: HashMap<String, String>,
}

impl StickyHosts {
    /// Remember the egress that first carried a successful top-level load of `host`.
    pub fn record(&mut self, host: &str, egress: &str) {
        let host = host.to_ascii_lowercase();
        if host.is_empty() || egress.is_empty() {
            return;
        }
        self.records
            .entry(host)
            .or_insert_with(|| egress.to_string());
    }

    /// Egress first used for `host`, if that host has a record.
    pub fn get(&self, host: &str) -> Option<&str> {
        self.records
            .get(&host.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn clear(&mut self) {
        self.records.clear();
    }
}

impl Policy {
    /// Compass defaults: TCP, UDP, and WebRTC off. Tor, file, and Unix on.
    /// Pipe stays off until the user turns it on.
    pub fn compass_default() -> Self {
        Self::compass()
    }

    /// Compass defaults: TCP, UDP, and WebRTC off. Tor, file, and Unix on.
    /// Pipe stays off until the user turns it on.
    pub fn compass() -> Self {
        Self {
            file: true,
            tor: true,
            unix: true,
            pipe: false,
            tcp: false,
            udp: false,
            webrtc: false,
            onion_to_tor: true,
            sticky_host: true,
            block_hosts: Vec::new(),
            http: true,
            https: true,
            ws: true,
            wss: true,
            https_security: true,
            wss_security: true,
        }
    }

    /// Harbor defaults: local Unix and named pipes. TCP, UDP, and IP stay off.
    pub fn harbor_local() -> Self {
        Self::harbor()
    }

    /// Harbor defaults: local Unix and named pipes. TCP, UDP, and IP stay off.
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
            sticky_host: false,
            block_hosts: Vec::new(),
            http: true,
            https: true,
            ws: true,
            wss: true,
            https_security: true,
            wss_security: true,
        }
    }

    /// Build a policy from the embedder's transport list.
    ///
    /// `None` keeps Compass defaults. A list loads only the named transports.
    /// File stays on when the list includes TCP or Tor. Pipe follows the list.
    /// UDP and WebRTC stay off unless a later policy turns them on.
    pub fn from_allowed_transports(allowed: Option<&[crate::Transport]>) -> Self {
        let Some(list) = allowed else {
            return Self::compass();
        };
        let file = list
            .iter()
            .any(|transport| matches!(transport, crate::Transport::Tcp | crate::Transport::Tor));
        Self {
            file,
            tor: list.contains(&crate::Transport::Tor),
            unix: list.contains(&crate::Transport::Unix),
            pipe: list.contains(&crate::Transport::NamedPipe),
            tcp: list.contains(&crate::Transport::Tcp),
            udp: false,
            webrtc: false,
            // A `.onion` host stays off TCP even when the caller loaded only TCP.
            onion_to_tor: true,
            // Harbor and other restricted lists leave sticky host off.
            sticky_host: false,
            block_hosts: Vec::new(),
            http: true,
            https: true,
            ws: true,
            wss: true,
            https_security: true,
            wss_security: true,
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
            "udp" | "quic" | "http3" => self.udp,
            "webrtc" => self.webrtc,
            _ => false,
        }
    }

    /// True when the inner protocol for `scheme` is on.
    pub fn protocol_on(&self, scheme: &str) -> bool {
        match scheme {
            "http" => self.http,
            "https" => self.https,
            "ws" => self.ws,
            "wss" => self.wss,
            "file" => self.file,
            _ => true,
        }
    }

    /// True when the secure session for `scheme` still checks certificates.
    /// HTTP/3 HTTPS uses the HTTPS security switch.
    pub fn security_on(&self, scheme: &str) -> bool {
        match scheme {
            "https" => self.https_security,
            "wss" => self.wss_security,
            _ => true,
        }
    }

    /// Turn one egress on or off. Unknown names are ignored.
    pub fn set_egress(&mut self, name: &str, on: bool) {
        match name {
            "file" => self.file = on,
            "tor" => self.tor = on,
            "unix" => self.unix = on,
            "pipe" => self.pipe = on,
            "tcp" => self.tcp = on,
            "udp" => self.udp = on,
            "webrtc" => self.webrtc = on,
            _ => {}
        }
    }

    /// Turn one inner protocol on or off. File uses the file egress switch.
    pub fn set_protocol(&mut self, name: &str, on: bool) {
        match name {
            "http" => self.http = on,
            "https" => self.https = on,
            "ws" => self.ws = on,
            "wss" => self.wss = on,
            "file" => self.file = on,
            _ => {}
        }
    }

    /// Turn the HTTPS or WSS secure session on or off.
    pub fn set_security(&mut self, name: &str, on: bool) {
        match name {
            "https" => self.https_security = on,
            "wss" => self.wss_security = on,
            _ => {}
        }
    }
}

/// Choose the egress for `url`. File loads return `file`.
///
/// Sticky host is applied only when `sticky` holds a record and the policy
/// turns sticky host on. A two-argument call has no host records.
pub fn select_egress(url: &ParsedUrl, policy: &Policy) -> Result<String, TransportError> {
    select_egress_with_sticky(url, policy, None)
}

/// Choose the egress after the default map, sticky host, and host rules.
pub fn select_egress_with_sticky(
    url: &ParsedUrl,
    policy: &Policy,
    sticky: Option<&StickyHosts>,
) -> Result<String, TransportError> {
    if let Some(host) = &url.host {
        if host_blocked(host, &policy.block_hosts) {
            return Err(TransportError::ConnectionFailed("host is blocked".into()));
        }
    }

    if url.scheme == "file" {
        if !policy.protocol_on("file") {
            return Err(TransportError::ConnectionFailed(
                "file is not loaded".into(),
            ));
        }
        return Ok("file".into());
    }

    if !matches!(url.scheme.as_str(), "http" | "https" | "ws" | "wss") {
        return Err(TransportError::NotAvailable(url.scheme.clone()));
    }

    if !policy.protocol_on(&url.scheme) {
        return Err(TransportError::ConnectionFailed(format!(
            "{} is off",
            url.scheme
        )));
    }

    let mut candidate = match &url.egress {
        Some(pinned) => pinned.clone(),
        None => match default_map(policy) {
            Ok(mapped) => mapped,
            Err(error) => sticky_candidate(url, policy, sticky).ok_or(error)?,
        },
    };

    if policy.sticky_host {
        if let (Some(host), Some(sticky)) = (url.host.as_deref(), sticky) {
            if let Some(recorded) = sticky.get(host) {
                candidate = recorded.to_string();
            }
        }
    }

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

    if matches!(candidate.as_str(), "quic" | "http3") {
        candidate = "udp".into();
    }

    if !policy.loaded(&candidate) {
        return Err(TransportError::ConnectionFailed(format!(
            "{candidate} is not loaded"
        )));
    }

    Ok(candidate)
}

fn sticky_candidate(
    url: &ParsedUrl,
    policy: &Policy,
    sticky: Option<&StickyHosts>,
) -> Option<String> {
    if !policy.sticky_host {
        return None;
    }
    let host = url.host.as_deref()?;
    sticky?.get(host).map(str::to_string)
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
    fn transport_restriction_loads_only_the_named_egress() {
        let policy = Policy::from_allowed_transports(Some(&[crate::Transport::Tcp]));
        assert!(policy.tcp);
        assert!(!policy.tor);
        assert!(!policy.unix);
        assert_eq!(
            select_egress(&parse("https://example.com/"), &policy).unwrap(),
            "tcp"
        );
    }

    #[test]
    fn unix_only_restriction_matches_harbor() {
        let policy = Policy::from_allowed_transports(Some(&[crate::Transport::Unix]));
        assert!(!policy.file);
        assert!(!policy.tcp);
        assert!(!policy.tor);
        assert!(select_egress(&parse("https://example.com/"), &policy).is_err());
    }

    #[test]
    fn compass_leaves_pipe_off_and_harbor_loads_pipe() {
        assert!(!Policy::compass().pipe);
        assert!(Policy::harbor().pipe);
        assert!(select_egress(&parse("http::pipe///tmp/myapp/api"), &Policy::compass()).is_err());
        assert_eq!(
            select_egress(&parse("http::pipe///tmp/myapp/api"), &Policy::harbor()).unwrap(),
            "pipe"
        );
        let pipe_only = Policy::from_allowed_transports(Some(&[crate::Transport::NamedPipe]));
        assert!(pipe_only.pipe);
        assert!(!pipe_only.tcp);
        assert!(!pipe_only.udp);
    }

    #[test]
    fn compass_and_harbor_aliases_match_the_named_defaults() {
        assert_eq!(Policy::compass_default(), Policy::compass());
        assert_eq!(Policy::harbor_local(), Policy::harbor());
        assert!(!Policy::compass_default().udp);
        assert!(!Policy::compass_default().webrtc);
        assert!(!Policy::harbor_local().tcp);
        assert!(!Policy::harbor_local().tor);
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

    #[test]
    fn compass_defaults_sticky_host_on_and_harbor_leaves_it_off() {
        assert!(Policy::compass().sticky_host);
        assert!(!Policy::harbor().sticky_host);
        assert!(!Policy::from_allowed_transports(Some(&[crate::Transport::Unix])).sticky_host);
        assert!(
            Policy::from_allowed_transports(None).sticky_host,
            "None keeps Compass defaults, including sticky host"
        );
    }

    #[test]
    fn sticky_host_keeps_tor_after_tcp_is_turned_on() {
        let mut sticky = StickyHosts::default();
        sticky.record("example.com", "tor");
        let mut policy = Policy::compass();
        policy.tcp = true;
        assert_eq!(
            select_egress_with_sticky(&parse("https://example.com/"), &policy, Some(&sticky))
                .unwrap(),
            "tor"
        );
        policy.sticky_host = false;
        assert_eq!(
            select_egress_with_sticky(&parse("https://example.com/"), &policy, Some(&sticky))
                .unwrap(),
            "tcp"
        );
    }

    #[test]
    fn sticky_host_does_not_reopen_tcp() {
        let mut sticky = StickyHosts::default();
        sticky.record("example.com", "tcp");
        let policy = Policy::compass();
        assert!(policy.sticky_host);
        assert!(!policy.tcp);
        let error =
            select_egress_with_sticky(&parse("https://example.com/"), &policy, Some(&sticky))
                .unwrap_err();
        assert!(error.to_string().contains("tcp is not loaded"), "{error}");
    }

    #[test]
    fn pinned_udp_fails_when_udp_is_off() {
        let policy = Policy::compass();
        assert!(!policy.udp);
        let error = select_egress(&parse("https::udp//example.com/"), &policy).unwrap_err();
        assert!(error.to_string().contains("udp is not loaded"), "{error}");
        let quic = select_egress(&parse("https::quic//example.com/"), &policy).unwrap_err();
        assert!(quic.to_string().contains("udp is not loaded"), "{quic}");
    }

    #[test]
    fn pinned_udp_loads_when_udp_is_on() {
        let mut policy = Policy::compass();
        policy.udp = true;
        assert_eq!(
            select_egress(&parse("https::udp//example.com/"), &policy).unwrap(),
            "udp"
        );
        assert_eq!(
            select_egress(&parse("https::http3//example.com/"), &policy).unwrap(),
            "udp"
        );
    }

    #[test]
    fn udp_on_does_not_move_ordinary_https_off_tcp_or_tor() {
        let mut policy = Policy::compass();
        policy.udp = true;
        assert_eq!(
            select_egress(&parse("https://example.com/"), &policy).unwrap(),
            "tor"
        );
        policy.tcp = true;
        assert_eq!(
            select_egress(&parse("https://example.com/"), &policy).unwrap(),
            "tcp"
        );
    }

    #[test]
    fn compass_defaults_keep_protocols_and_security_on() {
        let policy = Policy::compass();
        assert!(policy.http);
        assert!(policy.https);
        assert!(policy.ws);
        assert!(policy.wss);
        assert!(policy.https_security);
        assert!(policy.wss_security);
        assert!(Policy::harbor().https_security);
        assert!(Policy::from_allowed_transports(None).https);
    }

    #[test]
    fn https_off_refuses_https_and_leaves_http_on() {
        let mut policy = Policy::compass();
        policy.https = false;
        let error = select_egress(&parse("https://example.com/"), &policy).unwrap_err();
        assert!(error.to_string().contains("https is off"), "{error}");
        assert_eq!(
            select_egress(&parse("http://example.com/"), &policy).unwrap(),
            "tor"
        );
        assert_eq!(
            parse("https://example.com/").scheme,
            "https",
            "turning https off does not rewrite the URL to http"
        );
    }

    #[test]
    fn tor_off_with_tcp_off_refuses_ordinary_https() {
        let mut policy = Policy::compass();
        policy.tor = false;
        assert!(!policy.tcp);
        assert!(select_egress(&parse("https://example.com/"), &policy).is_err());
        policy.tcp = true;
        assert_eq!(
            select_egress(&parse("https://example.com/"), &policy).unwrap(),
            "tcp"
        );
    }

    #[test]
    fn protocol_off_does_not_rewrite_wss_to_ws() {
        let mut policy = Policy::compass();
        policy.wss = false;
        let error = select_egress(&parse("wss://example.com/"), &policy).unwrap_err();
        assert!(error.to_string().contains("wss is off"), "{error}");
        assert_eq!(
            select_egress(&parse("ws://example.com/"), &policy).unwrap(),
            "tor"
        );
    }

    #[test]
    fn onion_host_rule_still_moves_tcp_to_tor_while_sticky_is_on() {
        let mut sticky = StickyHosts::default();
        sticky.record("example.onion", "tcp");
        let mut policy = Policy::compass();
        policy.tcp = true;
        assert_eq!(
            select_egress_with_sticky(&parse("https://example.onion/"), &policy, Some(&sticky))
                .unwrap(),
            "tor"
        );
    }
}
