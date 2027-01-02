/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Line-oriented control socket for a running window.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::thread;

use crate::embed::chrome::{self, ChromeCommand};

pub(crate) fn start_control_socket(path: &Path) {
    let _ = std::fs::remove_file(path);
    let listener = match UnixListener::bind(path) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("control socket bind failed: {error}");
            return;
        }
    };
    if let Err(error) = listener.set_nonblocking(true) {
        eprintln!("control socket nonblocking failed: {error}");
        return;
    }
    thread::spawn(move || loop {
        match listener.accept() {
            Ok((stream, _)) => handle_client(stream),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => break,
        }
    });
}

fn handle_client(stream: UnixStream) {
    let mut writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return,
    };
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "status" {
            let policy = crate::current_policy().unwrap_or_else(crate::Policy::compass);
            let counts = crate::egress_counts();
            let title = crate::embed::chrome::current_title();
            let report = crate::committed_load();
            let egress = report
                .as_ref()
                .map(|load| load.egress.as_str())
                .unwrap_or("");
            let stored = report
                .as_ref()
                .map(|load| load.stored_url.replace(' ', "_"))
                .unwrap_or_default();
            let chrome = report
                .as_ref()
                .map(|load| load.chrome_url.replace(' ', "_"))
                .unwrap_or_default();
            let view = crate::embed::chrome::current_chrome_url().replace(' ', "_");
            let hover = crate::embed::chrome::current_hover_chrome().replace(' ', "_");
            let hover_egress = crate::embed::chrome::current_hover_egress();
            let load_error = crate::last_load_failure()
                .map(|failure| failure.chrome_line().replace(' ', "_"))
                .unwrap_or_default();
            #[cfg(feature = "tor")]
            let tor_line = crate::tor_status().line();
            #[cfg(not(feature = "tor"))]
            let tor_line = String::new();
            let _ = writeln!(
                writer,
                "tcp={} tor={} udp={} sticky={} fetches_tcp={} fetches_tor={} egress={} chrome={} stored={} view={} hover={} hover_egress={} title={} load_error={} loading={} can_go_back={} can_go_forward={} tabs={} active_tab={} file={} unix={} pipe={} webrtc={} http={} https={} ws={} wss={} https_security={} wss_security={} {}",
                policy.tcp as u8,
                policy.tor as u8,
                policy.udp as u8,
                policy.sticky_host as u8,
                counts.tcp,
                counts.tor,
                egress,
                chrome,
                stored,
                view,
                hover,
                hover_egress,
                title.replace(' ', "_"),
                load_error,
                crate::embed::chrome::current_loading() as u8,
                crate::embed::chrome::current_can_go_back() as u8,
                crate::embed::chrome::current_can_go_forward() as u8,
                crate::embed::chrome::current_tab_count(),
                crate::embed::chrome::current_active_tab(),
                policy.file as u8,
                policy.unix as u8,
                policy.pipe as u8,
                policy.webrtc as u8,
                policy.http as u8,
                policy.https as u8,
                policy.ws as u8,
                policy.wss as u8,
                policy.https_security as u8,
                policy.wss_security as u8,
                tor_line,
            );
            continue;
        }
        if line == "tor status" {
            #[cfg(feature = "tor")]
            {
                let _ = writeln!(writer, "{}", crate::tor_status().line());
            }
            #[cfg(not(feature = "tor"))]
            {
                let _ = writeln!(writer, "error tor is not loaded");
            }
            continue;
        }
        if line == "new identity" {
            chrome::push_commands(vec![ChromeCommand::NewIdentity]);
            let _ = writeln!(writer, "ok");
            continue;
        }
        if let Some(rest) = line.strip_prefix("resolve ") {
            let mut parts = rest.splitn(2, ' ');
            let base = parts.next().unwrap_or("").trim();
            let href = parts.next().unwrap_or("").trim();
            match crate::resolve_link(base, href) {
                Ok(link) => {
                    let _ = writeln!(
                        writer,
                        "egress={} chrome={} stored={}",
                        link.egress,
                        link.chrome_url.replace(' ', "_"),
                        link.stored_url.replace(' ', "_")
                    );
                }
                Err(error) => {
                    let _ = writeln!(writer, "error {error}");
                }
            }
            continue;
        }
        if line == "reset" {
            crate::reset_egress_counts();
            let _ = writeln!(writer, "ok");
            continue;
        }
        if let Some(command) = parse_command(line) {
            chrome::push_commands(vec![command]);
            let _ = writeln!(writer, "ok");
        } else {
            let _ = writeln!(writer, "error unknown command");
        }
    }
}

