/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Shared state and methods for desktop and EGL implementations.

use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crossbeam_channel::{Receiver, Sender};
use euclid::Rect;
use image::{DynamicImage, ImageFormat, RgbaImage};
use log::{error, info, warn};
use servo::pref;
use servo::CSSPixel;
use servo::GenericSender;
use servo::ServoUrl;
use servo::WebViewId;
use servo::{
    AllowOrDenyRequest,
    AuthenticationRequest,
    EmbedderControl,
    EmbedderControlId,
    EventLoopWaker,
    // GamepadHapticEffectType not exported in current Servo
    InputEvent,
    InputEventId,
    InputEventResult,
    JSValue,
    LoadStatus,
    MediaSessionEvent,
    PermissionRequest,
    ScreenshotCaptureError,
    Servo,
    ServoDelegate,
    ServoError,
    TraversalId,
    WebDriverCommandMsg,
    WebDriverJSResult,
    WebDriverScriptCommand,
    WebDriverSenders,
    WebView,
    WebViewDelegate,
};
use servo::{DeviceIntPoint, DeviceIntSize};

// TODO: Re-enable these modules as they are ported from servoshell
use crate::servoshell::stubs::{GamepadSupport, ServoShellPreferences};
use crate::servoshell::webdriver::WebDriverEmbedderControls;
use crate::servoshell::window::{PlatformWindow, ServoShellWindow, ServoShellWindowId};

#[derive(Default)]
pub struct WebViewCollection {
    /// List of top-level browsing contexts.
    /// Modified by EmbedderMsg::WebViewOpened and EmbedderMsg::WebViewClosed,
    /// and we exit if it ever becomes empty.
    webviews: HashMap<WebViewId, WebView>,

    /// The order in which the webviews were created.
    pub(crate) creation_order: Vec<WebViewId>,

    /// The [`WebView`] that is currently active. This is the [`WebView`] that is shown and has
    /// input focus.
    active_webview_id: Option<WebViewId>,
}

#[allow(dead_code)] // Some methods unused but preserved from servoshell API
impl WebViewCollection {
    pub fn add(&mut self, webview: WebView) {
        let id = webview.id();
        self.creation_order.push(id);
        self.webviews.insert(id, webview);
    }

    /// Removes a webview from the collection by [`WebViewId`]. If the removed [`WebView`] was the active
    /// [`WebView`] then the next newest [`WebView`] will be activated.
    pub fn remove(&mut self, id: WebViewId) -> Option<WebView> {
        self.creation_order.retain(|&webview_id| webview_id != id);
        let removed_webview = self.webviews.remove(&id);

        if self.active_webview_id == Some(id) {
            self.active_webview_id = None;
            if let Some(newest) = self.creation_order.last() {
                self.activate_webview(*newest);
            }
        }

        removed_webview
    }

    pub fn get(&self, id: WebViewId) -> Option<&WebView> {
        self.webviews.get(&id)
    }

    pub fn contains(&self, id: WebViewId) -> bool {
        self.webviews.contains_key(&id)
    }

    pub fn active(&self) -> Option<&WebView> {
        self.active_webview_id.and_then(|id| self.webviews.get(&id))
    }

    pub fn active_id(&self) -> Option<WebViewId> {
        self.active_webview_id
    }

    /// Gets a reference to the most recently created webview, if any.
    pub fn newest(&self) -> Option<&WebView> {
        self.creation_order
            .last()
            .and_then(|id| self.webviews.get(id))
    }

    pub fn all_in_creation_order(&self) -> impl Iterator<Item = (WebViewId, &WebView)> {
        self.creation_order
            .iter()
            .filter_map(move |id| self.webviews.get(id).map(|webview| (*id, webview)))
    }

    /// Returns an iterator over all webview references (in arbitrary order).
    pub fn values(&self) -> impl Iterator<Item = &WebView> {
        self.webviews.values()
    }

    /// Returns true if the collection contains no webviews.
    pub fn is_empty(&self) -> bool {
        self.webviews.is_empty()
    }

