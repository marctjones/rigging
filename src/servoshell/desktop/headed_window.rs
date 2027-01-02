/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Minimal headed window implementation for Rigging
//!
//! Extracted from servoshell's headed_window.rs with browser chrome removed.
//! Host chrome, wheel scroll, and page dialogs live on this window.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use euclid::{Point2D, Rect, Scale, Size2D};
use log::{info, trace};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use servo::{
    convert_rect_to_css_pixel, Cursor, DeviceIndependentIntRect, DeviceIndependentPixel,
    DeviceIntPoint, DeviceIntRect, DeviceIntSize, DevicePixel, EmbedderControl, EmbedderControlId,
    InputEvent, MouseButton as ServoMouseButton, MouseButtonAction, MouseButtonEvent,
    MouseLeftViewportEvent, MouseMoveEvent, OffscreenRenderingContext, RenderingContext,
    ScreenGeometry, WebView, WebViewId, WheelDelta, WheelEvent, WheelMode, WindowRenderingContext,
};
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;

use super::dialog::Dialog;
use super::host_gui::HostGui;
use super::keyutils::{keyboard_event_from_winit, keyboard_modifiers_from_winit_modifiers};
use crate::embed::chrome::{self, ChromeCommand, ChromeView};
use crate::servoshell::running_app_state::RunningAppState;
use crate::servoshell::stubs::ServoShellPreferences;
use crate::servoshell::window::{
    PlatformWindow, ServoShellWindow, ServoShellWindowId, LINE_HEIGHT, LINE_WIDTH,
    MIN_WINDOW_INNER_SIZE,
};

// Helper functions for coordinate conversion (from servoshell's geometry module)
fn winit_position_to_euclid_point(position: PhysicalPosition<i32>) -> Point2D<i32, DevicePixel> {
    Point2D::new(position.x, position.y)
}

fn winit_size_to_euclid_size(size: PhysicalSize<u32>) -> Size2D<u32, DevicePixel> {
    Size2D::new(size.width, size.height)
}

const INITIAL_WINDOW_TITLE: &str = "Rigging";

#[allow(dead_code)] // Some fields unused but preserved from servoshell API
pub struct Window {
    winit_window: winit::window::Window,
    screen_size: Size2D<u32, DeviceIndependentPixel>,
    monitor: winit::monitor::MonitorHandle,
    inner_size: Cell<PhysicalSize<u32>>,
    fullscreen: Cell<bool>,
    device_pixel_ratio_override: Option<f32>,
    modifiers_state: Cell<ModifiersState>,
    /// Servo's offscreen rendering context
    rendering_context: Rc<OffscreenRenderingContext>,
    /// Window's direct rendering context
    window_rendering_context: Rc<WindowRenderingContext>,
    webview_relative_mouse_point: Cell<Point2D<f32, DevicePixel>>,
    last_mouse_position: Cell<Option<PhysicalPosition<f64>>>,
    host_gui: Option<RefCell<HostGui>>,
    window_title: String,
    /// Page dialogs and select dropdowns waiting for a user response.
    dialogs: RefCell<HashMap<WebViewId, Vec<Dialog>>>,
}

