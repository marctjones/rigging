/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Local host table from the runner `HOST_FILE`.
//!
//! A name in that file resolves to the recorded address with no DNS query.
//! UDP DNS stays unused for those names.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
#[cfg(test)]
use std::sync::Mutex;

/// Serializes tests that set `HOST_FILE`.
#[cfg(test)]
pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Look up `host` in the file named by `HOST_FILE`.
///
/// A missing or unreadable file is a miss. The caller then uses DNS.
pub fn lookup(host: &str) -> Option<IpAddr> {
    let path = std::env::var_os("HOST_FILE")?;
    lookup_in_file(Path::new(&path), host)
}

fn lookup_in_file(path: &Path, host: &str) -> Option<IpAddr> {
    let text = std::fs::read_to_string(path).ok()?;
    lookup_in(&parse_hostsfile(&text), host)
}

/// Parse a hosts file. Later lines do not replace an earlier name.
pub fn parse_hostsfile(content: &str) -> HashMap<String, IpAddr> {
    let mut table = HashMap::new();
    for line in content.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(ip) = parts.next().and_then(|value| value.parse::<IpAddr>().ok()) else {
            continue;
        };
        for name in parts {
            if name.parse::<IpAddr>().is_ok() || name.contains(['/', ':', '%']) {
                continue;
            }
            table.entry(name.to_ascii_lowercase()).or_insert(ip);
        }
    }
    table
}

fn lookup_in(table: &HashMap<String, IpAddr>, host: &str) -> Option<IpAddr> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    table.get(&host).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn hosts_file_maps_web_platform_test() {
        let table = parse_hostsfile(
            "127.0.0.1 web-platform.test www.web-platform.test\n# comment\n127.0.0.1 not-web-platform.test\n",
        );
        assert_eq!(
            lookup_in(&table, "web-platform.test"),
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );
        assert_eq!(
            lookup_in(&table, "WWW.web-platform.test."),
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );
        assert_eq!(lookup_in(&table, "example.com"), None);
    }

    #[test]
    fn host_file_env_resolves_without_dns() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("rigging-hosts-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("hosts");
        std::fs::write(&path, "127.0.0.1 web-platform.test\n").unwrap();
        std::env::set_var("HOST_FILE", &path);
        assert_eq!(
            lookup("web-platform.test"),
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );
        std::env::remove_var("HOST_FILE");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
