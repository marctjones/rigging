/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Host chrome composited around the Servo page.

use std::rc::Rc;

use egui_glow::{CallbackFn, EguiGlow};
use euclid::{Point2D, Rect, Size2D};
use servo::{OffscreenRenderingContext, RenderingContext, WebView};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use super::theme::{self, Appearance};
use crate::embed::chrome::{self, ChromeCommand, ChromeView};

/// Page rectangle in logical pixels, used to keep pointer events off chrome.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PageRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl PageRect {
    fn from_egui(rect: egui::Rect) -> Self {
        Self {
            min_x: rect.min.x,
            min_y: rect.min.y,
            max_x: rect.max.x,
            max_y: rect.max.y,
        }
    }

    pub(crate) fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.min_x && y >= self.min_y && x < self.max_x && y < self.max_y
    }
}

pub(crate) struct HostGui {
    context: EguiGlow,
    rendering_context: Rc<OffscreenRenderingContext>,
    toolbar_height: f32,
    page_rect: PageRect,
    appearance: Appearance,
}

impl HostGui {
    pub(crate) fn new(
        winit_window: &Window,
        event_loop: &ActiveEventLoop,
        rendering_context: Rc<OffscreenRenderingContext>,
    ) -> Self {
        rendering_context
            .make_current()
            .expect("Could not make window RenderingContext current");
        let context = EguiGlow::new(
            event_loop,
            rendering_context.glow_gl_api(),
            None,
            None,
            false,
        );
        theme::install_fonts(&context.egui_ctx);
        let (appearance, appearance_reported) = theme::detect_appearance(winit_window);
        theme::apply(&context.egui_ctx, appearance);
        if !appearance_reported {
            log::info!("Host appearance was not reported; using the light theme");
        }
        let scale = winit_window.scale_factor() as f32;
        let inner = winit_window.inner_size();
        let width = (inner.width as f32 / scale).max(1.0);
        let height = (inner.height as f32 / scale).max(1.0);
        Self {
            context,
            rendering_context,
            toolbar_height: chrome::host_toolbar_height(),
            page_rect: PageRect {
                min_x: 0.0,
                min_y: chrome::host_toolbar_height(),
                max_x: width,
                max_y: height,
            },
            appearance,
        }
    }

    pub(crate) fn toolbar_height(&self) -> f32 {
        self.toolbar_height
    }

    pub(crate) fn page_rect(&self) -> PageRect {
        self.page_rect
    }

    pub(crate) fn on_window_event(
        &mut self,
        winit_window: &Window,
        event: &WindowEvent,
    ) -> egui_winit::EventResponse {
        self.context.on_window_event(winit_window, event)
    }

    pub(crate) fn wants_keyboard(&self) -> bool {
        self.context.egui_ctx.egui_wants_keyboard_input()
    }

    pub(crate) fn update_and_paint(
        &mut self,
        winit_window: &Window,
        webview: Option<WebView>,
        view: &ChromeView,
        mut paint_dialogs: impl FnMut(&egui::Context, egui::Rect),
    ) -> Vec<ChromeCommand> {
        self.rendering_context
            .make_current()
            .expect("Could not make RenderingContext current");

        let (appearance, appearance_reported) = theme::detect_appearance(winit_window);
        if appearance != self.appearance {
            self.appearance = appearance;
            theme::apply(&self.context.egui_ctx, appearance);
        }
        let _ = appearance_reported;

        let mut commands = Vec::new();
        let rendering_context = self.rendering_context.clone();
        let toolbar_height = &mut self.toolbar_height;
        let page_rect = &mut self.page_rect;
        self.context.run(winit_window, |ctx| {
            theme::apply(ctx, appearance);
            if chrome::host_draws_window_frame() {
                commands = chrome::draw_host_frame(ctx, view);
            } else {
                let frame = theme::toolbar_frame(ctx);
                let outer = egui::Panel::top("host-toolbar")
                    .frame(frame)
                    .show_inside(ctx, |ui| {
                        commands = chrome::draw_host_chrome(ui, view);
                    });
                *toolbar_height = outer.response.rect.max.y;
            }

            let webview_rect = ctx.available_rect_before_wrap();
            *page_rect = PageRect::from_egui(webview_rect);
            if chrome::host_draws_window_frame() {
                *toolbar_height = webview_rect.min.y;
            }
            paint_dialogs(ctx, webview_rect);
            if !view.load_error.is_empty() {
                egui::Area::new(egui::Id::new("load-error"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(webview_rect.min + egui::vec2(16.0, 16.0))
                    .show(ctx, |ui| {
                        theme::dialog_frame(ui).show(ui, |ui| {
                            ui.set_max_width((webview_rect.width() - 48.0).max(240.0));
                            ui.heading("Could not load this page");
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(&view.load_error)
                                    .color(ui.visuals().error_fg_color),
                            );
                        });
                    });
            }
            let scale = ctx.pixels_per_point();
            let size = Size2D::new(webview_rect.width(), webview_rect.height()) * scale;
            if let Some(webview) = webview.as_ref() {
                if size != webview.size() {
                    webview.resize(winit::dpi::PhysicalSize::new(
                        size.width.max(1.0) as u32,
                        size.height.max(1.0) as u32,
                    ));
                }
                rendering_context.make_current().ok();
                rendering_context.prepare_for_rendering();
                webview.paint();
            }

            if let Some(render_to_parent) = rendering_context.render_to_parent_callback() {
                ctx.layer_painter(egui::LayerId::background())
                    .add(egui::PaintCallback {
                        rect: webview_rect,
                        callback: std::sync::Arc::new(CallbackFn::new(move |info, painter| {
                            let clip = info.viewport_in_pixels();
                            let rect_in_parent = Rect::new(
                                Point2D::new(clip.left_px, clip.from_bottom_px),
                                Size2D::new(clip.width_px, clip.height_px),
                            );
                            render_to_parent(painter.gl(), rect_in_parent);
                        })),
                    });
            }
        });

        self.rendering_context
            .parent_context()
            .prepare_for_rendering();
        self.context.paint(winit_window);
        self.rendering_context.parent_context().present();
        commands
    }
}
