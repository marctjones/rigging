/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Browser window configuration
//!
//! This module defines the configuration options for browser windows.
//! The `BrowserConfig` struct is part of the stable API.

use std::path::PathBuf;

#[cfg(feature = "servo")]
use crate::composed::ComposedConfig;
#[cfg(feature = "servo")]
use crate::types::Transport;

/// Configuration for a browser window
///
/// This struct is part of the **stable API**. Fields should not be removed,
/// only added with appropriate defaults via `#[serde(default)]`.
#[derive(Debug, Clone)]
pub struct BrowserConfig {
    /// URL to load (supports transport-aware URLs like `http::unix:///path/`)
    pub url: String,

    /// Window title
    pub title: String,

    /// Window width in pixels
    pub width: u32,

    /// Window height in pixels
    pub height: u32,

    /// Minimum window size (width, height)
    pub min_size: Option<(u32, u32)>,

    /// Maximum window size (width, height)
    pub max_size: Option<(u32, u32)>,

    /// Whether the window can be resized
    pub resizable: bool,

    /// Whether to show window decorations (title bar, borders)
    pub decorated: bool,

    /// Whether to start in fullscreen mode
    pub fullscreen: bool,

    /// Whether to enable developer tools (F12)
    pub devtools: bool,

    /// Custom user agent string (None = default Servo user agent)
    pub user_agent: Option<String>,

    /// Path to userscripts directory (optional)
    pub userscripts_dir: Option<PathBuf>,

    /// Whether to run in headless mode (no visible window)
    pub headless: bool,

    /// Path to output screenshot on exit (headless mode)
    pub screenshot_path: Option<PathBuf>,

    /// Homepage URL (for new tabs, etc.)
    pub homepage: Option<String>,

    /// Allowed transport types (None = allow all)
    #[cfg(feature = "servo")]
    pub allowed_transports: Option<Vec<Transport>>,

    /// Explicit process policy. When set, this wins over `allowed_transports`.
    #[cfg(feature = "servo")]
    pub policy: Option<crate::Policy>,

    /// Connector configuration (for Servo backend with transport-aware URLs)
    #[cfg(feature = "servo")]
    pub connector_config: Option<ComposedConfig>,

    /// Unix socket path where Rigging serves WebDriver HTTP.
    #[cfg(feature = "servo")]
    pub webdriver_socket: Option<PathBuf>,

    /// Extra PEM roots for TLS. Ordinary browsing leaves this unset.
    #[cfg(feature = "servo")]
    pub certificate_path: Option<PathBuf>,

    /// Accept the presented TLS certificate. Ordinary browsing leaves this off.
    #[cfg(feature = "servo")]
    pub ignore_certificate_errors: bool,

    /// Directory where Servo keeps cookies and related host state across launches.
    /// Unset leaves that state in memory only.
    #[cfg(feature = "servo")]
    pub config_dir: Option<PathBuf>,

    /// Apply fingerprint resistance on live page loads.
    #[cfg(feature = "servo")]
    pub fingerprint_resistance: bool,

    /// Drop third-party cookies on live page loads.
    #[cfg(feature = "servo")]
    pub block_third_party_cookies: bool,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            url: "about:blank".to_string(),
            title: "Rigging Browser".to_string(),
            width: 1024,
            height: 768,
            min_size: None,
            max_size: None,
            resizable: true,
            decorated: true,
            fullscreen: false,
            devtools: false,
            user_agent: None,
            userscripts_dir: None,
            headless: false,
            screenshot_path: None,
            homepage: None,
            #[cfg(feature = "servo")]
            allowed_transports: None,
            #[cfg(feature = "servo")]
            policy: None,
            #[cfg(feature = "servo")]
            connector_config: None,
            #[cfg(feature = "servo")]
            webdriver_socket: None,
            #[cfg(feature = "servo")]
            certificate_path: None,
            #[cfg(feature = "servo")]
            ignore_certificate_errors: false,
            #[cfg(feature = "servo")]
            config_dir: None,
            #[cfg(feature = "servo")]
            fingerprint_resistance: false,
            #[cfg(feature = "servo")]
            block_third_party_cookies: false,
        }
    }
}

