/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Application entry point, runs the event loop.

use std::path::Path;
use std::rc::Rc;
use std::time::Instant;
// use std::{env, fs}; // Unused currently

use log::{info, trace};
// use servo::protocol_handler::ProtocolRegistry; // TODO: Re-enable when protocols work
use servo::Opts;
use servo::Preferences;
use servo::ServoUrl;
use servo::UserScript;
use servo::{EventLoopWaker, RequestTransport, ServoBuilder};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::WindowId;

use super::event_loop::AppEvent;
use super::{headed_window, headless_window};
use crate::servoshell::desktop::event_loop::ServoShellEventLoop;
// use crate::servoshell::desktop::protocols; // TODO: Re-enable when protocols work
use crate::servoshell::desktop::tracing::trace_winit_event;
use crate::servoshell::parser::get_default_url;
use crate::servoshell::running_app_state::RunningAppState;
use crate::servoshell::stubs::ServoShellPreferences;
use crate::servoshell::window::PlatformWindow;

pub(crate) enum AppState {
    Initializing,
    Running(Rc<RunningAppState>),
    ShuttingDown,
}

#[allow(dead_code)] // Some fields unused but may be needed in future
pub struct App {
    opts: Opts,
    preferences: Preferences,
    servoshell_preferences: ServoShellPreferences,
    waker: Box<dyn EventLoopWaker>,
    event_loop_proxy: Option<EventLoopProxy<AppEvent>>,
    initial_url: ServoUrl,
    initial_transport: RequestTransport,
    initial_socket_path: Option<String>,
    t_start: Instant,
    t: Instant,
    state: AppState,
}

impl App {
    pub(crate) fn new(
        opts: Opts,
        preferences: Preferences,
        servo_shell_preferences: ServoShellPreferences,
        event_loop: &ServoShellEventLoop,
    ) -> Self {
        let (initial_url, initial_transport, initial_socket_path) =
            get_default_url(servo_shell_preferences.url.as_deref());

        let t = Instant::now();
        App {
            opts,
            preferences,
            servoshell_preferences: servo_shell_preferences,
            waker: event_loop.create_event_loop_waker(),
            event_loop_proxy: event_loop.event_loop_proxy(),
            initial_url: initial_url.clone(),
            initial_transport,
            initial_socket_path,
            t_start: t,
            t,
            state: AppState::Initializing,
        }
    }

    /// Initialize Application once event loop start running.
    pub fn init(&mut self, active_event_loop: Option<&ActiveEventLoop>) {
        // Use println! because logging isn't set up yet
        println!("\n🚀 Initializing application...");
        println!(
            "   Mode: {}",
            if active_event_loop.is_some() {
                "HEADED (GUI)"
            } else {
                "HEADLESS"
            }
        );
        println!("   Initial URL: {}", self.initial_url);

        // CRITICAL: Initialize resource reader before creating Servo
        // This allows Servo to load fonts, UA stylesheets, and other built-in resources
        println!("   Initializing resource reader...");
        crate::servoshell::resources::init();

        // TODO: Port userscripts support once API is available
        // let mut user_content_manager = UserContentManager::new();
        // for script in load_userscripts(self.servoshell_preferences.userscripts_directory.as_deref())
        //     .expect("Loading userscripts failed")
        // {
        //     user_content_manager.add_script(script);
        // }

        // TODO: Port protocol handlers once properly exposed
        // let mut protocol_registry = ProtocolRegistry::default();
        // let _ = protocol_registry.register(
        //     "urlinfo",
        //     protocols::urlinfo::UrlInfoProtocolHander::default(),
        // );
        // let _ =
        //     protocol_registry.register("servo", protocols::servo::ServoProtocolHandler::default());
        // let _ = protocol_registry.register(
        //     "resource",
        //     protocols::resource::ResourceProtocolHandler::default(),
        // );

        info!("   Building Servo...");
        let servo_builder = ServoBuilder::default()
            .opts(self.opts.clone())
            .preferences(self.preferences.clone())
            // .user_content_manager(user_content_manager)  // TODO: API changed
            // .protocol_registry(protocol_registry)  // TODO: Add back once protocols work
            .event_loop_waker(self.waker.clone());

        info!("   Creating platform window...");
        let platform_window =
            self.create_platform_window(self.initial_url.clone(), active_event_loop);
        info!("   ✓ Platform window created");

        #[cfg(feature = "webxr")]
        let servo_builder =
            servo_builder.webxr_registry(super::webxr::XrDiscoveryWebXrRegistry::new_boxed(
                platform_window.clone(),
                active_event_loop,
                &self.preferences,
            ));

        info!("   Building Servo instance...");
        let servo = servo_builder.build();
        servo.setup_logging();
        info!("   ✓ Servo built and logging configured");

        info!("   Creating running state and initial window...");
        let running_state = Rc::new(RunningAppState::new(
            servo,
            self.servoshell_preferences.clone(),
            self.waker.clone(),
            self.preferences.clone(),
        ));
        running_state.create_window(
            platform_window,
            self.initial_url.clone(),
            self.initial_transport,
            self.initial_socket_path.clone(),
        );
        info!("   ✓ Window created with initial URL");

        self.state = AppState::Running(running_state);
        if let Some(path) = crate::embed::chrome::take_control_socket() {
            crate::servoshell::control::start_control_socket(&path);
        }
        info!("✅ Application initialization complete!");
    }