#[allow(dead_code)] // Some methods unused but preserved from servoshell API
impl Window {
    pub(crate) fn new(
        servoshell_preferences: &ServoShellPreferences,
        event_loop: &ActiveEventLoop,
    ) -> Rc<Self> {
        info!("Creating headed window");

        let inner_size = servoshell_preferences.initial_window_size;
        trace!("Window size: {}x{}", inner_size.width, inner_size.height);

        let window_title = servoshell_preferences
            .window_title
            .clone()
            .unwrap_or_else(|| INITIAL_WINDOW_TITLE.to_string());
        let window_attr = winit::window::Window::default_attributes()
            .with_title(window_title.clone())
            .with_decorations(true) // Always show decorations in Rigging
            .with_inner_size(LogicalSize::new(inner_size.width, inner_size.height))
            .with_min_inner_size(LogicalSize::new(
                MIN_WINDOW_INNER_SIZE.width,
                MIN_WINDOW_INNER_SIZE.height,
            ))
            .with_position(winit::dpi::LogicalPosition::new(100, 100)) // Explicit position
            .with_visible(true); // Start visible immediately (no accessibility setup needed)

        // Set app ID for Wayland - CRITICAL for proper window identification on GNOME/Wayland
        #[cfg(target_os = "linux")]
        let window_attr = window_attr.with_name("org.rigging.Rigging", "Rigging");

        #[allow(deprecated)]
        let winit_window = event_loop
            .create_window(window_attr)
            .expect("Failed to create window.");

        trace!("Winit window created with ID: {:?}", winit_window.id());

        // Force window to be visible and focused
        winit_window.set_visible(true);
        winit_window.focus_window();

        let monitor = winit_window
            .current_monitor()
            .or_else(|| winit_window.available_monitors().nth(0))
            .expect("No monitor detected");

        trace!("Monitor: {:?}, size: {:?}", monitor.name(), monitor.size());

        let (screen_size, screen_scale) = servoshell_preferences.screen_size_override.map_or_else(
            || (monitor.size(), winit_window.scale_factor()),
            |size| (PhysicalSize::new(size.width, size.height), 1.0),
        );

        let screen_scale: Scale<f64, DeviceIndependentPixel, DevicePixel> =
            Scale::new(screen_scale);
        let screen_size = (winit_size_to_euclid_size(screen_size).to_f64() / screen_scale).to_u32();
        let inner_size = winit_window.inner_size();

        eprintln!(
            "[WINDOW_INIT] Window inner size: {}x{}",
            inner_size.width, inner_size.height
        );

        // Create rendering contexts
        let display_handle = event_loop
            .display_handle()
            .expect("could not get display handle");
        let window_handle = winit_window
            .window_handle()
            .expect("could not get window handle");

        let window_rendering_context = Rc::new(
            WindowRenderingContext::new(display_handle, window_handle, inner_size)
                .expect("Could not create WindowRenderingContext"),
        );

        let toolbar = chrome::host_toolbar_height();
        let scale = winit_window.scale_factor() as f32;
        let toolbar_px = (toolbar * scale).round() as u32;
        let webview_size = PhysicalSize::new(
            inner_size.width.max(1),
            inner_size.height.saturating_sub(toolbar_px).max(1),
        );
        let rendering_context = Rc::new(window_rendering_context.offscreen_context(webview_size));
        let host_gui = chrome::host_chrome_installed().then(|| {
            RefCell::new(HostGui::new(
                &winit_window,
                event_loop,
                rendering_context.clone(),
            ))
        });

        info!("Window created successfully");

        let window = Rc::new(Window {
            winit_window,
            screen_size,
            monitor,
            inner_size: Cell::new(inner_size),
            fullscreen: Cell::new(false),
            device_pixel_ratio_override: servoshell_preferences.device_pixel_ratio_override,
            modifiers_state: Cell::new(ModifiersState::empty()),
            rendering_context,
            window_rendering_context,
            webview_relative_mouse_point: Cell::new(Point2D::zero()),
            last_mouse_position: Cell::new(None),
            host_gui,
            window_title,
            dialogs: RefCell::new(HashMap::new()),
        });

        // Show window after all setup is complete
        window.winit_window.set_visible(true);
        window.winit_window.set_minimized(false);
        // Don't start maximized - causes rendering issues
        // window.winit_window.set_maximized(true);
        window.winit_window.focus_window();
        window.winit_window.request_redraw();

        window
    }

    fn toolbar_height(&self) -> f32 {
        self.host_gui
            .as_ref()
            .map(|gui| gui.borrow().toolbar_height())
            .unwrap_or(0.0)
    }