    pub(crate) fn activate_webview(&mut self, id_to_activate: WebViewId) {
        assert!(self.creation_order.contains(&id_to_activate));

        self.active_webview_id = Some(id_to_activate);
        for (webview_id, webview) in self.all_in_creation_order() {
            if id_to_activate == webview_id {
                webview.show();
                webview.set_focused(true);
            } else {
                webview.hide();
                webview.set_focused(false);
            }
        }
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn activate_webview_by_index(&mut self, index: usize) {
        self.activate_webview(
            *self
                .creation_order
                .get(index)
                .expect("Tried to activate an unknown WebView"),
        );
    }
}

#[allow(dead_code)] // Some fields unused but preserved from servoshell API
pub(crate) struct RunningAppState {
    /// Gamepad support, which may be `None` if it failed to initialize.
    gamepad_support: RefCell<Option<GamepadSupport>>,

    /// The [`WebDriverSenders`] used to reply to pending WebDriver requests.
    pub(crate) webdriver_senders: RefCell<WebDriverSenders>,

    /// When running in WebDriver mode, [`WebDriverEmbedderControls`] is a virtual container
    /// for all embedder controls. This overrides the normal behavior where these controls
    /// are shown in the GUI or not processed at all in headless mode.
    pub(crate) webdriver_embedder_controls: RefCell<WebDriverEmbedderControls>,

    /// A [`HashMap`] of pending WebDriver events. It is the WebDriver embedder's responsibility
    /// to inform the WebDriver server when the event has been fully handled. This map is used
    /// to report back to WebDriver when that happens.
    pub(crate) pending_webdriver_events: RefCell<HashMap<InputEventId, Sender<()>>>,

    /// A [`Receiver`] for receiving commands from a running WebDriver server, if WebDriver
    /// was enabled.
    pub(crate) webdriver_receiver: Option<Receiver<WebDriverCommandMsg>>,

    /// servoshell specific preferences created during startup of the application.
    pub(crate) servoshell_preferences: ServoShellPreferences,

    /// A handle to the Servo instance.
    pub(crate) servo: Servo,

    /// Fingerprint script installed on each document when the host asked for it.
    pub(crate) user_content_manager: Option<std::rc::Rc<servo::UserContentManager>>,

    /// Whether or not the application has achieved stable image output. This is used
    /// for the `exit_after_stable_image` option.
    pub(crate) achieved_stable_image: Rc<Cell<bool>>,

    /// Whether or not program exit has been triggered. This means that all windows
    /// will be destroyed and shutdown will start at the end of the current event loop.
    exit_scheduled: Rc<Cell<bool>>,

    /// After a new identity, keep the cookie jar empty until late writes settle.
    cookie_clear_until: Cell<Option<std::time::Instant>>,

    /// The set of [`ServoShellWindow`]s that currently exist for this instance of servoshell.
    // This is the last field of the struct to ensure that windows are dropped *after* all
    // other references to the relevant rendering contexts have been destroyed.
    // See https://github.com/servo/servo/issues/36711.
    windows: RefCell<HashMap<ServoShellWindowId, Rc<ServoShellWindow>>>,
}

impl Drop for RunningAppState {
    fn drop(&mut self) {
        // TODO: Servo API changed - deinit() no longer exists
        // Servo now handles cleanup automatically on drop
        // self.servo.deinit();
    }
}

#[allow(dead_code)] // Many methods unused but preserved from servoshell API
impl RunningAppState {
    pub(crate) fn new(
        servo: Servo,
        mut servoshell_preferences: ServoShellPreferences,
        event_loop_waker: Box<dyn EventLoopWaker>,
        default_preferences: servo::Preferences,
    ) -> Self {
        servo.set_delegate(Rc::new(ServoShellServoDelegate));

        let user_content_manager = if crate::fingerprint_resistance() {
            let manager = servo::UserContentManager::new(&servo);
            manager.add_script(std::rc::Rc::new(servo::UserScript::from(
                crate::FINGERPRINT_SCRIPT,
            )));
            Some(std::rc::Rc::new(manager))
        } else {
            None
        };

        let gamepad_support = if pref!(dom_gamepad_enabled) {
            GamepadSupport::maybe_new()
        } else {
            None
        };

        let webdriver_receiver = servoshell_preferences.webdriver_socket.clone().map(|path| {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::remove_file(&path);
            let listener = std::os::unix::net::UnixListener::bind(&path)
                .unwrap_or_else(|error| panic!("Could not bind WebDriver Unix socket: {error}"));
            let (embedder_sender, embedder_receiver) = crossbeam_channel::unbounded();
            webdriver_server::start_server_on_unix(
                listener,
                embedder_sender,
                event_loop_waker,
                default_preferences,
            );
            // Keep the process alive with no WebView while WebDriver is on.
            servoshell_preferences.webdriver_port = Some(0);
            embedder_receiver
        });

        Self {
            windows: Default::default(),
            gamepad_support: RefCell::new(gamepad_support),
            webdriver_senders: RefCell::default(),
            webdriver_embedder_controls: RefCell::new(Default::default()),
            pending_webdriver_events: Default::default(),
            webdriver_receiver,
            servoshell_preferences,
            servo,
            user_content_manager,
            achieved_stable_image: Default::default(),
            exit_scheduled: Default::default(),
            cookie_clear_until: Cell::new(None),
        }
    }

