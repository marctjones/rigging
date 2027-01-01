/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Browser builder
//!
//! This module provides the `BrowserBuilder` for constructing and running
//! browser instances. This is the main entry point for embedding Servo.

use super::backend;
use super::config::BrowserConfig;
use super::events::{BrowserEvent, EventCallback};
use super::EmbedError;
use log::{debug, info};

/// Builder for creating and running browser instances
///
/// This is the main entry point for embedding Servo in applications.
/// Use the builder pattern to configure the browser, then call `run()`
/// to start the event loop.
///
/// # Example
///
/// ```rust,ignore
/// use rigging::embed::{BrowserBuilder, BrowserConfig};
///
/// BrowserBuilder::new()
///     .config(BrowserConfig::new("http://localhost/"))
///     .on_event(|event| println!("Event: {:?}", event))
///     .run()?;
/// ```
pub struct BrowserBuilder {
    config: BrowserConfig,
    event_callback: Option<EventCallback>,
    #[cfg(feature = "servo")]
    host_chrome: Option<Box<dyn super::chrome::HostChrome>>,
    #[cfg(feature = "servo")]
    control_socket: Option<std::path::PathBuf>,
}

impl Default for BrowserBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserBuilder {
    /// Create a new browser builder with default configuration
    pub fn new() -> Self {
        Self {
            config: BrowserConfig::default(),
            event_callback: None,
            #[cfg(feature = "servo")]
            host_chrome: None,
            #[cfg(feature = "servo")]
            control_socket: None,
        }
    }

    /// Set the browser configuration
    pub fn config(mut self, config: BrowserConfig) -> Self {
        self.config = config;
        self
    }

    /// Set the URL to load
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.config.url = url.into();
        self
    }

    /// Set the window title
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.config.title = title.into();
        self
    }

    /// Set the window size
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.config.width = width;
        self.config.height = height;
        self
    }

    /// Enable headless mode
    pub fn headless(mut self) -> Self {
        self.config.headless = true;
        self
    }

    /// Set event callback
    ///
    /// The callback will be invoked for all browser events.
    /// Only one callback can be set; calling this multiple times
    /// will replace the previous callback.
    pub fn on_event<F>(mut self, callback: F) -> Self
    where
        F: Fn(BrowserEvent) + Send + 'static,
    {
        self.event_callback = Some(Box::new(callback));
        self
    }

    /// Draw a host toolbar above the page. Compass uses this for the TCP switch.
    #[cfg(feature = "servo")]
    pub fn host_chrome(mut self, chrome: Box<dyn super::chrome::HostChrome>) -> Self {
        self.host_chrome = Some(chrome);
        self
    }

    /// Accept live commands on a Unix socket while the window stays open.
    #[cfg(feature = "servo")]
    pub fn control_socket(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.control_socket = Some(path.into());
        self
    }

    /// Build and run the browser
    ///
    /// This method blocks until the browser window is closed.
    /// It will:
    /// 1. Initialize the Servo engine
    /// 2. Create a window with the specified configuration
    /// 3. Load the specified URL
    /// 4. Run the event loop
    /// 5. Return when the window is closed
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - Servo is not available (feature not enabled)
    /// - Window creation fails
    /// - URL loading fails
    /// - Event loop encounters an error
    pub fn run(self) -> Result<(), EmbedError> {
        info!("Starting browser");
        debug!("Browser window {}x{}", self.config.width, self.config.height);

        // Validate configuration
        self.validate_config()?;

        #[cfg(feature = "servo")]
        {
            if let Some(chrome) = self.host_chrome {
                super::chrome::install_host_chrome(chrome);
            }
            if let Some(path) = self.control_socket {
                super::chrome::install_control_socket(path);
            }
        }

        // Run the backend implementation
        backend::run_browser(self.config, self.event_callback)
    }

    /// Validate the configuration before running
    fn validate_config(&self) -> Result<(), EmbedError> {
        let parsed = crate::ParsedUrl::parse(&self.config.url)
            .map_err(|error| EmbedError::InvalidUrl(error.to_string()))?;
        if let Some(egress) = parsed.egress.as_deref() {
            for part in egress.split('+') {
                if !matches!(
                    part,
                    "tcp" | "tor" | "unix" | "pipe" | "udp" | "quic" | "http3"
                ) {
                    return Err(EmbedError::InvalidUrl(format!("unknown transport {part}")));
                }
            }
        }

        // Check window size is reasonable
        if self.config.width == 0 || self.config.height == 0 {
            return Err(EmbedError::WindowFailed(
                "Window size cannot be zero".into(),
            ));
        }

        // Validate min/max size constraints
        if let (Some((min_w, min_h)), Some((max_w, max_h))) =
            (self.config.min_size, self.config.max_size)
        {
            if min_w > max_w || min_h > max_h {
                return Err(EmbedError::WindowFailed(
                    "Minimum size cannot exceed maximum size".into(),
                ));
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builder_defaults() {
        let builder = BrowserBuilder::new();
        assert_eq!(builder.config.url, "about:blank");
        assert_eq!(builder.config.width, 1024);
        assert_eq!(builder.config.height, 768);
    }

    #[test]
    fn test_builder_chain() {
        let builder = BrowserBuilder::new()
            .url("http://localhost/")
            .title("Test")
            .size(800, 600)
            .headless();

        assert_eq!(builder.config.url, "http://localhost/");
        assert_eq!(builder.config.title, "Test");
        assert_eq!(builder.config.width, 800);
        assert_eq!(builder.config.height, 600);
        assert!(builder.config.headless);
    }

    #[test]
    fn test_validate_empty_url() {
        let builder = BrowserBuilder::new().url("");
        let result = builder.validate_config();
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_extended_unix_url() {
        let builder = BrowserBuilder::new().url("http::unix///tmp/app.sock/api");
        assert!(builder.validate_config().is_ok());
    }

    #[test]
    fn test_validate_unknown_transport() {
        let builder = BrowserBuilder::new().url("http::unknown//example.com/");
        assert!(builder.validate_config().is_err());
    }

    #[test]
    fn test_validate_pinned_udp_url() {
        let builder = BrowserBuilder::new().url("https::udp//127.0.0.1/");
        assert!(builder.validate_config().is_ok());
        let quic = BrowserBuilder::new().url("https::http3//example.com/");
        assert!(quic.validate_config().is_ok());
    }

    #[test]
    fn test_validate_zero_size() {
        let builder = BrowserBuilder::new().size(0, 600);
        let result = builder.validate_config();
        assert!(result.is_err());
    }
}
