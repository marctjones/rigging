/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Page dialogs and `<select>` dropdowns for the headed window.
//!
//! Servo asks the embedder to show these. The window paints them and
//! sends the user's choice back so the page can continue.

use servo::{
    AlertDialog, ConfirmDialog, DeviceIntRect, EmbedderControlId, PromptDialog, SelectElement,
    SelectElementOption, SelectElementOptionOrOptgroup, SimpleDialog,
};

/// The minimum width of dialog boxes, for the sake of consistency.
const MINIMUM_UI_ELEMENT_WIDTH: f32 = 150.0;

pub(crate) enum Dialog {
    Alert(Option<AlertDialog>),
    Confirm(Option<ConfirmDialog>),
    Prompt(Option<PromptDialog>),
    SelectElement { maybe_prompt: Option<SelectElement> },
}

impl Dialog {
    pub(crate) fn new_simple_dialog(dialog: SimpleDialog) -> Self {
        match dialog {
            SimpleDialog::Alert(alert_dialog) => Self::Alert(Some(alert_dialog)),
            SimpleDialog::Confirm(confirm_dialog) => Self::Confirm(Some(confirm_dialog)),
            SimpleDialog::Prompt(prompt_dialog) => Self::Prompt(Some(prompt_dialog)),
        }
    }

    pub(crate) fn new_select_element_dialog(prompt: SelectElement) -> Self {
        Dialog::SelectElement {
            maybe_prompt: Some(prompt),
        }
    }

    /// Returns false if the dialog has been closed, or true otherwise.
    pub(crate) fn update(&mut self, ctx: &egui::Context, webview_rect: egui::Rect) -> bool {
        enum DialogAction {
            Dismiss,
            Submit,
            Continue,
        }

        match self {
            Dialog::Alert(maybe_alert_dialog) => {
                let Some(alert_dialog) = maybe_alert_dialog else {
                    return false;
                };

                let mut is_open = true;
                egui::Modal::new("Alert".into()).show(ctx, |ui| {
                    make_dialog_label(alert_dialog.message(), ui, None);
                    egui::Sides::new().show(
                        ui,
                        |_ui| {},
                        |ui| {
                            if ui.button("Close").clicked()
                                || ui.input(|i| i.key_pressed(egui::Key::Escape))
                            {
                                is_open = false;
                            }
                        },
                    );
                });

                if !is_open {
                    if let Some(alert_dialog) = maybe_alert_dialog.take() {
                        alert_dialog.confirm();
                    }
                }
                is_open
            }
            Dialog::Confirm(maybe_confirm_dialog) => {
                let Some(confirm_dialog) = maybe_confirm_dialog else {
                    return false;
                };

                let mut dialog_action = DialogAction::Continue;
                egui::Modal::new("Confirm".into()).show(ctx, |ui| {
                    make_dialog_label(confirm_dialog.message(), ui, None);
                    egui::Sides::new().show(
                        ui,
                        |_ui| {},
                        |ui| {
                            if ui.button("Ok").clicked()
                                || ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                dialog_action = DialogAction::Submit;
                            }
                            if ui.button("Cancel").clicked()
                                || ui.input(|i| i.key_pressed(egui::Key::Escape))
                            {
                                dialog_action = DialogAction::Dismiss;
                            }
                        },
                    );
                });

                match dialog_action {
                    DialogAction::Dismiss => {
                        if let Some(confirm_dialog) = maybe_confirm_dialog.take() {
                            confirm_dialog.dismiss();
                        }
                        false
                    }
                    DialogAction::Submit => {
                        if let Some(confirm_dialog) = maybe_confirm_dialog.take() {
                            confirm_dialog.confirm();
                        }
                        false
                    }
                    DialogAction::Continue => true,
                }
            }
            Dialog::Prompt(maybe_prompt_dialog) => {
                let Some(prompt_dialog) = maybe_prompt_dialog else {
                    return false;
                };

                let mut dialog_action = DialogAction::Continue;
                egui::Modal::new("Prompt".into()).show(ctx, |ui| {
                    let mut prompt_text = prompt_dialog.current_value().to_owned();
                    make_dialog_label(prompt_dialog.message(), ui, Some(&mut prompt_text));
                    egui::Sides::new().show(
                        ui,
                        |_ui| {},
                        |ui| {
                            if ui.button("Ok").clicked()
                                || ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                prompt_dialog.set_current_value(&prompt_text);
                                dialog_action = DialogAction::Submit;
                            }
                            if ui.button("Cancel").clicked()
                                || ui.input(|i| i.key_pressed(egui::Key::Escape))
                            {
                                dialog_action = DialogAction::Dismiss;
                            }
                        },
                    );
                    prompt_dialog.set_current_value(&prompt_text);
                });
                match dialog_action {
                    DialogAction::Dismiss => {
                        if let Some(prompt_dialog) = maybe_prompt_dialog.take() {
                            prompt_dialog.dismiss();
                        }
                        false
                    }
                    DialogAction::Submit => {
                        if let Some(prompt_dialog) = maybe_prompt_dialog.take() {
                            prompt_dialog.confirm();
                        }
                        false
                    }
                    DialogAction::Continue => true,
                }
            }
            Dialog::SelectElement { maybe_prompt } => {
                let Some(prompt) = maybe_prompt else {
                    return false;
                };
                let mut is_open = true;

                let rect = Self::webview_rect_to_egui_rect(ctx, webview_rect, prompt.position());
                let area =
                    egui::Area::new(egui::Id::new("select-window")).fixed_pos(rect.left_bottom());

                let mut selected_options = prompt.selected_options();

                fn display_option(
                    ui: &mut egui::Ui,
                    option: &SelectElementOption,
                    selected_options: &mut Vec<usize>,
                    is_open: &mut bool,
                    in_group: bool,
                    allow_multiple: bool,
                ) {
                    let is_checked = selected_options.contains(&option.id);

                    let label_text = if in_group {
                        format!("   {}", option.label)
                    } else {
                        option.label.to_owned()
                    };
                    let label = if option.is_disabled {
                        egui::RichText::new(&label_text).strikethrough()
                    } else {
                        egui::RichText::new(&label_text)
                    };
                    let clickable_area = ui
                        .allocate_ui_with_layout(
                            [ui.available_width(), 0.0].into(),
                            egui::Layout::top_down_justified(egui::Align::LEFT),
                            |ui| ui.selectable_label(is_checked, label),
                        )
                        .inner;

                    if clickable_area.clicked() && !option.is_disabled {
                        if allow_multiple {
                            if let Some(position) =
                                selected_options.iter().position(|id| *id == option.id)
                            {
                                selected_options.remove(position);
                            } else {
                                selected_options.push(option.id);
                            }
                        } else {
                            selected_options.clear();
                            selected_options.push(option.id);
                        }
                        if !allow_multiple {
                            *is_open = false;
                        }
                    }

                    if clickable_area.hovered() && option.is_disabled {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                    }

                    if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                        *is_open = false;
                    }
                }

