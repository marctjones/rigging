/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Shared host look for the headed window.
//!
//! Compass chrome and Rigging dialogs use this theme so the toolbar, alerts,
//! and the file picker read as one product. Light and dark follow the OS
//! when winit or the platform reports appearance. X11 does not report a
//! theme through winit, so Linux reads the desktop color-scheme when it can.
//! If appearance cannot be read, the host uses light.

use std::process::Command;
use std::sync::Arc;

use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Style,
    TextStyle, Theme, ThemePreference, Visuals,
};
use winit::window::{Theme as WindowTheme, Window};

/// Light or dark host chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    fn egui_theme(self) -> Theme {
        match self {
            Self::Light => Theme::Light,
            Self::Dark => Theme::Dark,
        }
    }
}

/// Read the OS appearance for this window.
///
/// Returns `(appearance, reported)`. `reported` is false when neither winit
/// nor the platform named light or dark, and the host chose light.
pub(crate) fn detect_appearance(window: &Window) -> (Appearance, bool) {
    if let Some(theme) = window.theme() {
        return (
            match theme {
                WindowTheme::Dark => Appearance::Dark,
                WindowTheme::Light => Appearance::Light,
            },
            true,
        );
    }
    if let Some(appearance) = platform_appearance() {
        return (appearance, true);
    }
    (Appearance::Light, false)
}

