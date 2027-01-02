/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use euclid::Scale;
use log::{debug, info, trace};
use servo::GenericSender;
use servo::ServoUrl;
use servo::{
    AuthenticationRequest, Cursor, EmbedderControl, EmbedderControlId, InputEventId,
    InputEventResult, MediaSessionEvent, PermissionRequest, RenderingContext, ScreenGeometry,
    WebView, WebViewBuilder, WebViewId,
};
use servo::{DeviceIndependentIntRect, DeviceIndependentPixel};
use servo::{DeviceIntPoint, DeviceIntSize, DevicePixel};

use crate::servoshell::running_app_state::{RunningAppState, WebViewCollection};

// This should vary by zoom level and maybe actual text size (focused or under cursor)
#[allow(dead_code)] // Preserved from servoshell API
pub(crate) const LINE_HEIGHT: f32 = 76.0;
#[allow(dead_code)] // Preserved from servoshell API
pub(crate) const LINE_WIDTH: f32 = 76.0;

/// <https://github.com/web-platform-tests/wpt/blob/9320b1f724632c52929a3fdb11bdaf65eafc7611/webdriver/tests/classic/set_window_rect/set.py#L287-L290>
/// "A window size of 10x10px shouldn't be supported by any browser."
#[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
pub(crate) const MIN_WINDOW_INNER_SIZE: DeviceIntSize = DeviceIntSize::new(100, 100);

#[derive(Copy, Clone, Eq, Hash, PartialEq)]
pub(crate) struct ServoShellWindowId(u64);

impl From<u64> for ServoShellWindowId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

pub(crate) struct ServoShellWindow {
    /// The [`WebView`]s that have been added to this window.
    pub(crate) webview_collection: RefCell<WebViewCollection>,
    /// A handle to the [`PlatformWindow`] that servoshell is rendering in.
    platform_window: Rc<dyn PlatformWindow>,
    /// Whether or not this window should be closed at the end of the spin of the next event loop.
    close_scheduled: Cell<bool>,
    /// Whether or not the application interface needs to be updated.
    needs_update: Cell<bool>,
    /// Whether or not Servo needs to repaint its display. Currently this is global
    /// because every `WebView` shares a `RenderingContext`.
    needs_repaint: Cell<bool>,
    /// List of webviews that have favicon textures which are not yet uploaded
    /// to the GPU by egui.
    pending_favicon_loads: RefCell<Vec<WebViewId>>,
}

/// Methods on ServoShellWindow - many are unused in Rigging but preserved from servoshell API
#[allow(dead_code)]
impl ServoShellWindow {
    pub(crate) fn new(platform_window: Rc<dyn PlatformWindow>) -> Self {
        Self {
            webview_collection: Default::default(),
            platform_window,
            close_scheduled: Default::default(),
            needs_update: Default::default(),
            needs_repaint: Default::default(),
            pending_favicon_loads: Default::default(),
        }
    }

    pub(crate) fn id(&self) -> ServoShellWindowId {
        self.platform_window().id()
    }

    pub(crate) fn create_and_activate_toplevel_webview(
        &self,
        state: Rc<RunningAppState>,
        url: ServoUrl,
        transport: servo::RequestTransport,
        unix_socket_path: Option<String>,
    ) -> WebView {
        eprintln!("[WINDOW] ========== create_and_activate_toplevel_webview ==========");
        eprintln!("[WINDOW] URL: {}", url);
        info!("🌐 Creating and activating webview for URL: {}", url);
        let webview = self.create_toplevel_webview(state, url.clone(), transport, unix_socket_path);
        eprintln!("[WINDOW] Webview created");
        self.activate_webview(webview.id());
        eprintln!("[WINDOW] ✓ Webview activated");
        info!("   ✓ Webview {} activated", webview.id());
        webview
    }

    pub(crate) fn create_toplevel_webview(
        &self,
        state: Rc<RunningAppState>,
        url: ServoUrl,
        transport: servo::RequestTransport,
        unix_socket_path: Option<String>,
    ) -> WebView {
        eprintln!("[WINDOW] Building webview for URL: {}", url);
        debug!("   Building webview...");
        let mut builder =
            WebViewBuilder::new(state.servo(), self.platform_window.rendering_context())
                .url(url.clone())
                .transport(transport, unix_socket_path)
                .hidpi_scale_factor(self.platform_window.hidpi_scale_factor())
                .delegate(state.clone());
        if let Some(manager) = state.user_content_manager.clone() {
            builder = builder.user_content_manager(manager);
        }
        let webview = builder.build();

        eprintln!("[WINDOW] WebView built");
        eprintln!("[WINDOW] Setting theme and adding to collection...");
        debug!("   Setting theme and adding to collection...");
        webview.notify_theme_change(self.platform_window.theme());
        self.add_webview(webview.clone());
        eprintln!("[WINDOW] ✓ Webview created for {}", url);
        debug!("   ✓ Webview {} created for {}", webview.id(), url);
        webview
    }