    fn apply_host_commands(&self) {
        let AppState::Running(state) = &self.state else {
            return;
        };
        let commands = crate::embed::chrome::take_commands();
        if commands.is_empty() {
            return;
        }
        let Some(window) = state.windows().values().next().cloned() else {
            return;
        };
        for command in commands {
            match command {
                crate::embed::chrome::ChromeCommand::NewTab => window.open_tab(state.clone()),
                crate::embed::chrome::ChromeCommand::CloseTab => window.close_active_tab(),
                crate::embed::chrome::ChromeCommand::SelectTab(index) => window.select_tab(index),
                crate::embed::chrome::ChromeCommand::Quit => window.schedule_close(),
                crate::embed::chrome::ChromeCommand::NewIdentity => {
                    state.apply_new_identity(&window);
                }
                other => {
                    let Some(webview) = window.active_webview() else {
                        continue;
                    };
                    match other {
                        crate::embed::chrome::ChromeCommand::Navigate(url) => {
                            if let Some(servo_url) =
                                crate::embed::chrome::servo_url_for_navigation(&url)
                            {
                                crate::embed::chrome::mark_webview_load_started(webview.id());
                                webview.load(servo_url);
                            }
                        }
                        crate::embed::chrome::ChromeCommand::Back => {
                            webview.go_back(1);
                        }
                        crate::embed::chrome::ChromeCommand::Forward => {
                            webview.go_forward(1);
                        }
                        crate::embed::chrome::ChromeCommand::Reload => {
                            crate::embed::chrome::mark_webview_load_started(webview.id());
                            webview.reload();
                        }
                        crate::embed::chrome::ChromeCommand::Stop => {
                            crate::stop_active_loads();
                            crate::embed::chrome::clear_webview_load_pending(webview.id());
                            crate::embed::chrome::set_current_loading(false);
                            webview.evaluate_javascript("window.stop()", |_| {});
                        }
                        crate::embed::chrome::ChromeCommand::SetTcp(_)
                        | crate::embed::chrome::ChromeCommand::SetStickyHost(_)
                        | crate::embed::chrome::ChromeCommand::SetEgress { .. }
                        | crate::embed::chrome::ChromeCommand::SetProtocol { .. }
                        | crate::embed::chrome::ChromeCommand::SetSecurity { .. } => {
                            if crate::embed::chrome::apply_policy_command(&other) {
                                for (_, tab) in window.webviews() {
                                    crate::embed::chrome::mark_webview_load_started(tab.id());
                                    tab.reload();
                                }
                            }
                        }
                        crate::embed::chrome::ChromeCommand::NewTab
                        | crate::embed::chrome::ChromeCommand::CloseTab
                        | crate::embed::chrome::ChromeCommand::SelectTab(_)
                        | crate::embed::chrome::ChromeCommand::NewIdentity
                        | crate::embed::chrome::ChromeCommand::Quit => {}
                    }
                }
            }
        }
        window.platform_window().request_repaint(&window);
    }