impl BrowserConfig {
    /// Create a new browser config with the given URL
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            ..Default::default()
        }
    }

    /// Set window title
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Set window size
    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    /// Set minimum window size
    pub fn with_min_size(mut self, width: u32, height: u32) -> Self {
        self.min_size = Some((width, height));
        self
    }

    /// Set maximum window size
    pub fn with_max_size(mut self, width: u32, height: u32) -> Self {
        self.max_size = Some((width, height));
        self
    }

    /// Enable/disable resizing
    pub fn with_resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Enable/disable window decorations
    pub fn with_decorated(mut self, decorated: bool) -> Self {
        self.decorated = decorated;
        self
    }

    /// Enable/disable fullscreen
    pub fn with_fullscreen(mut self, fullscreen: bool) -> Self {
        self.fullscreen = fullscreen;
        self
    }

    /// Enable/disable devtools
    pub fn with_devtools(mut self, devtools: bool) -> Self {
        self.devtools = devtools;
        self
    }

    /// Set custom user agent
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    /// Set userscripts directory
    pub fn with_userscripts_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.userscripts_dir = Some(path.into());
        self
    }

    /// Enable headless mode
    pub fn with_headless(mut self, headless: bool) -> Self {
        self.headless = headless;
        self
    }

    /// Set screenshot output path (for headless mode)
    pub fn with_screenshot(mut self, path: impl Into<PathBuf>) -> Self {
        self.screenshot_path = Some(path.into());
        self.headless = true; // Screenshots imply headless
        self
    }

    /// Set homepage URL
    pub fn with_homepage(mut self, url: impl Into<String>) -> Self {
        self.homepage = Some(url.into());
        self
    }

    /// Restrict to specific transports (Servo backend only)
    #[cfg(feature = "servo")]
    pub fn with_transport_restriction(mut self, transports: Vec<Transport>) -> Self {
        self.allowed_transports = Some(transports);
        self
    }

    /// Restrict to Harbor's local transports: Unix sockets and named pipes.
    /// TCP, UDP, Tor, and file stay off.
    #[cfg(feature = "servo")]
    pub fn unix_only(mut self) -> Self {
        self.allowed_transports = Some(vec![Transport::Unix, Transport::NamedPipe]);
        self
    }

    /// Set connector configuration (Servo backend only)
    #[cfg(feature = "servo")]
    pub fn with_connector_config(mut self, config: ComposedConfig) -> Self {
        self.connector_config = Some(config);
        self
    }

    /// Install an explicit policy. Compass uses this so TCP and Tor can both be on.
    #[cfg(feature = "servo")]
    pub fn with_policy(mut self, policy: crate::Policy) -> Self {
        self.policy = Some(policy);
        self
    }

    /// Serve WebDriver HTTP on a Unix socket Rigging binds.
    #[cfg(feature = "servo")]
    pub fn with_webdriver_socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.webdriver_socket = Some(path.into());
        self
    }

    /// Trust extra PEM roots, such as the Web Platform Tests CA.
    #[cfg(feature = "servo")]
    pub fn with_certificate_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.certificate_path = Some(path.into());
        self
    }

    /// Accept the presented TLS certificate. Test runners use this.
    #[cfg(feature = "servo")]
    pub fn with_ignore_certificate_errors(mut self, ignore: bool) -> Self {
        self.ignore_certificate_errors = ignore;
        self
    }

    /// Keep cookies and related host state in `path` across launches.
    #[cfg(feature = "servo")]
    pub fn with_config_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config_dir = Some(path.into());
        self
    }

    /// Apply fingerprint resistance on live loads.
    #[cfg(feature = "servo")]
    pub fn with_fingerprint_resistance(mut self, enabled: bool) -> Self {
        self.fingerprint_resistance = enabled;
        self
    }

    /// Drop third-party cookies on live loads.
    #[cfg(feature = "servo")]
    pub fn with_block_third_party_cookies(mut self, enabled: bool) -> Self {
        self.block_third_party_cookies = enabled;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_builder() {
        let config = BrowserConfig::new("http://localhost/")
            .with_title("Test")
            .with_size(800, 600)
            .with_resizable(false)
            .with_devtools(true);

        assert_eq!(config.url, "http://localhost/");
        assert_eq!(config.title, "Test");
        assert_eq!(config.width, 800);
        assert_eq!(config.height, 600);
        assert!(!config.resizable);
        assert!(config.devtools);
    }

    #[test]
    fn test_config_defaults() {
        let config = BrowserConfig::default();
        assert_eq!(config.url, "about:blank");
        assert_eq!(config.width, 1024);
        assert_eq!(config.height, 768);
        assert!(config.resizable);
        assert!(config.decorated);
        assert!(!config.fullscreen);
        assert!(!config.devtools);
        assert!(!config.headless);
    }
}