    pub(crate) fn create_window(
        self: &Rc<Self>,
        platform_window: Rc<dyn PlatformWindow>,
        initial_url: ServoUrl,
        transport: servo::RequestTransport,
        unix_socket_path: Option<String>,
    ) {
        eprintln!(
            "[CREATE_WINDOW] ========== Creating window for URL: {} ==========",
            initial_url
        );
        info!("🏠 Creating window for URL: {}", initial_url);
        let window = Rc::new(ServoShellWindow::new(platform_window));
        let window_id = window.id();

        // Register the window before the WebView is built. Building it notifies
        // the delegate, and that callback looks the window up by WebView id.
        self.windows.borrow_mut().insert(window_id, window.clone());
        eprintln!("[CREATE_WINDOW] Calling create_and_activate_toplevel_webview");
        window.create_and_activate_toplevel_webview(
            self.clone(),
            initial_url.clone(),
            transport,
            unix_socket_path,
        );
        eprintln!("[CREATE_WINDOW] ✓ Window registered in state");
        info!("   ✓ Window registered in state");
    }

    pub(crate) fn windows<'a>(
        &'a self,
    ) -> Ref<'a, HashMap<ServoShellWindowId, Rc<ServoShellWindow>>> {
        self.windows.borrow()
    }

    /// Get any [`ServoShellWindow`] from this state's collection of windows. This is used for
    /// WebDriver, which currently doesn't have great support for per-window operation.
    pub(crate) fn any_window(&self) -> Rc<ServoShellWindow> {
        self.windows
            .borrow()
            .values()
            .next()
            .expect("Should always have at least one window open when running WebDriver")
            .clone()
    }

    pub(crate) fn focused_window(&self) -> Option<Rc<ServoShellWindow>> {
        self.windows
            .borrow()
            .values()
            .find(|window| window.focused())
            .cloned()
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn window(&self, id: ServoShellWindowId) -> Option<Rc<ServoShellWindow>> {
        self.windows.borrow().get(&id).cloned()
    }

    pub(crate) fn webview_by_id(&self, webview_id: WebViewId) -> Option<WebView> {
        self.maybe_window_for_webview_id(webview_id)?
            .webview_by_id(webview_id)
    }

    pub(crate) fn webdriver_receiver(&self) -> Option<&Receiver<WebDriverCommandMsg>> {
        self.webdriver_receiver.as_ref()
    }

    pub(crate) fn servo(&self) -> &Servo {
        &self.servo
    }

    /// New identity: isolated Tor client, cleared session data, reload open documents.
    pub(crate) fn apply_new_identity(&self, window: &crate::servoshell::window::ServoShellWindow) {
        #[cfg(feature = "tor")]
        crate::tor_new_identity();
        self.clear_identity_storage();
        self.cookie_clear_until.set(Some(
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        ));
        for (_, webview) in window.webviews() {
            webview.reload();
        }
    }

    fn clear_identity_storage(&self) {
        let manager = self.servo.site_data_manager();
        let sites = manager.site_data(servo::StorageType::all());
        let names: Vec<String> = sites.iter().map(|site| site.name()).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        manager.clear_site_data(&refs, servo::StorageType::all());
        manager.clear_cookies(None);
    }

    fn keep_identity_cookies_cleared(&self) {
        let Some(until) = self.cookie_clear_until.get() else {
            return;
        };
        if std::time::Instant::now() <= until {
            self.servo.site_data_manager().clear_cookies(None);
        } else {
            self.cookie_clear_until.set(None);
        }
    }

    pub(crate) fn schedule_exit(&self) {
        self.exit_scheduled.set(true);
    }

    pub(crate) fn webdriver_enabled(&self) -> bool {
        self.servoshell_preferences.webdriver_socket.is_some()
            || self.servoshell_preferences.webdriver_port.is_some()
    }

    /// Spins the internal application event loop.
    ///
    /// - Notifies Servo about incoming gamepad events
    /// - Spin the Servo event loop, which will run the compositor and trigger delegate methods.
    ///
    /// Returns true if the event loop should continue spinning and false if it should exit.
    pub(crate) fn spin_event_loop(
        self: &Rc<Self>,
        create_platform_window: Option<&dyn Fn(ServoUrl) -> Rc<dyn PlatformWindow>>,
    ) -> bool {
        static mut SPIN_COUNT: u64 = 0;
        unsafe {
            SPIN_COUNT += 1;
            if SPIN_COUNT % 100 == 1 {
                eprintln!(
                    "[SPIN_EVENT_LOOP] Spin #{} (logging every 100th call)",
                    SPIN_COUNT
                );
            }
        }

        self.handle_webdriver_messages(create_platform_window);

        if pref!(dom_gamepad_enabled) {
            self.handle_gamepad_events();
        }

        self.keep_identity_cookies_cleared();
        self.servo.spin_event_loop();
        // spin_event_loop() now returns () instead of bool

        for window in self.windows.borrow().values() {
            window.update_and_request_repaint_if_necessary(self);
        }

        if self.servoshell_preferences.exit_after_stable_image && self.achieved_stable_image.get() {
            // TODO: Servo API changed - start_shutting_down() no longer exists
            // For now, just set exit_scheduled flag
            self.exit_scheduled.set(true);
        }

        // When a ServoShellWindow has no more WebViews, close it. When no more windows are open, exit
        // the application. Do not do this when running WebDriver, which expects to keep running with
        // no WebView open.
        if !self.webdriver_enabled() {
            self.windows
                .borrow_mut()
                .retain(|_, window| !self.exit_scheduled.get() && !window.should_close());
            if self.windows.borrow().is_empty() {
                // TODO: Servo API changed - start_shutting_down() no longer exists
                self.exit_scheduled.set(true);
            }
        }

        !self.exit_scheduled.get()
    }

    pub(crate) fn maybe_window_for_webview_id(
        &self,
        webview_id: WebViewId,
    ) -> Option<Rc<ServoShellWindow>> {
        for window in self.windows.borrow().values() {
            if window.contains_webview(webview_id) {
                return Some(window.clone());
            }
        }
        // WebViewBuilder notifies the delegate before the host adds the WebView
        // to the window collection. A single open window is that host.
        let windows = self.windows.borrow();
        if windows.len() == 1 {
            return windows.values().next().cloned();
        }
        None
    }

    pub(crate) fn window_for_webview_id(&self, webview_id: WebViewId) -> Rc<ServoShellWindow> {
        self.maybe_window_for_webview_id(webview_id)
            .expect("Looking for unexpected WebView: {webview_id:?}")
    }

    pub(crate) fn platform_window_for_webview_id(
        &self,
        webview_id: WebViewId,
    ) -> Rc<dyn PlatformWindow> {
        self.window_for_webview_id(webview_id).platform_window()
    }

    /// If we are exiting after achieving a stable image or we want to save the display of the
    /// [`WebView`] to an image file, request a screenshot of the [`WebView`].
    fn maybe_request_screenshot(&self, webview: WebView) {
        let output_path = self.servoshell_preferences.output_image_path.clone();
        if !self.servoshell_preferences.exit_after_stable_image && output_path.is_none() {
            return;
        }

        // Never request more than a single screenshot for now.
        let achieved_stable_image = self.achieved_stable_image.clone();
        if achieved_stable_image.get() {
            return;
        }

        let title = webview
            .page_title()
            .map(|title| title.to_string())
            .unwrap_or_default();
        webview.take_screenshot(None, move |image| {
            achieved_stable_image.set(true);

            let Some(output_path) = output_path else {
                return;
            };

            let title_path = output_path.with_file_name(format!(
                "{}.title",
                output_path
                    .file_name()
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_default()
            ));
            if let Err(error) = std::fs::write(&title_path, format!("{title}\n")) {
                error!("Failed to save page title: {error}.");
            }

            let image = match image {
                Ok(image) => image,
                Err(error) => {
                    error!("Could not take screenshot: {error:?}");
                    return;
                }
            };

            let image_format = ImageFormat::from_path(&output_path).unwrap_or(ImageFormat::Png);
            if let Err(error) =
                DynamicImage::ImageRgba8(image).save_with_format(output_path, image_format)
            {
                error!("Failed to save screenshot: {error}.");
            }
        });
    }

    pub(crate) fn set_pending_traversal(
        &self,
        traversal_id: TraversalId,
        _sender: GenericSender<servo::WebDriverLoadStatusMessage>,
    ) {
        let _ = traversal_id;
    }

    pub(crate) fn set_load_status_sender(
        &self,
        webview_id: WebViewId,
        sender: GenericSender<servo::WebDriverLoadStatusMessage>,
    ) {
        self.webdriver_senders
            .borrow_mut()
            .load_status_senders
            .insert(webview_id, sender);
    }

    pub(crate) fn remove_load_status_sender(&self, webview_id: WebViewId) {
        self.webdriver_senders
            .borrow_mut()
            .load_status_senders
            .remove(&webview_id);
    }

    fn set_script_command_interrupt_sender(
        &self,
        sender: Option<GenericSender<WebDriverJSResult>>,
    ) {
        self.webdriver_senders
            .borrow_mut()
            .script_evaluation_interrupt_sender = sender;
    }

    pub(crate) fn handle_webdriver_input_event(
        &self,
        webview_id: WebViewId,
        input_event: InputEvent,
        response_sender: Option<Sender<()>>,
    ) {
        if let Some(webview) = self.webview_by_id(webview_id) {
            let event_id = webview.notify_input_event(input_event);
            if let Some(response_sender) = response_sender {
                self.pending_webdriver_events
                    .borrow_mut()
                    .insert(event_id, response_sender);
            }
        } else {
            error!("Could not find WebView ({webview_id:?}) for WebDriver event: {input_event:?}");
        };
    }

    pub(crate) fn handle_webdriver_screenshot(
        &self,
        webview_id: WebViewId,
        rect: Option<Rect<f32, CSSPixel>>,
        result_sender: Sender<Result<RgbaImage, ScreenshotCaptureError>>,
    ) {
        if let Some(webview) = self.webview_by_id(webview_id) {
            let rect = rect.map(|rect| rect.to_box2d().into());
            webview.take_screenshot(rect, move |result| {
                if let Err(error) = result_sender.send(result) {
                    warn!("Failed to send response to TakeScreenshot: {error}");
                }
            });
        } else if let Err(error) =
            result_sender.send(Err(ScreenshotCaptureError::WebViewDoesNotExist))
        {
            error!("Failed to send response to TakeScreenshot: {error}");
        }
    }

    pub(crate) fn handle_webdriver_script_command(&self, script_command: &WebDriverScriptCommand) {
        match script_command {
            WebDriverScriptCommand::ExecuteScriptWithCallback(_webview_id, response_sender) => {
                self.set_script_command_interrupt_sender(Some(response_sender.clone()));
            }
            _ => {
                self.set_script_command_interrupt_sender(None);
            }
        }
    }

    pub(crate) fn handle_webdriver_load_url(&self, webview_id: WebViewId, url: ServoUrl) {
        let Some(webview) = self.webview_by_id(webview_id) else {
            return;
        };

        self.platform_window_for_webview_id(webview_id)
            .dismiss_embedder_controls_for_webview(webview_id);

        info!("WebDriver navigation started");
        webview.load(url);
    }

    pub(crate) fn handle_gamepad_events(&self) {
        let Some(_active_webview) = self
            .focused_window()
            .and_then(|window| window.active_webview())
        else {
            return;
        };
        if let Some(gamepad_support) = self.gamepad_support.borrow_mut().as_mut() {
            gamepad_support.handle_gamepad_events();
        }
    }

    /// Interrupt any ongoing WebDriver-based script evaluation.
    ///
    /// From <https://w3c.github.io/webdriver/#dfn-execute-a-function-body>:
    /// > The rules to execute a function body are as follows. The algorithm returns
    /// > an ECMAScript completion record.
    /// >
    /// > If at any point during the algorithm a user prompt appears, immediately return
    /// > Completion { Type: normal, Value: null, Target: empty }, but continue to run the
    /// >  other steps of this algorithm in parallel.
    fn interrupt_webdriver_script_evaluation(&self) {
        if let Some(sender) = &self
            .webdriver_senders
            .borrow()
            .script_evaluation_interrupt_sender
        {
            sender.send(Ok(JSValue::Null)).unwrap_or_else(|err| {
                info!(
                    "Notify dialog appear failed. Maybe the channel to webdriver is closed: {err}"
                );
            });
        }
    }
}