fn platform_appearance() -> Option<Appearance> {
    if let Ok(theme) = std::env::var("RIGGING_APPEARANCE") {
        return parse_appearance_token(&theme);
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(appearance) = linux_appearance() {
            return Some(appearance);
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(appearance) = macos_appearance() {
            return Some(appearance);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appearance) = windows_appearance() {
            return Some(appearance);
        }
    }
    None
}

fn parse_appearance_token(value: &str) -> Option<Appearance> {
    let token = value.trim().trim_matches('\'').to_ascii_lowercase();
    if token.contains("dark") {
        Some(Appearance::Dark)
    } else if token.contains("light") || token == "default" {
        Some(Appearance::Light)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_appearance() -> Option<Appearance> {
    if let Some(appearance) = gsettings_get("org.gnome.desktop.interface", "color-scheme")
        .and_then(|value| parse_appearance_token(&value))
    {
        return Some(appearance);
    }
    if let Some(theme) = gsettings_get("org.gnome.desktop.interface", "gtk-theme") {
        if let Some(appearance) = parse_appearance_token(&theme) {
            return Some(appearance);
        }
        // A named theme with no dark token is a light desktop theme.
        if !theme.trim().is_empty() && theme.trim() != "''" {
            return Some(Appearance::Light);
        }
    }
    if let Ok(theme) = std::env::var("GTK_THEME") {
        return parse_appearance_token(&theme).or(Some(Appearance::Light));
    }
    None
}

#[cfg(target_os = "linux")]
fn gsettings_get(schema: &str, key: &str) -> Option<String> {
    let output = Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

#[cfg(target_os = "macos")]
fn macos_appearance() -> Option<Appearance> {
    let output = Command::new("defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .output()
        .ok()?;
    if output.status.success() {
        parse_appearance_token(&String::from_utf8_lossy(&output.stdout))
    } else {
        // macOS omits AppleInterfaceStyle in light mode.
        Some(Appearance::Light)
    }
}

#[cfg(target_os = "windows")]
fn windows_appearance() -> Option<Appearance> {
    let output = Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    if text.contains("0x0") {
        Some(Appearance::Dark)
    } else if text.contains("0x1") {
        Some(Appearance::Light)
    } else {
        None
    }
}

/// Install system-like fonts and the shared spacing once.
pub(crate) fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    if let Some(bytes) = read_first_font(&[
        "/usr/share/fonts/truetype/macos/Inter-Regular.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/opentype/cantarell/Cantarell-Regular.otf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
    ]) {
        fonts
            .font_data
            .insert("host-ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "host-ui".to_owned());
    }
    if let Some(bytes) = read_first_font(&[
        "/usr/share/fonts/truetype/macos/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/cascadia/CascadiaMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/System/Library/Fonts/SFNSMono.ttf",
        "C:\\Windows\\Fonts\\cascadiamono.ttf",
        "C:\\Windows\\Fonts\\consola.ttf",
    ]) {
        fonts.font_data.insert(
            "host-mono".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "host-mono".to_owned());
    }
    ctx.set_fonts(fonts);
}

fn read_first_font(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|path| std::fs::read(path).ok())
}

/// Apply the shared style for the current appearance.
pub(crate) fn apply(ctx: &Context, appearance: Appearance) {
    ctx.set_theme(match appearance {
        Appearance::Light => ThemePreference::Light,
        Appearance::Dark => ThemePreference::Dark,
    });
    let theme = appearance.egui_theme();
    ctx.set_style_of(theme, host_style(appearance));
}

fn host_style(appearance: Appearance) -> Style {
    let mut style = appearance.egui_theme().default_style();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size = egui::vec2(40.0, 28.0);
    style.spacing.window_margin = 14.0.into();
    style.spacing.menu_margin = 8.0.into();
    style.spacing.icon_width = 16.0;
    style.spacing.icon_spacing = 6.0;
    style.visuals = host_visuals(appearance);
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.5, FontFamily::Proportional),
        ),
        (
            TextStyle::Heading,
            FontId::new(16.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        ),
    ]
    .into();
    style
}

fn host_visuals(appearance: Appearance) -> Visuals {
    let mut visuals = appearance.egui_theme().default_visuals();
    let radius = CornerRadius::same(8);
    let control = CornerRadius::same(6);
    match appearance {
        Appearance::Light => {
            visuals.override_text_color = Some(Color32::from_rgb(0x1d, 0x1d, 0x1f));
            visuals.panel_fill = Color32::from_rgb(0xf3, 0xf3, 0xf3);
            visuals.window_fill = Color32::from_rgb(0xff, 0xff, 0xff);
            visuals.extreme_bg_color = Color32::from_rgb(0xff, 0xff, 0xff);
            visuals.text_edit_bg_color = Some(Color32::from_rgb(0xff, 0xff, 0xff));
            visuals.faint_bg_color = Color32::from_rgb(0xeb, 0xeb, 0xeb);
            visuals.code_bg_color = Color32::from_rgb(0xf6, 0xf6, 0xf6);
            visuals.hyperlink_color = Color32::from_rgb(0x00, 0x67, 0xc0);
            visuals.selection.bg_fill = Color32::from_rgb(0xcc, 0xe4, 0xf7);
            visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x00, 0x67, 0xc0));
            visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(0xf3, 0xf3, 0xf3);
            visuals.widgets.noninteractive.weak_bg_fill = Color32::from_rgb(0xf3, 0xf3, 0xf3);
            visuals.widgets.noninteractive.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0xe5, 0xe5, 0xe5));
            visuals.widgets.noninteractive.fg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x1d, 0x1d, 0x1f));
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(0xea, 0xea, 0xea);
            visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(0xea, 0xea, 0xea);
            visuals.widgets.inactive.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0xd1, 0xd1, 0xd1));
            visuals.widgets.inactive.fg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x1d, 0x1d, 0x1f));
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(0xe0, 0xe0, 0xe0);
            visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0xe0, 0xe0, 0xe0);
            visuals.widgets.hovered.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0xc4, 0xc4, 0xc4));
            visuals.widgets.hovered.fg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x1d, 0x1d, 0x1f));
            visuals.widgets.active.bg_fill = Color32::from_rgb(0x00, 0x67, 0xc0);
            visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0x00, 0x67, 0xc0);
            visuals.widgets.active.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x00, 0x5a, 0xa8));
            visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
            visuals.widgets.open = visuals.widgets.active;
            visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0xe1, 0xe1, 0xe1));
        }
        Appearance::Dark => {
            visuals.override_text_color = Some(Color32::from_rgb(0xf5, 0xf5, 0xf7));
            visuals.panel_fill = Color32::from_rgb(0x20, 0x20, 0x20);
            visuals.window_fill = Color32::from_rgb(0x2c, 0x2c, 0x2c);
            visuals.extreme_bg_color = Color32::from_rgb(0x1a, 0x1a, 0x1a);
            visuals.text_edit_bg_color = Some(Color32::from_rgb(0x1a, 0x1a, 0x1a));
            visuals.faint_bg_color = Color32::from_rgb(0x2a, 0x2a, 0x2a);
            visuals.code_bg_color = Color32::from_rgb(0x1a, 0x1a, 0x1a);
            visuals.hyperlink_color = Color32::from_rgb(0x60, 0xcd, 0xff);
            visuals.selection.bg_fill = Color32::from_rgb(0x00, 0x4e, 0x8c);
            visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x60, 0xcd, 0xff));
            visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(0x20, 0x20, 0x20);
            visuals.widgets.noninteractive.weak_bg_fill = Color32::from_rgb(0x20, 0x20, 0x20);
            visuals.widgets.noninteractive.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x3a, 0x3a, 0x3a));
            visuals.widgets.noninteractive.fg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0xf5, 0xf5, 0xf7));
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(0x3a, 0x3a, 0x3a);
            visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x3a, 0x3a, 0x3a);
            visuals.widgets.inactive.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x4a, 0x4a, 0x4a));
            visuals.widgets.inactive.fg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0xf5, 0xf5, 0xf7));
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x48, 0x48, 0x48);
            visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x48, 0x48, 0x48);
            visuals.widgets.hovered.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x5a, 0x5a, 0x5a));
            visuals.widgets.hovered.fg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0xff, 0xff, 0xff));
            visuals.widgets.active.bg_fill = Color32::from_rgb(0x00, 0x78, 0xd4);
            visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0x00, 0x78, 0xd4);
            visuals.widgets.active.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(0x60, 0xcd, 0xff));
            visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
            visuals.widgets.open = visuals.widgets.active;
            visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x3a, 0x3a, 0x3a));
        }
    }
    visuals.window_corner_radius = radius;
    visuals.menu_corner_radius = radius;
    visuals.widgets.noninteractive.corner_radius = control;
    visuals.widgets.inactive.corner_radius = control;
    visuals.widgets.hovered.corner_radius = control;
    visuals.widgets.active.corner_radius = control;
    visuals.widgets.open.corner_radius = control;
    visuals
}