    /// Repaint the focused [`WebView`].
    pub(crate) fn repaint_webviews(&self) {
        let Some(webview) = self.active_webview() else {
            trace!("⚠️  No active webview to repaint");
            return;
        };

        trace!("🖌️  Repainting webview {}", webview.id());

        // Make the offscreen rendering context current and paint into it
        let rendering_context = self.platform_window().rendering_context();
        rendering_context.make_current().unwrap();
        trace!("   Rendering context made current");

        // Prepare the framebuffer for rendering
        rendering_context.prepare_for_rendering();
        trace!("   Framebuffer prepared for rendering");

        webview.paint();
        trace!("   Webview painted to offscreen framebuffer");

        // Headed windows blit through the host GUI or the platform window.
        // Headless software present swaps the offscreen buffer.
        if !crate::embed::chrome::host_chrome_installed() {
            self.platform_window().rendering_context().present();
        }
        trace!("   ✓ Frame presented to window");
    }

    /// Paint the active webview into its offscreen buffer and leave it there.
    pub(crate) fn paint_webviews_offscreen(&self) {
        let Some(webview) = self.active_webview() else {
            return;
        };
        let rendering_context = self.platform_window().rendering_context();
        rendering_context.make_current().unwrap();
        rendering_context.prepare_for_rendering();
        webview.paint();
    }

    /// Whether or not this [`ServoShellWindow`] has any [`WebView`]s.
    pub(crate) fn should_close(&self) -> bool {
        self.webview_collection.borrow().is_empty() || self.close_scheduled.get()
    }

    pub(crate) fn contains_webview(&self, id: WebViewId) -> bool {
        self.webview_collection.borrow().contains(id)
    }

    pub(crate) fn webview_by_id(&self, id: WebViewId) -> Option<WebView> {
        self.webview_collection.borrow().get(id).cloned()
    }

    pub(crate) fn set_needs_update(&self) {
        self.needs_update.set(true);
    }

    pub(crate) fn set_needs_repaint(&self) {
        self.needs_repaint.set(true)
    }

    pub(crate) fn schedule_close(&self) {
        self.close_scheduled.set(true)
    }

    pub(crate) fn platform_window(&self) -> Rc<dyn PlatformWindow> {
        self.platform_window.clone()
    }

    pub(crate) fn focused(&self) -> bool {
        self.platform_window.focused()
    }

    pub(crate) fn add_webview(&self, webview: WebView) {
        self.webview_collection.borrow_mut().add(webview);
        self.set_needs_update();
        self.set_needs_repaint();
    }

    pub(crate) fn webview_ids(&self) -> Vec<WebViewId> {
        self.webview_collection.borrow().creation_order.clone()
    }

    /// Returns all [`WebView`]s in creation order.
    pub(crate) fn webviews(&self) -> Vec<(WebViewId, WebView)> {
        self.webview_collection
            .borrow()
            .all_in_creation_order()
            .map(|(id, webview)| (id, webview.clone()))
            .collect()
    }

    pub(crate) fn activate_webview(&self, webview_id: WebViewId) {
        self.webview_collection
            .borrow_mut()
            .activate_webview(webview_id);
        self.set_needs_update();
    }

    /// Open another top-level document and make it the active tab.
    pub(crate) fn open_tab(&self, state: Rc<RunningAppState>) {
        let Ok(url) = ServoUrl::parse("about:blank") else {
            return;
        };
        let _ = self.create_and_activate_toplevel_webview(
            state,
            url,
            servo::RequestTransport::Tcp,
            None,
        );
        self.sync_chrome_to_active();
        self.set_needs_repaint();
    }

    /// Show the tab at `index` in creation order.
    pub(crate) fn select_tab(&self, index: usize) {
        let Some(id) = self.webview_ids().get(index).copied() else {
            return;
        };
        self.activate_webview(id);
        self.sync_chrome_to_active();
        self.set_needs_repaint();
    }

    /// Close the active tab. The last remaining document stays open.
    pub(crate) fn close_active_tab(&self) {
        if self.webview_ids().len() <= 1 {
            return;
        }
        let Some(id) = self.active_webview().map(|webview| webview.id()) else {
            return;
        };
        crate::embed::chrome::clear_webview_load_pending(id);
        self.close_webview(id);
        if let Some(active) = self.active_webview() {
            self.activate_webview(active.id());
        }
        self.sync_chrome_to_active();
        self.set_needs_repaint();
    }