impl WebViewDelegate for RunningAppState {
    fn screen_geometry(&self, webview: WebView) -> Option<servo::ScreenGeometry> {
        Some(
            self.platform_window_for_webview_id(webview.id())
                .screen_geometry(),
        )
    }

    fn notify_status_text_changed(&self, webview: WebView, status: Option<String>) {
        let window = self.window_for_webview_id(webview.id());
        if window.is_active_webview(webview.id()) {
            crate::embed::chrome::set_hovered_href(status);
        }
        window.set_needs_update();
    }

    fn notify_history_changed(&self, webview: WebView, entries: Vec<ServoUrl>, current: usize) {
        let window = self.window_for_webview_id(webview.id());
        if window.is_active_webview(webview.id()) {
            if let Some(url) = entries.get(current) {
                crate::restore_committed_for_stored(url.as_str());
            } else if let Some(url) = webview.url() {
                crate::restore_committed_for_stored(url.as_str());
            }
        }
        window.set_needs_update();
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        let window = self.window_for_webview_id(webview.id());
        if window.is_active_webview(webview.id()) {
            if let Some(title) = title.or_else(|| webview.page_title()) {
                crate::embed::chrome::set_current_title(title);
            }
        }
        window.set_needs_update();
    }

    fn notify_traversal_complete(&self, _webview: WebView, traversal_id: TraversalId) {
        let _ = traversal_id;
    }

