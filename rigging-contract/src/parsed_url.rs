/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Extended URL parser.
//!
//! A standard URL keeps its usual meaning and omits egress. A pinned URL adds
//! egress and nothing else:
//!
//! ```text
//! https://example.com/path
//! https::tor//example.com/path
//! http::unix///tmp/app.sock/api
//! ```
//!
//! `///` means the host is absent. The parser does not split a Unix or pipe path.

use crate::error::NetError;

/// One parsed URL. Every egress receives this whole value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    /// Original spelling the parser received.
    pub original: String,
    pub scheme: String,
    /// Pinned egress, or absent when policy must fill it.
    pub egress: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Absent when the URL used an empty authority, as in `file:///` or `http::unix///`.
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl ParsedUrl {
    /// Parse a standard or extended URL.
    pub fn parse(input: &str) -> Result<Self, NetError> {
        let original = input.trim();
        if original.is_empty() {
            return Err(invalid("URL cannot be empty"));
        }

        // WHATWG parsers turn `http::unix///path` into `http:unix///path`.
        let normalized = restore_extended_form(original);
        let input = normalized.as_str();

        let mut parsed = if let Some(rest) = input.strip_prefix("tor://") {
            let mut parsed = Self::parse_standard(&format!("https://{rest}"))?;
            parsed.egress = Some("tor".into());
            parsed
        } else {
            let Some(scheme_end) = input.find(':') else {
                return Err(invalid("URL is missing a scheme"));
            };
            let scheme_raw = &input[..scheme_end];
            if scheme_raw.is_empty() || scheme_raw.contains('/') {
                return Err(invalid("URL scheme is invalid"));
            }

            // Alias: https+tor://example.com/path
            if let Some((scheme, egress)) = scheme_raw.split_once('+') {
                if scheme.is_empty() || egress.is_empty() || egress.contains('+') {
                    return Err(invalid("egress alias is invalid"));
                }
                let rest = &input[scheme_end + 1..];
                let standard = format!("{scheme}:{rest}");
                let mut parsed = Self::parse_standard(&standard)?;
                parsed.egress = Some(egress.to_ascii_lowercase());
                parsed
            } else {
                let rest = &input[scheme_end + 1..];
                if let Some(explicit) = rest.strip_prefix(':') {
                    Self::parse_pinned(scheme_raw, explicit)?
                } else {
                    Self::parse_standard(input)?
                }
            }
        };
        parsed.original = original.to_string();
        Ok(parsed)
    }

    /// Resolve `input` against this URL. A relative reference keeps a pinned egress.
    pub fn join(&self, input: &str) -> Result<Self, NetError> {
        let input = input.trim();
        if input.is_empty() {
            return Ok(self.clone());
        }
        if input.starts_with('#') {
            let mut next = self.clone();
            next.fragment = Some(input[1..].to_string());
            next.original = next.serialize();
            return Ok(next);
        }
        if has_scheme(input) {
            return Self::parse(input);
        }

        let mut next = self.clone();
        let (without_fragment, fragment) = split_fragment(input);
        let (path_part, query) = split_query(without_fragment);
        next.fragment = fragment.map(str::to_string);
        if let Some(query) = query {
            next.query = Some(query.to_string());
        } else if !path_part.is_empty() {
            next.query = None;
        }

        if path_part.starts_with("//") {
            let rebuilt = format!("{}:{}", self.scheme, path_part);
            let mut absolute = Self::parse_standard(&rebuilt)?;
            absolute.egress = self.egress.clone();
            absolute.fragment = next.fragment;
            if query.is_some() {
                absolute.query = next.query;
            }
            absolute.original = absolute.serialize();
            return Ok(absolute);
        }

        if path_part.starts_with('/') {
            next.path = path_part.to_string();
            next.original = next.serialize();
            return Ok(next);
        }

        if path_part.is_empty() {
            next.original = next.serialize();
            return Ok(next);
        }

        let base_dir = match self.path.rfind('/') {
            Some(index) => &self.path[..=index],
            None => "/",
        };
        next.path = normalize_path(&format!("{base_dir}{path_part}"));
        next.original = next.serialize();
        Ok(next)
    }

    /// Standard form. A mapped egress is not written.
    pub fn serialize_standard(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.scheme);
        out.push(':');
        if self.host.is_some() || self.username.is_some() || self.port.is_some() || self.scheme != "file"
        {
            out.push_str("//");
            if let Some(user) = &self.username {
                out.push_str(user);
                if let Some(password) = &self.password {
                    out.push(':');
                    out.push_str(password);
                }
                out.push('@');
            }
            if let Some(host) = &self.host {
                out.push_str(host);
            }
            if let Some(port) = self.port {
                out.push(':');
                out.push_str(&port.to_string());
            }
        } else {
            out.push_str("//");
        }
        if self.path.is_empty() {
            if self.host.is_some() {
                out.push('/');
            }
        } else {
            out.push_str(&self.path);
        }
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            out.push('#');
            out.push_str(fragment);
        }
        out
    }

    /// Pinned form when egress is present; otherwise the standard form.
    pub fn serialize(&self) -> String {
        let Some(egress) = &self.egress else {
            return self.serialize_standard();
        };
        let standard = self.serialize_standard();
        let prefix = format!("{}:", self.scheme);
        let rest = standard.strip_prefix(&prefix).unwrap_or(&standard);
        format!("{}::{}{}", self.scheme, egress, rest)
    }

    fn parse_pinned(scheme: &str, explicit: &str) -> Result<Self, NetError> {
        let Some((egress, authority)) = explicit.split_once("//") else {
            return Err(invalid("extended URL is missing // after the transport"));
        };
        if egress.is_empty() || egress.contains('/') {
            return Err(invalid("extended URL transport is invalid"));
        }
        let mut parsed = if authority.starts_with('/') {
            // `scheme::unix///path` has an empty authority. The url crate would
            // treat the first path segment as a host, so parse the path here.
            let (without_fragment, fragment) = split_fragment(authority);
            let (path, query) = split_query(without_fragment);
            Self {
                original: String::new(),
                scheme: scheme.to_string(),
                egress: None,
                username: None,
                password: None,
                host: None,
                port: None,
                path: path.to_string(),
                query: query.map(str::to_string),
                fragment: fragment.map(str::to_string),
            }
        } else {
            let standard = format!("{scheme}://{authority}");
            Self::parse_standard(&standard)?
        };
        parsed.egress = Some(egress.to_ascii_lowercase());
        Ok(parsed)
    }

    fn parse_standard(input: &str) -> Result<Self, NetError> {
        let url = url::Url::parse(input).map_err(|error| invalid(&error.to_string()))?;
        let host = match url.host() {
            Some(url::Host::Domain(domain)) => Some(domain.to_string()),
            Some(url::Host::Ipv4(addr)) => Some(addr.to_string()),
            Some(url::Host::Ipv6(addr)) => Some(addr.to_string()),
            None => None,
        };
        // An empty host with a present authority is still absent.
        let host = host.filter(|value| !value.is_empty());
        Ok(Self {
            original: input.to_string(),
            scheme: url.scheme().to_string(),
            egress: None,
            username: empty_to_none(url.username()),
            password: url.password().map(str::to_string),
            host,
            port: url.port(),
            path: url.path().to_string(),
            query: url.query().map(str::to_string),
            fragment: url.fragment().map(str::to_string),
        })
    }
}