    /// Point chrome, history, and the committed egress at the active document.
    pub(crate) fn sync_chrome_to_active(&self) {
        crate::embed::chrome::set_hovered_href(None);
        let Some(webview) = self.active_webview() else {
            crate::embed::chrome::set_current_loading(false);
            return;
        };
        let stored = webview
            .url()
            .map(|url| url.as_str().to_string())
            .unwrap_or_else(|| "about:blank".into());
        crate::show_committed_for_stored(&stored);
        if let Some(title) = webview.page_title().filter(|title| !title.is_empty()) {
            crate::embed::chrome::set_current_title(title);
        }
        let loading = crate::embed::chrome::webview_load_pending(webview.id())
            || matches!(
                webview.load_status(),
                servo::LoadStatus::Started | servo::LoadStatus::HeadParsed
            );
        crate::embed::chrome::set_current_loading(loading);
        crate::embed::chrome::set_current_history(webview.can_go_back(), webview.can_go_forward());
    }

    /// True when `id` is the document currently shown.
    pub(crate) fn is_active_webview(&self, id: WebViewId) -> bool {
        self.active_webview()
            .is_some_and(|webview| webview.id() == id)
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn activate_webview_by_index(&self, index_to_activate: usize) {
        self.webview_collection
            .borrow_mut()
            .activate_webview_by_index(index_to_activate);
        self.set_needs_update();
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn get_active_webview_index(&self) -> Option<usize> {
        let active_id = self.webview_collection.borrow().active_id()?;
        self.webviews()
            .iter()
            .position(|webview| webview.0 == active_id)
    }

    pub(crate) fn update_and_request_repaint_if_necessary(&self, state: &RunningAppState) {
        let updated_user_interface = self.needs_update.take()
            && self
                .platform_window
                .update_user_interface_state(state, self);

        // Delegate handlers may have asked us to present or update compositor contents.
        // Currently, egui-file-dialog dialogs need to be constantly redrawn or animations aren't fluid.
        let needs_repaint = self.needs_repaint.take();

        // ALWAYS request repaints for continuous rendering
        // TODO: Optimize this to only repaint when Servo has new content
        trace!(
            "🎨 Requesting repaint (UI updated: {}, needs repaint: {})",
            updated_user_interface,
            needs_repaint
        );
        self.platform_window.request_repaint(self);
    }

    /// Close the given [`WebView`] via its [`WebViewId`].
    ///
    /// Note: This can happen because we can trigger a close with a UI action and then get
    /// the close notification via the [`WebViewDelegate`] later.
    pub(crate) fn close_webview(&self, webview_id: WebViewId) {
        let mut webview_collection = self.webview_collection.borrow_mut();
        if webview_collection.remove(webview_id).is_none() {
            return;
        }
        self.platform_window
            .dismiss_embedder_controls_for_webview(webview_id);

        self.set_needs_update();
        self.set_needs_repaint();
    }

    pub(crate) fn notify_favicon_changed(&self, webview: WebView) {
        self.pending_favicon_loads.borrow_mut().push(webview.id());
        self.set_needs_repaint();
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn hidpi_scale_factor_changed(&self) {
        let new_scale_factor = self.platform_window.hidpi_scale_factor();
        for webview in self.webview_collection.borrow().values() {
            webview.set_hidpi_scale_factor(new_scale_factor);
        }
    }

    pub(crate) fn active_webview(&self) -> Option<WebView> {
        self.webview_collection.borrow().active().cloned()
    }

    #[cfg_attr(
        not(any(target_os = "android", target_env = "ohos")),
        expect(dead_code)
    )]
    pub(crate) fn active_or_newest_webview(&self) -> Option<WebView> {
        let webview_collection = self.webview_collection.borrow();
        webview_collection
            .active()
            .or(webview_collection.newest())
            .cloned()
    }

    /// Return a list of all webviews that have favicons that have not yet been loaded by egui.
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn take_pending_favicon_loads(&self) -> Vec<WebViewId> {
        std::mem::take(&mut *self.pending_favicon_loads.borrow_mut())
    }

    pub(crate) fn show_embedder_control(
        &self,
        webview: WebView,
        embedder_control: EmbedderControl,
    ) {
        self.platform_window
            .show_embedder_control(webview.id(), embedder_control);
        self.set_needs_update();
        self.set_needs_repaint();
    }

    pub(crate) fn hide_embedder_control(
        &self,
        webview: WebView,
        embedder_control: EmbedderControlId,
    ) {
        self.platform_window
            .hide_embedder_control(webview.id(), embedder_control);
        self.set_needs_update();
        self.set_needs_repaint();
    }
}

/// A `PlatformWindow` abstracts away the differents kinds of platform windows that might
/// be used in a servoshell execution. This currently includes headed (winit) and headless
/// windows.
#[allow(dead_code)] // Many methods unused in Rigging but preserved from servoshell API
pub(crate) trait PlatformWindow {
    fn id(&self) -> ServoShellWindowId;
    fn screen_geometry(&self) -> ScreenGeometry;
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    fn device_hidpi_scale_factor(&self) -> Scale<f32, DeviceIndependentPixel, DevicePixel>;
    fn hidpi_scale_factor(&self) -> Scale<f32, DeviceIndependentPixel, DevicePixel>;
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    fn get_fullscreen(&self) -> bool;
    /// Request that the `Window` rebuild its user interface, if it has one. This should
    /// not repaint, but should prepare the user interface for painting when it is
    /// actually requested.
    fn rebuild_user_interface(&self, _: &RunningAppState, _: &ServoShellWindow) {}
    /// Inform the `Window` that the state of a `WebView` has changed and that it should
    /// do an incremental update of user interface state. Returns `true` if the user
    /// interface actually changed and a rebuild  and repaint is needed, `false` otherwise.
    fn update_user_interface_state(&self, _: &RunningAppState, _: &ServoShellWindow) -> bool {
        false
    }
    /// Handle a winit [`WindowEvent`]. Returns `true` if the event loop should continue
    /// and `false` otherwise.
    ///
    /// TODO: This should be handled internally in the winit window if possible so that it
    /// makes more sense when we are mixing headed and headless windows.
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    fn handle_winit_window_event(
        &self,
        _: Rc<RunningAppState>,
        _: &ServoShellWindow,
        _: winit::event::WindowEvent,
    ) {
    }
    /// Handle a winit [`AppEvent`]. Returns `true` if the event loop should continue and
    /// `false` otherwise.
    ///
    /// TODO: This should be handled internally in the winit window if possible so that it
    /// makes more sense when we are mixing headed and headless windows.
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    fn handle_winit_app_event(
        &self,
        _: Rc<RunningAppState>,
        _: &ServoShellWindow,
        _: crate::servoshell::desktop::event_loop::AppEvent,
    ) {
    }
    /// Request that the window redraw itself. It is up to the window to do this
    /// once the windowing system is ready. If this is a headless window, the redraw
    /// will happen immediately.
    fn request_repaint(&self, _: &ServoShellWindow);
    /// Request a new outer size for the window, including external decorations.
    /// This should be the same as `window.outerWidth` and `window.outerHeight``
    fn request_resize(&self, webview: &WebView, outer_size: DeviceIntSize)
        -> Option<DeviceIntSize>;
    fn set_position(&self, _point: DeviceIntPoint) {}
    fn set_fullscreen(&self, _state: bool) {}
    fn set_cursor(&self, _cursor: Cursor) {}
    #[cfg(all(
        feature = "webxr",
        not(any(target_os = "android", target_env = "ohos"))
    ))]
    fn new_glwindow(
        &self,
        event_loop: &winit::event_loop::ActiveEventLoop,
    ) -> Rc<dyn servo::webxr::glwindow::GlWindow>;
    /// This returns [`RenderingContext`] matching the viewport.
    fn rendering_context(&self) -> Rc<dyn RenderingContext>;
    fn theme(&self) -> servo::Theme {
        servo::Theme::Light
    }
    fn window_rect(&self) -> DeviceIndependentIntRect;
    fn maximize(&self, _: &WebView) {}
    fn focused(&self) -> bool;

    fn show_embedder_control(&self, _: WebViewId, _: EmbedderControl) {}
    fn hide_embedder_control(&self, _: WebViewId, _: EmbedderControlId) {}
    fn dismiss_embedder_controls_for_webview(&self, _: WebViewId) {}
    fn show_bluetooth_device_dialog(
        &self,
        _: WebViewId,
        _: servo::BluetoothDeviceSelectionRequest,
    ) {
    }
    fn show_permission_dialog(&self, _: WebViewId, _: PermissionRequest) {}
    fn show_http_authentication_dialog(&self, _: WebViewId, _: AuthenticationRequest) {}

    fn notify_input_event_handled(
        &self,
        _webview: &WebView,
        _id: InputEventId,
        _result: InputEventResult,
    ) {
    }

    fn notify_media_session_event(&self, _: MediaSessionEvent) {}
    fn notify_crashed(&self, _: WebView, _reason: String, _backtrace: Option<String>) {}
}