    fn request_move_to(&self, webview: WebView, new_position: DeviceIntPoint) {
        self.platform_window_for_webview_id(webview.id())
            .set_position(new_position);
    }

    fn request_resize_to(&self, webview: WebView, requested_outer_size: DeviceIntSize) {
        self.platform_window_for_webview_id(webview.id())
            .request_resize(&webview, requested_outer_size);
    }

    fn request_authentication(
        &self,
        webview: WebView,
        authentication_request: AuthenticationRequest,
    ) {
        self.platform_window_for_webview_id(webview.id())
            .show_http_authentication_dialog(webview.id(), authentication_request);
    }

    // TODO: This method has been removed from WebViewDelegate trait in current Servo
    // fn request_open_auxiliary_webview(&self, parent_webview: WebView) -> Option<WebView> {
    //     let window = self.window_for_webview_id(parent_webview.id());
    //     let platform_window = window.platform_window();
    //
    //     let webview =
    //         WebViewBuilder::new_auxiliary(&self.servo, platform_window.rendering_context())
    //             .hidpi_scale_factor(platform_window.hidpi_scale_factor())
    //             .delegate(parent_webview.delegate())
    //             .build();
    //
    //     webview.notify_theme_change(platform_window.theme());
    //
    //     window.add_webview(webview.clone());
    //
    //     // When WebDriver is enabled, do not focus and raise the WebView to the top,
    //     // as that is what the specification expects. Otherwise, we would like `window.open()`
    //     // to create a new foreground tab
    //     if self.servoshell_preferences.webdriver_port.is_none() {
    //         window.activate_webview(webview.id());
    //     } else {
    //         webview.hide();
    //     }
    //
    //     Some(webview)
    // }