/// Accent used for the primary action in dialogs.
pub(crate) fn accent(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(0x00, 0x78, 0xd4)
    } else {
        Color32::from_rgb(0x00, 0x67, 0xc0)
    }
}

/// Frame for a page dialog or the file picker.
pub(crate) fn dialog_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::popup(ui.style())
        .fill(ui.visuals().window_fill)
        .stroke(ui.visuals().window_stroke)
        .corner_radius(8)
        .inner_margin(14.0)
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if ui.visuals().dark_mode { 96 } else { 40 }),
        })
}

/// Toolbar frame above the page.
pub(crate) fn toolbar_frame(ctx: &Context) -> egui::Frame {
    let visuals = &ctx.global_style().visuals;
    egui::Frame::NONE
        .fill(visuals.panel_fill)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .stroke(Stroke::new(1.0_f32, visuals.window_stroke.color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_token_selects_dark() {
        assert_eq!(
            parse_appearance_token("'prefer-dark'"),
            Some(Appearance::Dark)
        );
    }

    #[test]
    fn default_token_selects_light() {
        assert_eq!(parse_appearance_token("'default'"), Some(Appearance::Light));
        assert_eq!(
            parse_appearance_token("prefer-light"),
            Some(Appearance::Light)
        );
    }

    #[test]
    fn unknown_token_is_unread() {
        assert_eq!(parse_appearance_token("custom"), None);
    }
}
