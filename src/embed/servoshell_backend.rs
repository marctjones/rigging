/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Servoshell-based browser backend
//!
//! This module provides direct Servo embedding using the servoshell code.
//! Unlike servo_backend.rs (subprocess approach), this embeds Servo in-process.

use super::config::BrowserConfig;
use super::events::{BrowserEvent, EventCallback};
use super::EmbedError;
use crate::servoshell::desktop::app::App;
use crate::servoshell::desktop::event_loop::ServoShellEventLoop;
use crate::servoshell::stubs::ServoShellPreferences;
use euclid::Size2D;
use log::info;

use servo::{Opts, Preferences};

/// Run the browser using direct servoshell embedding
pub fn run_browser(
    config: BrowserConfig,
    event_callback: Option<EventCallback>,
) -> Result<(), EmbedError> {
    // Emit initialization event
    if let Some(ref cb) = event_callback {
        cb(BrowserEvent::Initialized);
    }

    info!("Initializing browser (Servoshell direct embedding)...");
    info!("Window: {}x{}", config.width, config.height);
    crate::ParsedUrl::parse(&config.url)
        .map_err(|error| EmbedError::InvalidUrl(error.to_string()))?;

    // Create servoshell preferences
    let prefs = ServoShellPreferences {
        url: Some(config.url.clone()),
        width: Some(config.width),
        height: Some(config.height),
        headless: config.headless,
        webdriver_port: None,
        webdriver_socket: config.webdriver_socket.clone(),
        exit_after_stable_image: config.screenshot_path.is_some(),
        output_image_path: config.screenshot_path.clone(),
        initial_window_size: Size2D::new(config.width, config.height),
        window_title: Some(config.title.clone()),
        device_pixel_ratio_override: None,
        screen_size_override: None,
        userscripts_directory: None,
        use_custom_connector: true, // Enable transport-aware URLs
    };

    // Install default crypto provider (required for TLS/HTTPS)
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .ok(); // Ignore error if already installed

    let policy = config.policy.clone().unwrap_or_else(|| {
        crate::Policy::from_allowed_transports(config.allowed_transports.as_deref())
    });
    crate::install_servo_network(policy).map_err(|error| {
        EmbedError::InitFailed(format!("Could not install Rigging network: {error}"))
    })?;
    crate::set_tls_trust(crate::TlsTrust {
        ignore_certificate_errors: config.ignore_certificate_errors,
        certificate_path: config.certificate_path.clone(),
    });
    crate::set_privacy_rules(
        config.fingerprint_resistance,
        config.block_third_party_cookies,
    );

    // Create Servo opts. A config dir is what makes cookies survive a relaunch.
    let mut opts = Opts::default();
    if let Some(config_dir) = config.config_dir.clone() {
        let _ = std::fs::create_dir_all(&config_dir);
        opts.config_dir = Some(config_dir);
    }
    let mut preferences = Preferences::default();
    if let Some(user_agent) = config.user_agent.clone() {
        preferences.user_agent = user_agent;
    }

    // Emit window created
    if let Some(ref cb) = event_callback {
        cb(BrowserEvent::WindowCreated { window_id: 1 });
    }

    // Create event loop
    let event_loop = if config.headless {
        ServoShellEventLoop::headless()
    } else {
        ServoShellEventLoop::headed()
    };

    // Create app
    info!("Launching servoshell");
    let mut app = App::new(opts, preferences, prefs, &event_loop);

    info!("Starting event loop...");

    // Run the event loop (this blocks until the window is closed)
    // Note: app.init() will be called automatically by winit via the resumed() callback
    event_loop.run_app(&mut app);

    // Emit close event
    if let Some(ref cb) = event_callback {
        cb(BrowserEvent::CloseRequested);
    }

    info!("Servoshell exited");
    Ok(())
}
