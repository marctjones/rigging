/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! WebDriver embedder commands for the copied servoshell host.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use log::warn;
use servo::{
    EmbedderControl, EmbedderControlId, NewWindowTypeHint, SimpleDialog, WebDriverCommandMsg,
    WebDriverUserPrompt, WebDriverUserPromptAction, WebViewId,
};
use servo::ServoUrl;

use crate::servoshell::running_app_state::RunningAppState;
use crate::servoshell::window::PlatformWindow;

#[derive(Default)]
pub(crate) struct WebDriverEmbedderControls {
    embedder_controls: RefCell<HashMap<WebViewId, Vec<EmbedderControl>>>,
}

impl WebDriverEmbedderControls {
    pub(crate) fn show_embedder_control(
        &self,
        webview_id: WebViewId,
        embedder_control: EmbedderControl,
    ) {
        self.embedder_controls
            .borrow_mut()
            .entry(webview_id)
            .or_default()
            .push(embedder_control)
    }

    pub(crate) fn hide_embedder_control(
        &self,
        webview_id: WebViewId,
        embedder_control_id: EmbedderControlId,
    ) {
        let mut embedder_controls = self.embedder_controls.borrow_mut();
        if let Some(controls) = embedder_controls.get_mut(&webview_id) {
            controls.retain(|control| control.id() != embedder_control_id);
        }
        embedder_controls.retain(|_, controls| !controls.is_empty());
    }

    pub(crate) fn current_active_dialog_webdriver_type(
        &self,
        webview_id: WebViewId,
    ) -> Option<WebDriverUserPrompt> {
        let embedder_controls = self.embedder_controls.borrow();
        match embedder_controls.get(&webview_id)?.last()? {
            EmbedderControl::SimpleDialog(SimpleDialog::Alert(..)) => {
                Some(WebDriverUserPrompt::Alert)
            },
            EmbedderControl::SimpleDialog(SimpleDialog::Confirm(..)) => {
                Some(WebDriverUserPrompt::Confirm)
            },
            EmbedderControl::SimpleDialog(SimpleDialog::Prompt(..)) => {
                Some(WebDriverUserPrompt::Prompt)
            },
            EmbedderControl::FilePicker { .. } => Some(WebDriverUserPrompt::File),
            EmbedderControl::SelectElement { .. } => Some(WebDriverUserPrompt::Default),
            _ => None,
        }
    }

    pub(crate) fn respond_to_active_simple_dialog(
        &self,
        webview_id: WebViewId,
        action: WebDriverUserPromptAction,
    ) -> Result<String, ()> {
        let mut embedder_controls = self.embedder_controls.borrow_mut();
        let Some(controls) = embedder_controls.get_mut(&webview_id) else {
            return Err(());
        };
        let Some(&EmbedderControl::SimpleDialog(simple_dialog)) = controls.last().as_ref() else {
            return Err(());
        };

        let result_text = simple_dialog.message().to_owned();
        if action == WebDriverUserPromptAction::Ignore {
            return Ok(result_text);
        }

        let Some(EmbedderControl::SimpleDialog(simple_dialog)) = controls.pop() else {
            return Err(());
        };
        match action {
            WebDriverUserPromptAction::Accept => simple_dialog.confirm(),
            WebDriverUserPromptAction::Dismiss => simple_dialog.dismiss(),
            WebDriverUserPromptAction::Ignore => unreachable!("Should have returned early above"),
        }
        Ok(result_text)
    }

    pub(crate) fn message_of_newest_dialog(&self, webview_id: WebViewId) -> Option<String> {
        let embedder_controls = self.embedder_controls.borrow();
        match embedder_controls.get(&webview_id)?.last()? {
            EmbedderControl::SimpleDialog(simple_dialog) => Some(simple_dialog.message().into()),
            _ => None,
        }
    }

    pub(crate) fn set_prompt_value_of_newest_dialog(&self, webview_id: WebViewId, text: String) {
        let mut embedder_controls = self.embedder_controls.borrow_mut();
        let Some(controls) = embedder_controls.get_mut(&webview_id) else {
            return;
        };
        let Some(&mut EmbedderControl::SimpleDialog(SimpleDialog::Prompt(ref mut prompt_dialog))) =
            controls.last_mut()
        else {
            return;
        };
        prompt_dialog.set_current_value(&text);
    }
}