    fn blit_webview_to_window(&self) {
        self.rendering_context.make_current().ok();
        self.window_rendering_context.prepare_for_rendering();
        if let Some(callback) = self.rendering_context.render_to_parent_callback() {
            let size = self.rendering_context.size();
            let window = self.window_rendering_context.size();
            let target = Rect::new(
                Point2D::new(0, window.height as i32 - size.height as i32),
                Size2D::new(size.width as i32, size.height as i32),
            );
            callback(&self.rendering_context.glow_gl_api(), target);
        }
        self.window_rendering_context.present();
    }

    fn chrome_view(&self, window: &ServoShellWindow) -> ChromeView {
        let webview = window.active_webview();
        let policy = crate::current_policy().unwrap_or_else(crate::Policy::compass);
        let stored = webview
            .as_ref()
            .and_then(|webview| webview.url().map(|url| url.as_str().to_string()))
            .unwrap_or_default();
        if !stored.is_empty() {
            crate::show_committed_for_stored(&stored);
        }
        let can_go_back = webview
            .as_ref()
            .map(|webview| webview.can_go_back())
            .unwrap_or(false);
        let can_go_forward = webview
            .as_ref()
            .map(|webview| webview.can_go_forward())
            .unwrap_or(false);
        let load_error = crate::last_load_failure()
            .filter(|failure| window.webview_ids().len() <= 1 || failure.url == stored)
            .map(|failure| failure.chrome_line())
            .unwrap_or_default();
        if !load_error.is_empty() {
            chrome::set_current_loading(false);
        } else if let Some(webview) = webview.as_ref() {
            let pending = chrome::webview_load_pending(webview.id());
            let status_loading = matches!(
                webview.load_status(),
                servo::LoadStatus::Started | servo::LoadStatus::HeadParsed
            );
            chrome::set_current_loading(pending || status_loading);
        } else {
            chrome::set_current_loading(false);
        }
        let loading = chrome::current_loading();
        chrome::set_current_history(can_go_back, can_go_forward);
        let tabs: Vec<_> = window
            .webviews()
            .into_iter()
            .map(|(_, tab)| {
                let title = tab
                    .page_title()
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "New tab".into());
                crate::embed::chrome::ChromeTab {
                    title,
                    active: window.is_active_webview(tab.id()),
                }
            })
            .collect();
        let active_tab = tabs.iter().position(|tab| tab.active).unwrap_or(0);
        chrome::set_current_tabs(tabs.len().max(1), active_tab);
        ChromeView {
            url: chrome::chrome_url_for_view(&stored),
            hover: chrome::chrome_hover_for_view(&stored),
            title: webview
                .as_ref()
                .and_then(|webview| webview.page_title().map(|title| title.to_string()))
                .unwrap_or_else(|| self.window_title.clone()),
            tcp: policy.tcp,
            tor: policy.tor,
            can_go_back,
            can_go_forward,
            loading,
            load_error,
            tabs,
        }
    }

    fn apply_commands(
        &self,
        state: &Rc<RunningAppState>,
        window: &ServoShellWindow,
        commands: Vec<ChromeCommand>,
    ) {
        for command in commands {
            match command {
                ChromeCommand::NewTab => window.open_tab(state.clone()),
                ChromeCommand::CloseTab => window.close_active_tab(),
                ChromeCommand::SelectTab(index) => window.select_tab(index),
                ChromeCommand::Quit => window.schedule_close(),
                ChromeCommand::NewIdentity => state.apply_new_identity(window),
                other => {
                    let Some(webview) = window.active_webview() else {
                        continue;
                    };
                    match other {
                        ChromeCommand::Navigate(url) => {
                            if let Some(servo_url) = chrome::servo_url_for_navigation(&url) {
                                chrome::mark_webview_load_started(webview.id());
                                webview.load(servo_url);
                            }
                        }
                        ChromeCommand::Back => {
                            webview.go_back(1);
                        }
                        ChromeCommand::Forward => {
                            webview.go_forward(1);
                        }
                        ChromeCommand::Reload => {
                            chrome::mark_webview_load_started(webview.id());
                            webview.reload();
                        }
                        ChromeCommand::Stop => {
                            crate::stop_active_loads();
                            chrome::clear_webview_load_pending(webview.id());
                            chrome::set_current_loading(false);
                            webview.evaluate_javascript("window.stop()", |_| {});
                        }
                        ChromeCommand::SetTcp(_)
                        | ChromeCommand::SetStickyHost(_)
                        | ChromeCommand::SetEgress { .. }
                        | ChromeCommand::SetProtocol { .. }
                        | ChromeCommand::SetSecurity { .. } => {
                            if chrome::apply_policy_command(&other) {
                                for (_, tab) in window.webviews() {
                                    chrome::mark_webview_load_started(tab.id());
                                    tab.reload();
                                }
                            }
                        }
                        ChromeCommand::NewTab
                        | ChromeCommand::CloseTab
                        | ChromeCommand::SelectTab(_)
                        | ChromeCommand::NewIdentity
                        | ChromeCommand::Quit => {}
                    }
                }
            }
        }
    }

    pub(crate) fn rendering_context(&self) -> Rc<OffscreenRenderingContext> {
        self.rendering_context.clone()
    }

    pub(crate) fn window_rendering_context(&self) -> Rc<WindowRenderingContext> {
        self.window_rendering_context.clone()
    }

    fn pointer_over_chrome(&self, position: PhysicalPosition<f64>) -> bool {
        let Some(gui) = &self.host_gui else {
            return false;
        };
        let scale = self.hidpi_scale_factor().get();
        let x = position.x as f32 / scale;
        let y = position.y as f32 / scale;
        !gui.borrow().page_rect().contains(x, y)
    }

    fn page_origin(&self) -> (f32, f32) {
        self.host_gui
            .as_ref()
            .map(|gui| {
                let rect = gui.borrow().page_rect();
                (rect.min_x, rect.min_y)
            })
            .unwrap_or((0.0, 0.0))
    }

    pub(crate) fn apply_pending_host_commands(
        &self,
        state: &Rc<RunningAppState>,
        window: &ServoShellWindow,
    ) {
        let pending = chrome::take_commands();
        if !pending.is_empty() {
            self.apply_commands(state, window, pending);
            self.winit_window.request_redraw();
        }
    }

    pub(crate) fn for_each_active_dialog(
        &self,
        window: &ServoShellWindow,
        callback: impl Fn(&mut Dialog) -> bool,
    ) {
        let Some(active_webview) = window.active_webview() else {
            return;
        };
        let mut dialogs = self.dialogs.borrow_mut();
        let Some(dialogs) = dialogs.get_mut(&active_webview.id()) else {
            return;
        };
        if dialogs.is_empty() {
            return;
        }
        dialogs.retain_mut(callback);
    }

    fn add_dialog(&self, webview_id: WebViewId, dialog: Dialog) {
        self.dialogs
            .borrow_mut()
            .entry(webview_id)
            .or_default()
            .push(dialog);
        self.winit_window.request_redraw();
    }

    fn remove_dialog(&self, webview_id: WebViewId, embedder_control_id: EmbedderControlId) {
        let mut dialogs = self.dialogs.borrow_mut();
        if let Some(dialogs) = dialogs.get_mut(&webview_id) {
            dialogs.retain(|dialog| dialog.embedder_control_id() != Some(embedder_control_id));
        }
        dialogs.retain(|_, dialogs| !dialogs.is_empty());
    }

    fn has_active_dialog_for_webview(&self, webview_id: WebViewId) -> bool {
        let mut dialogs = self.dialogs.borrow_mut();
        dialogs.retain(|_, dialogs| !dialogs.is_empty());
        dialogs.contains_key(&webview_id)
    }

    fn dialog_captures_input(&self, window: &ServoShellWindow) -> bool {
        window
            .active_webview()
            .is_some_and(|webview| self.has_active_dialog_for_webview(webview.id()))
    }
}