fn parse_command(line: &str) -> Option<ChromeCommand> {
    if let Some(url) = line.strip_prefix("navigate ") {
        return Some(ChromeCommand::Navigate(url.trim().to_string()));
    }
    if let Some(index) = line.strip_prefix("selecttab ") {
        return index.trim().parse().ok().map(ChromeCommand::SelectTab);
    }
    match line {
        "back" => Some(ChromeCommand::Back),
        "forward" => Some(ChromeCommand::Forward),
        "reload" => Some(ChromeCommand::Reload),
        "stop" => Some(ChromeCommand::Stop),
        "newtab" => Some(ChromeCommand::NewTab),
        "closetab" => Some(ChromeCommand::CloseTab),
        "tcp on" => Some(ChromeCommand::SetTcp(true)),
        "tcp off" => Some(ChromeCommand::SetTcp(false)),
        "sticky on" => Some(ChromeCommand::SetStickyHost(true)),
        "sticky off" => Some(ChromeCommand::SetStickyHost(false)),
        "quit" => Some(ChromeCommand::Quit),
        "new identity" => Some(ChromeCommand::NewIdentity),
        other => parse_switch(other),
    }
}

fn parse_switch(line: &str) -> Option<ChromeCommand> {
    let (name, state) = line.rsplit_once(' ')?;
    let on = match state {
        "on" => true,
        "off" => false,
        _ => return None,
    };
    if let Some(protocol) = name.strip_suffix(" security") {
        if matches!(protocol, "https" | "wss") {
            return Some(ChromeCommand::SetSecurity {
                name: protocol.to_string(),
                on,
            });
        }
        return None;
    }
    if matches!(name, "http" | "https" | "ws" | "wss") {
        return Some(ChromeCommand::SetProtocol {
            name: name.to_string(),
            on,
        });
    }
    if matches!(
        name,
        "file" | "tor" | "unix" | "pipe" | "tcp" | "udp" | "webrtc"
    ) {
        return Some(ChromeCommand::SetEgress {
            name: name.to_string(),
            on,
        });
    }
    None
}

#[cfg(all(test, feature = "servo"))]
mod tests {
    use super::parse_command;
    use crate::embed::chrome::ChromeCommand;

    #[test]
    fn parses_forward_as_a_history_command() {
        assert!(matches!(
            parse_command("forward"),
            Some(ChromeCommand::Forward)
        ));
        assert!(matches!(parse_command("back"), Some(ChromeCommand::Back)));
        assert!(matches!(parse_command("stop"), Some(ChromeCommand::Stop)));
        assert!(matches!(
            parse_command("newtab"),
            Some(ChromeCommand::NewTab)
        ));
        assert!(matches!(
            parse_command("closetab"),
            Some(ChromeCommand::CloseTab)
        ));
        assert!(matches!(
            parse_command("selecttab 1"),
            Some(ChromeCommand::SelectTab(1))
        ));
    }

    #[test]
    fn parses_egress_protocol_and_security_switches() {
        assert!(matches!(
            parse_command("tor off"),
            Some(ChromeCommand::SetEgress { name, on }) if name == "tor" && !on
        ));
        assert!(matches!(
            parse_command("https off"),
            Some(ChromeCommand::SetProtocol { name, on }) if name == "https" && !on
        ));
        assert!(matches!(
            parse_command("https security off"),
            Some(ChromeCommand::SetSecurity { name, on }) if name == "https" && !on
        ));
        assert!(matches!(
            parse_command("tcp off"),
            Some(ChromeCommand::SetTcp(false))
        ));
    }
}