fn restore_extended_form(input: &str) -> String {
    // `http:unix///tmp` is the WHATWG spelling of `http::unix///tmp`.
    let Some(scheme_end) = input.find(':') else {
        return input.to_string();
    };
    let rest = &input[scheme_end + 1..];
    if rest.starts_with(':') || rest.starts_with("//") || rest.starts_with('/') {
        return input.to_string();
    }
    if let Some((maybe_egress, _)) = rest.split_once("//") {
        if !maybe_egress.is_empty()
            && maybe_egress
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '+' || ch == '-')
        {
            return format!("{}::{}", &input[..scheme_end], rest);
        }
    }
    input.to_string()
}

fn has_scheme(input: &str) -> bool {
    let Some(index) = input.find(':') else {
        return false;
    };
    let scheme = &input[..index];
    !scheme.is_empty()
        && scheme
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '+' || ch == '-' || ch == '.')
        && !input[..index].contains('/')
}

fn split_fragment(input: &str) -> (&str, Option<&str>) {
    match input.split_once('#') {
        Some((head, fragment)) => (head, Some(fragment)),
        None => (input, None),
    }
}

fn split_query(input: &str) -> (&str, Option<&str>) {
    match input.split_once('?') {
        Some((head, query)) => (head, Some(query)),
        None => (input, None),
    }
}

fn normalize_path(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            parts.pop();
            continue;
        }
        parts.push(part);
    }
    format!("/{}", parts.join("/"))
}