impl PlatformWindow for Window {
    fn screen_geometry(&self) -> ScreenGeometry {
        let hidpi_factor = self.hidpi_scale_factor();
        let screen_size = self.screen_size.to_f32() * hidpi_factor;
        let available_screen_size = if let Some(gui) = &self.host_gui {
            let rect = gui.borrow().page_rect();
            let width = ((rect.max_x - rect.min_x) * hidpi_factor.get()).max(1.0);
            let height = ((rect.max_y - rect.min_y) * hidpi_factor.get()).max(1.0);
            Size2D::new(width.min(screen_size.width), height.min(screen_size.height))
        } else {
            let toolbar_size = Size2D::new(0.0, self.toolbar_height());
            screen_size - toolbar_size
        };

        let window_rect = DeviceIntRect::from_origin_and_size(
            winit_position_to_euclid_point(self.winit_window.outer_position().unwrap_or_default()),
            winit_size_to_euclid_size(self.winit_window.outer_size()).to_i32(),
        );

        ScreenGeometry {
            size: screen_size.to_i32(),
            available_size: available_screen_size.to_i32(),
            window_rect,
        }
    }

    fn device_hidpi_scale_factor(&self) -> Scale<f32, DeviceIndependentPixel, DevicePixel> {
        Scale::new(self.winit_window.scale_factor() as f32)
    }