    fn notify_closed(&self, webview: WebView) {
        self.window_for_webview_id(webview.id())
            .close_webview(webview.id())
    }

    fn notify_input_event_handled(
        &self,
        webview: WebView,
        id: InputEventId,
        result: InputEventResult,
    ) {
        self.platform_window_for_webview_id(webview.id())
            .notify_input_event_handled(&webview, id, result);
        if let Some(response_sender) = self.pending_webdriver_events.borrow_mut().remove(&id) {
            let _ = response_sender.send(());
        }
    }

    fn notify_cursor_changed(&self, webview: WebView, cursor: servo::Cursor) {
        self.platform_window_for_webview_id(webview.id())
            .set_cursor(cursor);
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        let window = self.window_for_webview_id(webview.id());
        if matches!(status, LoadStatus::Complete | LoadStatus::Stopped) {
            crate::embed::chrome::clear_webview_load_pending(webview.id());
        }
        if window.is_active_webview(webview.id()) {
            if matches!(status, LoadStatus::Started | LoadStatus::HeadParsed) {
                crate::embed::chrome::set_current_loading(true);
            } else if matches!(status, LoadStatus::Complete | LoadStatus::Stopped) {
                crate::embed::chrome::set_current_loading(false);
            }
            if matches!(status, LoadStatus::Complete | LoadStatus::Stopped) {
                if let Some(url) = webview.url() {
                    crate::restore_committed_for_stored(url.as_str());
                }
            }
        }
        window.set_needs_update();

        if status == LoadStatus::Complete {
            if let Some(sender) = self
                .webdriver_senders
                .borrow_mut()
                .load_status_senders
                .remove(&webview.id())
            {
                let _ = sender.send(servo::WebDriverLoadStatusMessage {
                    webview_id: webview.id(),
                    status: servo::WebDriverLoadStatus::Complete,
                });
            }
            self.maybe_request_screenshot(webview);
        }
    }