    fn create_platform_window(
        &self,
        _url: ServoUrl,
        active_event_loop: Option<&ActiveEventLoop>,
    ) -> Rc<dyn PlatformWindow> {
        assert_eq!(
            self.servoshell_preferences.headless,
            active_event_loop.is_none()
        );

        if self.servoshell_preferences.headless {
            // Headless mode - no window
            headless_window::Window::new(&self.servoshell_preferences)
        } else {
            // Headed mode - create actual window
            let event_loop = active_event_loop.expect("Headed mode requires ActiveEventLoop");
            headed_window::Window::new(&self.servoshell_preferences, event_loop)
        }
    }

    pub fn pump_servo_event_loop(&mut self, active_event_loop: Option<&ActiveEventLoop>) -> bool {
        let AppState::Running(state) = &self.state else {
            trace!("⚠️  Pump called but not in Running state");
            return false;
        };
        let state = state.clone();

        trace!("🔄 Pumping Servo event loop...");
        let create_platform_window =
            |url: ServoUrl| self.create_platform_window(url, active_event_loop);
        if !state.spin_event_loop(Some(&create_platform_window)) {
            info!("🛑 Servo event loop returned false, shutting down");
            self.state = AppState::ShuttingDown;
            return false;
        }
        trace!("   ✓ Event loop pump complete");
        true
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        println!("▶️  Event loop resumed, initializing...");
        self.init(Some(event_loop));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        window_event: WindowEvent,
    ) {
        let now = Instant::now();
        trace!(
            "⚡ window_event received: {:?} for window {:?}",
            window_event,
            window_id
        );
        trace_winit_event(&window_event, window_id);
        self.t = now;

        {
            let AppState::Running(state) = &self.state else {
                trace!("   Ignoring: App not in Running state");
                return;
            };
            let window_id: u64 = window_id.into();
            if let Some(window) = state.window(window_id.into()) {
                trace!("   Dispatching to window handler");
                window.platform_window().handle_winit_window_event(
                    state.clone(),
                    &window,
                    window_event,
                );
            } else {
                trace!("   ⚠️  No window found for ID: {}", window_id);
            }
        }

        if !self.pump_servo_event_loop(Some(event_loop)) {
            event_loop.exit();
        }
        // Don't set ControlFlow here - let about_to_wait handle it
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, app_event: AppEvent) {
        {
            let AppState::Running(state) = &self.state else {
                return;
            };
            if let Some(window_id) = app_event.window_id() {
                let window_id: u64 = window_id.into();
                if let Some(window) = state.window(window_id.into()) {
                    window.platform_window().handle_winit_app_event(
                        state.clone(),
                        &window,
                        app_event,
                    );
                }
            }
        }

        if !self.pump_servo_event_loop(Some(event_loop)) {
            event_loop.exit();
        }
        // Don't set ControlFlow here - let about_to_wait handle it
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static ABOUT_TO_WAIT_COUNT: AtomicU64 = AtomicU64::new(0);
        let count = ABOUT_TO_WAIT_COUNT.fetch_add(1, Ordering::Relaxed);
        if count % 1000 == 0 {
            eprintln!("[ABOUT_TO_WAIT] Called #{} times", count + 1);
        }

        // Continuously pump Servo's event loop to run compositor and process rendering
        if !self.pump_servo_event_loop(Some(event_loop)) {
            event_loop.exit();
            return;
        }

        self.apply_host_commands();

        // Request redraws for all windows to keep rendering continuously
        if let AppState::Running(state) = &self.state {
            for (_id, window) in state.windows().iter() {
                window.platform_window().request_repaint(window);
            }
        }

        // Keep the event loop running to continuously update
        event_loop.set_control_flow(ControlFlow::Poll);
    }
}

#[allow(dead_code)] // Will be used when userscripts support is re-enabled
fn load_userscripts(userscripts_directory: Option<&Path>) -> std::io::Result<Vec<UserScript>> {
    let mut userscripts = Vec::new();
    if let Some(userscripts_directory) = &userscripts_directory {
        let mut files = std::fs::read_dir(userscripts_directory)?
            .map(|e| e.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?;
        files.sort_unstable();
        for file in files {
            userscripts.push(UserScript::new(std::fs::read_to_string(&file)?, Some(file)));
        }
    }
    Ok(userscripts)
}