    fn hidpi_scale_factor(&self) -> Scale<f32, DeviceIndependentPixel, DevicePixel> {
        self.device_pixel_ratio_override
            .map(Scale::new)
            .unwrap_or_else(|| self.device_hidpi_scale_factor())
    }

    fn rebuild_user_interface(&self, _: &RunningAppState, _: &ServoShellWindow) {
        // No browser UI to rebuild in Rigging
    }

    fn update_user_interface_state(&self, _: &RunningAppState, window: &ServoShellWindow) -> bool {
        // Update window title from active webview
        if let Some(webview) = window.active_webview() {
            let title = webview
                .page_title()
                .filter(|title| !title.is_empty())
                .map(|title| title.to_string())
                .or_else(|| webview.url().map(|url| url.to_string()))
                .unwrap_or_else(|| INITIAL_WINDOW_TITLE.to_string());

            let title = if self.host_gui.is_some() {
                format!("{} — {}", self.window_title, title)
            } else {
                title
            };
            self.winit_window.set_title(&title);
            chrome::set_current_title(title);
        }
        false // No UI state changed
    }

    fn request_repaint(&self, _: &ServoShellWindow) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static REQUEST_COUNT: AtomicU64 = AtomicU64::new(0);
        let count = REQUEST_COUNT.fetch_add(1, Ordering::Relaxed);
        if count % 1000 == 0 {
            eprintln!("[REQUEST_REPAINT] Request #{}", count + 1);
        }
        trace!("📢 Requesting window redraw from winit");
        self.winit_window.request_redraw();
    }

    fn request_resize(&self, _: &WebView, new_outer_size: DeviceIntSize) -> Option<DeviceIntSize> {
        let inner_size = self.winit_window.inner_size();
        let outer_size = self.winit_window.outer_size();
        let decoration_size: DeviceIntSize = Size2D::new(
            outer_size.height - inner_size.height,
            outer_size.width - inner_size.width,
        )
        .cast();

        let screen_size = (self.screen_size.to_f32() * self.hidpi_scale_factor()).to_i32();
        let new_outer_size =
            new_outer_size.clamp(MIN_WINDOW_INNER_SIZE + decoration_size, screen_size * 2);

        if outer_size.width == new_outer_size.width as u32
            && outer_size.height == new_outer_size.height as u32
        {
            return Some(new_outer_size);
        }

        let new_inner_size = new_outer_size - decoration_size;
        self.winit_window
            .request_inner_size(PhysicalSize::new(
                new_inner_size.width,
                new_inner_size.height,
            ))
            .map(|resulting_size| {
                DeviceIntSize::new(
                    resulting_size.width as i32 + decoration_size.width,
                    resulting_size.height as i32 + decoration_size.height,
                )
            })
    }

    fn window_rect(&self) -> DeviceIndependentIntRect {
        let outer_size = self.winit_window.outer_size();
        let scale = self.hidpi_scale_factor();
        let outer_size = winit_size_to_euclid_size(outer_size).to_i32();

        let origin = self
            .winit_window
            .outer_position()
            .map(winit_position_to_euclid_point)
            .unwrap_or_default();

        convert_rect_to_css_pixel(
            DeviceIntRect::from_origin_and_size(origin, outer_size),
            scale,
        )
    }

    fn set_position(&self, point: DeviceIntPoint) {
        self.winit_window
            .set_outer_position::<PhysicalPosition<i32>>(PhysicalPosition::new(point.x, point.y))
    }

    fn set_fullscreen(&self, state: bool) {
        if self.fullscreen.get() != state {
            self.winit_window.set_fullscreen(if state {
                Some(winit::window::Fullscreen::Borderless(Some(
                    self.monitor.clone(),
                )))
            } else {
                None
            });
        }
        self.fullscreen.set(state);
    }

    fn get_fullscreen(&self) -> bool {
        self.fullscreen.get()
    }

    fn set_cursor(&self, cursor: Cursor) {
        use winit::window::CursorIcon;

        let winit_cursor = match cursor {
            Cursor::Default => CursorIcon::Default,
            Cursor::Pointer => CursorIcon::Pointer,
            Cursor::ContextMenu => CursorIcon::ContextMenu,
            Cursor::Help => CursorIcon::Help,
            Cursor::Progress => CursorIcon::Progress,
            Cursor::Wait => CursorIcon::Wait,
            Cursor::Cell => CursorIcon::Cell,
            Cursor::Crosshair => CursorIcon::Crosshair,
            Cursor::Text => CursorIcon::Text,
            Cursor::VerticalText => CursorIcon::VerticalText,
            Cursor::Alias => CursorIcon::Alias,
            Cursor::Copy => CursorIcon::Copy,
            Cursor::Move => CursorIcon::Move,
            Cursor::NoDrop => CursorIcon::NoDrop,
            Cursor::NotAllowed => CursorIcon::NotAllowed,
            Cursor::Grab => CursorIcon::Grab,
            Cursor::Grabbing => CursorIcon::Grabbing,
            Cursor::EResize => CursorIcon::EResize,
            Cursor::NResize => CursorIcon::NResize,
            Cursor::NeResize => CursorIcon::NeResize,
            Cursor::NwResize => CursorIcon::NwResize,
            Cursor::SResize => CursorIcon::SResize,
            Cursor::SeResize => CursorIcon::SeResize,
            Cursor::SwResize => CursorIcon::SwResize,
            Cursor::WResize => CursorIcon::WResize,
            Cursor::EwResize => CursorIcon::EwResize,
            Cursor::NsResize => CursorIcon::NsResize,
            Cursor::NeswResize => CursorIcon::NeswResize,
            Cursor::NwseResize => CursorIcon::NwseResize,
            Cursor::ColResize => CursorIcon::ColResize,
            Cursor::RowResize => CursorIcon::RowResize,
            Cursor::AllScroll => CursorIcon::AllScroll,
            Cursor::ZoomIn => CursorIcon::ZoomIn,
            Cursor::ZoomOut => CursorIcon::ZoomOut,
            Cursor::None => {
                self.winit_window.set_cursor_visible(false);
                return;
            }
        };
        self.winit_window.set_cursor(winit_cursor);
        self.winit_window.set_cursor_visible(true);
    }

    fn id(&self) -> ServoShellWindowId {
        let id: u64 = self.winit_window.id().into();
        id.into()
    }

    fn maximize(&self, _: &WebView) {
        self.winit_window.set_maximized(true);
    }

    fn rendering_context(&self) -> Rc<dyn RenderingContext> {
        self.rendering_context.clone() as Rc<dyn RenderingContext>
    }

    fn focused(&self) -> bool {
        self.winit_window.has_focus()
    }

    // Override trait's empty default implementation
    fn handle_winit_window_event(
        &self,
        state: Rc<RunningAppState>,
        window: &ServoShellWindow,
        event: WindowEvent,
    ) {
        if let Some(gui) = &self.host_gui {
            let response = gui.borrow_mut().on_window_event(&self.winit_window, &event);
            if response.repaint && event != WindowEvent::RedrawRequested {
                self.winit_window.request_redraw();
            }
        }

        match event {
            WindowEvent::Resized(new_size) => {
                info!("Window resized to {:?}", new_size);
                self.inner_size.set(new_size);
                self.window_rendering_context.resize(new_size);
                if chrome::host_draws_window_frame() {
                    self.rendering_context.resize(PhysicalSize::new(
                        new_size.width.max(1),
                        new_size.height.max(1),
                    ));
                } else {
                    let toolbar_px =
                        (self.toolbar_height() * self.hidpi_scale_factor().get()).round() as u32;
                    self.rendering_context.resize(PhysicalSize::new(
                        new_size.width.max(1),
                        new_size.height.saturating_sub(toolbar_px).max(1),
                    ));
                }
            }
            WindowEvent::CloseRequested => {
                eprintln!("[CLOSE_REQUESTED] ========== User clicked close button ==========");
                info!("Window close requested - scheduling window close");
                window.schedule_close();
            }
            WindowEvent::ModifiersChanged(new_modifiers) => {
                trace!("Modifiers changed: {:?}", new_modifiers.state());
                self.modifiers_state.set(new_modifiers.state());
            }
            WindowEvent::RedrawRequested => {
                use std::sync::atomic::{AtomicU64, Ordering};
                static REDRAW_COUNT: AtomicU64 = AtomicU64::new(0);
                let count = REDRAW_COUNT.fetch_add(1, Ordering::Relaxed);
                if count % 1000 == 0 {
                    eprintln!("[REDRAW_REQUESTED] Event #{}", count + 1);
                }
                let pending = chrome::take_commands();
                if !pending.is_empty() {
                    self.apply_commands(&state, window, pending);
                }
                if let Some(gui) = &self.host_gui {
                    let view = self.chrome_view(window);
                    let commands = gui.borrow_mut().update_and_paint(
                        &self.winit_window,
                        window.active_webview(),
                        &view,
                        |ctx, webview_rect| {
                            self.for_each_active_dialog(window, |dialog| {
                                dialog.update(ctx, webview_rect)
                            });
                        },
                    );
                    self.apply_commands(&state, window, commands);
                } else {
                    window.repaint_webviews();
                    self.blit_webview_to_window();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                info!("Scale factor changed to {}", scale_factor);
            }
            WindowEvent::Focused(focused) => {
                info!("Window focus changed: {}", focused);
            }
            WindowEvent::ThemeChanged(_) => {
                self.winit_window.request_redraw();
            }
            WindowEvent::Occluded(occluded) => {
                trace!("Window occluded: {}", occluded);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_mouse_position.set(Some(position));
                if self.pointer_over_chrome(position) || self.dialog_captures_input(window) {
                    return;
                }
                if let Some(webview) = window.active_webview() {
                    let mut point = winit_position_to_euclid_point(PhysicalPosition::new(
                        position.x as i32,
                        position.y as i32,
                    ))
                    .to_f32();
                    let scale = self.hidpi_scale_factor().get();
                    let (origin_x, origin_y) = self.page_origin();
                    point.x -= origin_x * scale;
                    point.y -= origin_y * scale;
                    self.webview_relative_mouse_point.set(point);
                    webview.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(
                        point.into(),
                    )));
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.dialog_captures_input(window) {
                    return;
                }
                if let Some(webview) = window.active_webview() {
                    webview.notify_input_event(InputEvent::MouseLeftViewport(
                        MouseLeftViewportEvent::default(),
                    ));
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let over_chrome = self
                    .last_mouse_position
                    .get()
                    .is_some_and(|position| self.pointer_over_chrome(position));
                if over_chrome || self.dialog_captures_input(window) {
                    return;
                }
                if let Some(webview) = window.active_webview() {
                    let mouse_button = match button {
                        MouseButton::Left => ServoMouseButton::Primary,
                        MouseButton::Right => ServoMouseButton::Secondary,
                        MouseButton::Middle => ServoMouseButton::Auxiliary,
                        MouseButton::Back => ServoMouseButton::Back,
                        MouseButton::Forward => ServoMouseButton::Forward,
                        MouseButton::Other(value) => ServoMouseButton::Other(value),
                    };
                    let action = match state {
                        ElementState::Pressed => MouseButtonAction::Down,
                        ElementState::Released => MouseButtonAction::Up,
                    };
                    webview.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                        action,
                        mouse_button,
                        self.webview_relative_mouse_point.get().into(),
                    )));
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let over_chrome = self
                    .last_mouse_position
                    .get()
                    .is_some_and(|position| self.pointer_over_chrome(position));
                if over_chrome || self.dialog_captures_input(window) {
                    return;
                }
                if let Some(webview) = window.active_webview() {
                    let (delta_x, delta_y, mode) = match delta {
                        MouseScrollDelta::LineDelta(delta_x, delta_y) => (
                            (delta_x * LINE_WIDTH) as f64,
                            (delta_y * LINE_HEIGHT) as f64,
                            WheelMode::DeltaPixel,
                        ),
                        MouseScrollDelta::PixelDelta(delta) => {
                            (delta.x, delta.y, WheelMode::DeltaPixel)
                        }
                    };
                    let delta = WheelDelta {
                        x: delta_x,
                        y: delta_y,
                        z: 0.0,
                        mode,
                    };
                    let point = self.webview_relative_mouse_point.get();
                    webview.notify_input_event(InputEvent::Wheel(WheelEvent::new(
                        delta,
                        point.into(),
                        keyboard_modifiers_from_winit_modifiers(self.modifiers_state.get()),
                    )));
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let modifiers = self.modifiers_state.get();
                let app_shortcut = chrome::host_chrome_installed()
                    && (modifiers.control_key() || modifiers.super_key() || modifiers.alt_key());
                if self.dialog_captures_input(window)
                    || app_shortcut
                    || self
                        .host_gui
                        .as_ref()
                        .is_some_and(|gui| gui.borrow().wants_keyboard())
                {
                    return;
                }
                if let Some(webview) = window.active_webview() {
                    let keyboard = keyboard_event_from_winit(&event, self.modifiers_state.get());
                    webview.notify_input_event(InputEvent::Keyboard(keyboard));
                }
            }
            other => {
                trace!("Window event: {:?}", other);
            }
        }
    }

    fn handle_winit_app_event(
        &self,
        _state: Rc<RunningAppState>,
        _window: &ServoShellWindow,
        _app_event: super::event_loop::AppEvent,
    ) {
        // No custom app event handling needed for Rigging (no egui/accessibility)
    }

    fn show_embedder_control(&self, webview_id: WebViewId, embedder_control: EmbedderControl) {
        match embedder_control {
            EmbedderControl::SelectElement(prompt) => {
                self.add_dialog(webview_id, Dialog::new_select_element_dialog(prompt));
            }
            EmbedderControl::SimpleDialog(simple_dialog) => {
                self.add_dialog(webview_id, Dialog::new_simple_dialog(simple_dialog));
            }
            EmbedderControl::FilePicker(file_picker) => {
                self.add_dialog(webview_id, Dialog::new_file_dialog(file_picker));
            }
            _ => {}
        }
    }

    fn hide_embedder_control(&self, webview_id: WebViewId, embedder_control_id: EmbedderControlId) {
        self.remove_dialog(webview_id, embedder_control_id);
        self.winit_window.request_redraw();
    }

    fn dismiss_embedder_controls_for_webview(&self, webview_id: WebViewId) {
        self.dialogs.borrow_mut().remove(&webview_id);
    }
}