                let modal = egui::Modal::new("select_element_picker".into()).area(area);
                let backdrop_response = modal
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for option_or_optgroup in prompt.options() {
                                match &option_or_optgroup {
                                    SelectElementOptionOrOptgroup::Option(option) => {
                                        display_option(
                                            ui,
                                            option,
                                            &mut selected_options,
                                            &mut is_open,
                                            false,
                                            prompt.allow_select_multiple(),
                                        );
                                    }
                                    SelectElementOptionOrOptgroup::Optgroup { label, options } => {
                                        ui.label(egui::RichText::new(label).strong());

                                        for option in options {
                                            display_option(
                                                ui,
                                                option,
                                                &mut selected_options,
                                                &mut is_open,
                                                true,
                                                prompt.allow_select_multiple(),
                                            );
                                        }
                                    }
                                }
                            }
                        });
                    })
                    .backdrop_response;

                if backdrop_response.clicked() {
                    is_open = false;
                }

                prompt.select(selected_options);

                if !is_open {
                    maybe_prompt.take().unwrap().submit();
                }

                is_open
            }
        }
    }

    pub(crate) fn embedder_control_id(&self) -> Option<EmbedderControlId> {
        match self {
            Dialog::SelectElement { maybe_prompt, .. } => {
                maybe_prompt.as_ref().map(|element| element.id())
            }
            Dialog::Alert(_) | Dialog::Confirm(_) | Dialog::Prompt(_) => None,
        }
    }

    fn webview_rect_to_egui_rect(
        context: &egui::Context,
        webview_rect: egui::Rect,
        rect: DeviceIntRect,
    ) -> egui::Rect {
        let rect = rect.to_f32() / context.pixels_per_point();
        egui::Rect::from_min_max(
            egui::Pos2::new(rect.min.x, rect.min.y),
            egui::Pos2::new(rect.max.x, rect.max.y),
        )
        .translate(webview_rect.min.to_vec2())
    }
}

fn make_dialog_label(message: &str, ui: &mut egui::Ui, input_text: Option<&mut String>) {
    let mut frame = egui::Frame::default().inner_margin(10.0).begin(ui);
    frame.content_ui.set_min_width(MINIMUM_UI_ELEMENT_WIDTH);
    frame.content_ui.label(message);
    if let Some(input_text) = input_text {
        frame.content_ui.text_edit_singleline(input_text);
    }
    frame.end(ui);
}