fn empty_to_none(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn invalid(message: &str) -> NetError {
    NetError::InvalidUrl(message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_https_omits_egress() {
        let url = ParsedUrl::parse("https://example.com/path?q=1#frag").unwrap();
        assert_eq!(url.scheme, "https");
        assert_eq!(url.egress, None);
        assert_eq!(url.host.as_deref(), Some("example.com"));
        assert_eq!(url.path, "/path");
        assert_eq!(url.query.as_deref(), Some("q=1"));
        assert_eq!(url.fragment.as_deref(), Some("frag"));
        assert_eq!(url.serialize(), "https://example.com/path?q=1#frag");
        assert_eq!(url.original, "https://example.com/path?q=1#frag");
    }

    #[test]
    fn unix_triple_slash_means_host_absent() {
        let url = ParsedUrl::parse("http::unix///tmp/app.sock/api/v1").unwrap();
        assert_eq!(url.scheme, "http");
        assert_eq!(url.egress.as_deref(), Some("unix"));
        assert_eq!(url.host, None);
        assert_eq!(url.path, "/tmp/app.sock/api/v1");
    }

    #[test]
    fn unix_host_is_not_a_socket_split() {
        let url = ParsedUrl::parse("http::unix//run/app.sock/api/v1").unwrap();
        assert_eq!(url.host.as_deref(), Some("run"));
        assert_eq!(url.path, "/app.sock/api/v1");
    }

    #[test]
    fn tor_aliases_pin_the_same_egress() {
        let canonical = ParsedUrl::parse("https::tor//example.com/path").unwrap();
        let plus = ParsedUrl::parse("https+tor://example.com/path").unwrap();
        let tor = ParsedUrl::parse("tor://example.com/path").unwrap();
        for url in [&canonical, &plus, &tor] {
            assert_eq!(url.scheme, "https");
            assert_eq!(url.egress.as_deref(), Some("tor"));
            assert_eq!(url.host.as_deref(), Some("example.com"));
            assert_eq!(url.path, "/path");
        }
    }

    #[test]
    fn host_unix_plus_ssh_is_not_a_chain() {
        let url = ParsedUrl::parse("http://unix+ssh/").unwrap();
        assert_eq!(url.egress, None);
        assert_eq!(url.host.as_deref(), Some("unix+ssh"));
    }

    #[test]
    fn chain_order_is_preserved() {
        let ssh = ParsedUrl::parse("http::ssh+unix//bastion.example/var/run/app.sock").unwrap();
        let unix = ParsedUrl::parse("http::unix+ssh//bastion.example/var/run/app.sock").unwrap();
        assert_eq!(ssh.egress.as_deref(), Some("ssh+unix"));
        assert_eq!(unix.egress.as_deref(), Some("unix+ssh"));
    }

    #[test]
    fn relative_reference_keeps_pinned_egress() {
        let base = ParsedUrl::parse("http::unix///tmp/app.sock/dir/page").unwrap();
        let next = base.join("other").unwrap();
        assert_eq!(next.egress.as_deref(), Some("unix"));
        assert_eq!(next.host, None);
        assert_eq!(next.path, "/tmp/app.sock/dir/other");
    }

    #[test]
    fn standard_base_stays_unpinned() {
        let base = ParsedUrl::parse("https://example.com/dir/page").unwrap();
        let next = base.join("other").unwrap();
        assert_eq!(next.egress, None);
        assert_eq!(next.path, "/dir/other");
    }

    #[test]
    fn whatwg_parser_rejects_hostless_http_unix_url() {
        assert!(url::Url::parse("http::unix///tmp/app.sock/api").is_err());
        let url = ParsedUrl::parse("http::unix///tmp/app.sock/api").unwrap();
        assert_eq!(url.egress.as_deref(), Some("unix"));
        assert_eq!(url.host, None);
        assert_eq!(url.path, "/tmp/app.sock/api");
    }

    #[test]
    fn pipe_url_keeps_host_and_path() {
        let named = ParsedUrl::parse("http::pipe//myapp/api").unwrap();
        assert_eq!(named.egress.as_deref(), Some("pipe"));
        assert_eq!(named.host.as_deref(), Some("myapp"));
        assert_eq!(named.path, "/api");
        let path = ParsedUrl::parse("http::pipe///tmp/rigging-pipe/api").unwrap();
        assert_eq!(path.host, None);
        assert_eq!(path.path, "/tmp/rigging-pipe/api");
    }
}