    fn notify_fullscreen_state_changed(&self, webview: WebView, fullscreen_state: bool) {
        self.platform_window_for_webview_id(webview.id())
            .set_fullscreen(fullscreen_state);
    }

    fn show_bluetooth_device_dialog(
        &self,
        webview: WebView,
        request: servo::BluetoothDeviceSelectionRequest,
    ) {
        self.platform_window_for_webview_id(webview.id())
            .show_bluetooth_device_dialog(webview.id(), request);
    }

    fn request_permission(&self, webview: WebView, permission_request: PermissionRequest) {
        self.platform_window_for_webview_id(webview.id())
            .show_permission_dialog(webview.id(), permission_request);
    }

    fn notify_new_frame_ready(&self, webview: WebView) {
        self.window_for_webview_id(webview.id()).set_needs_repaint();
    }

    // Gamepad haptic methods - conditionally compiled
    #[cfg(feature = "gamepad")]
    fn play_gamepad_haptic_effect(
        &self,
        _webview: WebView,
        index: usize,
        _effect_type: servo::GamepadHapticEffectType,
        callback: Box<dyn FnOnce(bool)>,
    ) {
        // Stub: just call callback with false
        callback(false);
    }

    #[cfg(feature = "gamepad")]
    fn stop_gamepad_haptic_effect(
        &self,
        _webview: WebView,
        _index: usize,
        callback: Box<dyn FnOnce(bool)>,
    ) {
        // Stub: just call callback with false
        callback(false);
    }

    fn show_embedder_control(&self, webview: WebView, embedder_control: EmbedderControl) {
        if self.webdriver_enabled() {
            if matches!(&embedder_control, EmbedderControl::SimpleDialog(..)) {
                self.interrupt_webdriver_script_evaluation();

                // Dialogs block the page load, so need need to notify WebDriver
                if let Some(sender) = self
                    .webdriver_senders
                    .borrow_mut()
                    .load_status_senders
                    .get(&webview.id())
                {
                    let _ = sender.send(servo::WebDriverLoadStatusMessage {
                        webview_id: webview.id(),
                        status: servo::WebDriverLoadStatus::Blocked,
                    });
                };
            }

            self.webdriver_embedder_controls
                .borrow()
                .show_embedder_control(webview.id(), embedder_control);
            return;
        }

        self.window_for_webview_id(webview.id())
            .show_embedder_control(webview, embedder_control);
    }

    fn hide_embedder_control(&self, webview: WebView, embedder_control_id: EmbedderControlId) {
        if self.webdriver_enabled() {
            self.webdriver_embedder_controls
                .borrow()
                .hide_embedder_control(webview.id(), embedder_control_id);
            return;
        }

        self.window_for_webview_id(webview.id())
            .hide_embedder_control(webview, embedder_control_id);
    }

    fn notify_favicon_changed(&self, webview: WebView) {
        self.window_for_webview_id(webview.id())
            .notify_favicon_changed(webview);
    }

    fn notify_media_session_event(&self, webview: WebView, event: MediaSessionEvent) {
        self.platform_window_for_webview_id(webview.id())
            .notify_media_session_event(event);
    }

    fn notify_crashed(&self, webview: WebView, reason: String, backtrace: Option<String>) {
        self.platform_window_for_webview_id(webview.id())
            .notify_crashed(webview, reason, backtrace);
    }
}

struct ServoShellServoDelegate;
impl ServoDelegate for ServoShellServoDelegate {
    fn notify_devtools_server_started(&self, port: u16, _token: String) {
        info!("Devtools Server running on port {port}");
    }

    fn request_devtools_connection(&self, request: AllowOrDenyRequest) {
        request.allow();
    }

    fn notify_error(&self, error: ServoError) {
        error!("Saw Servo error: {error:?}!");
    }
}