impl RunningAppState {
    pub(crate) fn handle_webdriver_messages(
        self: &Rc<Self>,
        create_platform_window: Option<&dyn Fn(ServoUrl) -> Rc<dyn PlatformWindow>>,
    ) {
        let Some(webdriver_receiver) = self.webdriver_receiver() else {
            return;
        };

        while let Ok(msg) = webdriver_receiver.try_recv() {
            match msg {
                WebDriverCommandMsg::ResetAllCookies(sender) => {
                    self.servo().site_data_manager().clear_cookies(None);
                    let _ = sender.send(());
                },
                WebDriverCommandMsg::Shutdown => {
                    self.schedule_exit();
                },
                WebDriverCommandMsg::IsWebViewOpen(webview_id, sender) => {
                    let context = self.webview_by_id(webview_id);
                    sender.send_or_warn(context.is_some());
                },
                WebDriverCommandMsg::IsBrowsingContextOpen(..)
                | WebDriverCommandMsg::IsNavigationInProgress(..) => {
                    self.servo().execute_webdriver_command(msg);
                },
                WebDriverCommandMsg::AddLoadStatusSender(webview_id, ref sender) => {
                    self.set_load_status_sender(webview_id, sender.clone());
                    self.servo().execute_webdriver_command(msg);
                },
                WebDriverCommandMsg::RemoveLoadStatusSender(webview_id) => {
                    self.remove_load_status_sender(webview_id);
                    self.servo().execute_webdriver_command(msg);
                },
                WebDriverCommandMsg::NewWindow(type_hint, response_sender) => {
                    let url = ServoUrl::parse("about:blank").unwrap();
                    let new_webview = match (type_hint, create_platform_window) {
                        (
                            NewWindowTypeHint::Window | NewWindowTypeHint::Auto,
                            Some(create_platform_window),
                        ) => {
                            let platform_window = create_platform_window(url.clone());
                            self.create_window(
                                platform_window,
                                url,
                                servo::RequestTransport::Tcp,
                                None,
                            );
                            self.any_window()
                                .active_webview()
                                .expect("new WebDriver window should have a WebView")
                        },
                        _ => self.any_window().create_toplevel_webview(
                            self.clone(),
                            url,
                            servo::RequestTransport::Tcp,
                            None,
                        ),
                    };

                    if let Err(error) = response_sender.send(new_webview.id()) {
                        warn!("Failed to send response of NewWebview: {error}");
                    }
                },
                WebDriverCommandMsg::CloseWebView(webview_id, response_sender) => {
                    let Some(webview) = self.webview_by_id(webview_id) else {
                        continue;
                    };
                    self.window_for_webview_id(webview.id())
                        .close_webview(webview_id);
                    if let Err(error) = response_sender.send(()) {
                        warn!("Failed to send response of CloseWebView: {error}");
                    }
                },
                WebDriverCommandMsg::SelectWebViewForInteraction(webview_id) => {
                    let Some(webview) = self.webview_by_id(webview_id) else {
                        continue;
                    };
                    self.window_for_webview_id(webview.id())
                        .activate_webview(webview_id);
                },
                WebDriverCommandMsg::FocusBrowsingContext(..) => {
                    self.servo().execute_webdriver_command(msg);
                },
                WebDriverCommandMsg::GetAllWebViews(response_sender) => {
                    let webviews = self
                        .windows()
                        .values()
                        .flat_map(|window| window.webview_ids())
                        .collect();
                    if let Err(error) = response_sender.send(webviews) {
                        warn!("Failed to send response of GetAllWebViews: {error}");
                    }
                },
                WebDriverCommandMsg::GetWindowRect(webview_id, response_sender) => {
                    let Some(webview) = self.webview_by_id(webview_id) else {
                        continue;
                    };
                    let platform_window = self.platform_window_for_webview_id(webview.id());
                    if let Err(error) = response_sender.send(platform_window.window_rect()) {
                        warn!("Failed to send response of GetWindowSize: {error}");
                    }
                },
                WebDriverCommandMsg::MaximizeWebView(webview_id, response_sender) => {
                    let Some(webview) = self.webview_by_id(webview_id) else {
                        continue;
                    };
                    let platform_window = self.platform_window_for_webview_id(webview.id());
                    platform_window.maximize(&webview);

                    if let Err(error) = response_sender.send(platform_window.window_rect()) {
                        warn!("Failed to send response of GetWindowSize: {error}");
                    }
                },
                WebDriverCommandMsg::SetWindowRect(webview_id, requested_rect, size_sender) => {
                    let Some(webview) = self.webview_by_id(webview_id) else {
                        continue;
                    };

                    let platform_window = self.platform_window_for_webview_id(webview.id());
                    let scale = platform_window.hidpi_scale_factor();

                    let requested_physical_rect =
                        (requested_rect.to_f32() * scale).round().to_i32();

                    platform_window.request_resize(&webview, requested_physical_rect.size());
                    platform_window.set_position(requested_physical_rect.min);

                    if let Err(error) = size_sender.send(platform_window.window_rect()) {
                        warn!("Failed to send window size: {error}");
                    }
                },
                WebDriverCommandMsg::GetViewportSize(webview_id, response_sender) => {
                    let Some(webview) = self.webview_by_id(webview_id) else {
                        continue;
                    };
                    let platform_window = self.platform_window_for_webview_id(webview.id());
                    let size = platform_window.rendering_context().size2d().to_f32()
                        / platform_window.hidpi_scale_factor();
                    if let Err(error) = response_sender.send(size) {
                        warn!("Failed to send response of GetViewportSize: {error}");
                    }
                },
                WebDriverCommandMsg::GetWebViewSelectedForInteraction(sender) => {
                    let selected_webview = self
                        .focused_window()
                        .and_then(|window| window.active_webview())
                        .or_else(|| {
                            self.windows()
                                .values()
                                .find_map(|window| window.active_webview())
                        })
                        .map(|webview| webview.id());
                    if let Err(error) = sender.send(selected_webview) {
                        warn!(
                            "Failed to send response of GetWebViewSelectedForInteraction: {error}"
                        );
                    };
                },
                WebDriverCommandMsg::LoadUrl(webview_id, url) => {
                    self.handle_webdriver_load_url(webview_id, url);
                },
                WebDriverCommandMsg::Refresh(webview_id) => {
                    if let Some(webview) = self.webview_by_id(webview_id) {
                        webview.reload();
                    }
                },
                WebDriverCommandMsg::GoBack(webview_id) => {
                    if let Some(webview) = self.webview_by_id(webview_id) {
                        webview.go_back(1);
                    }
                },
                WebDriverCommandMsg::GoForward(webview_id) => {
                    if let Some(webview) = self.webview_by_id(webview_id) {
                        webview.go_forward(1);
                    }
                },
                WebDriverCommandMsg::InputEvent(webview_id, input_event, response_sender) => {
                    self.handle_webdriver_input_event(webview_id, input_event, response_sender);
                },
                WebDriverCommandMsg::ScriptCommand(_, ref webdriver_script_command) => {
                    self.handle_webdriver_script_command(webdriver_script_command);
                    self.servo().execute_webdriver_command(msg);
                },
                WebDriverCommandMsg::CurrentUserPrompt(webview_id, response_sender) => {
                    let current_dialog = self
                        .webdriver_embedder_controls
                        .borrow()
                        .current_active_dialog_webdriver_type(webview_id);
                    if let Err(error) = response_sender.send(current_dialog) {
                        warn!("Failed to send response of CurrentUserPrompt: {error}");
                    };
                },
                WebDriverCommandMsg::HandleUserPrompt(webview_id, action, response_sender) => {
                    let result = self
                        .webdriver_embedder_controls
                        .borrow()
                        .respond_to_active_simple_dialog(webview_id, action);
                    if let Err(error) = response_sender.send(result) {
                        warn!("Failed to send response of HandleUserPrompt: {error}");
                    };
                },
                WebDriverCommandMsg::GetAlertText(webview_id, response_sender) => {
                    let response = match self
                        .webdriver_embedder_controls
                        .borrow()
                        .message_of_newest_dialog(webview_id)
                    {
                        Some(text) => Ok(text),
                        None => Err(()),
                    };

                    if let Err(error) = response_sender.send(response) {
                        warn!("Failed to send response of GetAlertText: {error}");
                    };
                },
                WebDriverCommandMsg::SendAlertText(webview_id, text) => {
                    self.webdriver_embedder_controls
                        .borrow()
                        .set_prompt_value_of_newest_dialog(webview_id, text);
                },
                WebDriverCommandMsg::TakeScreenshot(webview_id, rect, result_sender) => {
                    self.handle_webdriver_screenshot(webview_id, rect, result_sender);
                },
            };
        }
    }
}
