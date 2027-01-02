/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Host chrome for a headed window.
//!
//! Rigging draws the page. The host draws chrome and names the commands.
//! Compass can draw a full window frame around the page. Harbor leaves chrome
//! unset and keeps the chromeless window.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Mutex;

/// One document hosted in the window. Compass draws the tab strip.
#[derive(Debug, Clone)]
pub struct ChromeTab {
    pub title: String,
    pub active: bool,
}

/// Snapshot of the running window, passed to the host on each toolbar draw.
#[derive(Debug, Clone)]
pub struct ChromeView {
    pub url: String,
    /// Chrome spelling of the hovered link, including the egress a click would use.
    /// Empty when no link is under the pointer.
    pub hover: String,
    pub title: String,
    pub tcp: bool,
    pub tor: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// True while the active document is still loading.
    pub loading: bool,
    /// Named failure of the last document load. Empty when the last document loaded.
    pub load_error: String,
    /// Documents open in this window, in creation order.
    pub tabs: Vec<ChromeTab>,
}

/// Commands the host toolbar can issue. The next fetch uses the new policy.
#[derive(Debug, Clone)]
pub enum ChromeCommand {
    Navigate(String),
    Back,
    Forward,
    Reload,
    /// Stop the load in progress. A disabled egress is not used to finish it.
    Stop,
    /// Open another document in this window.
    NewTab,
    /// Close the active document. The last document stays open.
    CloseTab,
    /// Show the document at this index.
    SelectTab(usize),
    SetTcp(bool),
    SetStickyHost(bool),
    /// Turn one egress on or off. Names: file, tor, unix, pipe, tcp, udp, webrtc.
    SetEgress {
        name: String,
        on: bool,
    },
    /// Turn one inner protocol on or off. Names: http, https, ws, wss, file.
    SetProtocol {
        name: String,
        on: bool,
    },
    /// Turn the HTTPS or WSS secure session on or off.
    SetSecurity {
        name: String,
        on: bool,
    },
    /// Ask the Tor plugin for a new identity and clear session data.
    NewIdentity,
    Quit,
}

/// Apply a live policy command. Returns true when the current page should reload.
#[cfg(feature = "servo")]
pub(crate) fn apply_policy_command(command: &ChromeCommand) -> bool {
    match command {
        ChromeCommand::SetTcp(on) => {
            let mut policy = crate::current_policy().unwrap_or_else(crate::Policy::compass);
            policy.tcp = *on;
            let _ = crate::set_policy(policy);
            crate::reset_egress_counts();
            true
        }
        ChromeCommand::SetStickyHost(on) => {
            let mut policy = crate::current_policy().unwrap_or_else(crate::Policy::compass);
            policy.sticky_host = *on;
            let _ = crate::set_policy(policy);
            false
        }
        ChromeCommand::SetEgress { name, on } => {
            let mut policy = crate::current_policy().unwrap_or_else(crate::Policy::compass);
            policy.set_egress(name, *on);
            let _ = crate::set_policy(policy);
            crate::reset_egress_counts();
            true
        }
        ChromeCommand::SetProtocol { name, on } => {
            let mut policy = crate::current_policy().unwrap_or_else(crate::Policy::compass);
            policy.set_protocol(name, *on);
            let _ = crate::set_policy(policy);
            crate::reset_egress_counts();
            true
        }
        ChromeCommand::SetSecurity { name, on } => {
            let mut policy = crate::current_policy().unwrap_or_else(crate::Policy::compass);
            policy.set_security(name, *on);
            let _ = crate::set_policy(policy);
            true
        }
        _ => false,
    }
}

/// Toolbar the host paints above the page.
pub trait HostChrome {
    /// Toolbar height in logical pixels.
    fn toolbar_height(&self) -> f32 {
        48.0
    }

    /// Draw the toolbar and return commands for this frame.
    fn draw(&mut self, ui: &mut egui::Ui, view: &ChromeView) -> Vec<ChromeCommand>;

    /// When true, the host draws the full window frame around the page.
    /// Harbor leaves chrome unset, so this stays unused there.
    fn draws_window_frame(&self) -> bool {
        false
    }

    /// Draw command bar, toolbar, inspector, and status. Remaining rect is the page.
    fn draw_frame(&mut self, ui: &mut egui::Ui, view: &ChromeView) -> Vec<ChromeCommand> {
        let _ = (ui, view);
        Vec::new()
    }
}

thread_local! {
    static HOST_CHROME: RefCell<Option<Box<dyn HostChrome>>> = const { RefCell::new(None) };
    static CONTROL_SOCKET: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Commands from the control socket, which runs on another thread.
static PENDING_COMMANDS: Mutex<Vec<ChromeCommand>> = Mutex::new(Vec::new());
static CURRENT_TITLE: Mutex<String> = Mutex::new(String::new());
static HOVERED_HREF: Mutex<String> = Mutex::new(String::new());

/// Install the host toolbar for the next headed window.
pub fn install_host_chrome(chrome: Box<dyn HostChrome>) {
    HOST_CHROME.with(|slot| *slot.borrow_mut() = Some(chrome));
}

/// Path of a line-oriented control socket. Tests use this to change a live window.
pub fn install_control_socket(path: PathBuf) {
    CONTROL_SOCKET.with(|slot| *slot.borrow_mut() = Some(path));
}

pub(crate) fn set_current_title(title: String) {
    *CURRENT_TITLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = title;
}

pub(crate) fn current_title() -> String {
    CURRENT_TITLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Keep the latest hovered href Servo reported.
pub(crate) fn set_hovered_href(href: Option<String>) {
    *HOVERED_HREF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = href.unwrap_or_default();
}

pub(crate) fn hovered_href() -> String {
    HOVERED_HREF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub(crate) fn host_chrome_installed() -> bool {
    HOST_CHROME.with(|slot| slot.borrow().is_some())
}

pub(crate) fn host_toolbar_height() -> f32 {
    HOST_CHROME.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|chrome| chrome.toolbar_height())
            .unwrap_or(0.0)
    })
}

pub(crate) fn host_draws_window_frame() -> bool {
    HOST_CHROME.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|chrome| chrome.draws_window_frame())
    })
}

pub(crate) fn draw_host_chrome(ui: &mut egui::Ui, view: &ChromeView) -> Vec<ChromeCommand> {
    HOST_CHROME.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(|chrome| chrome.draw(ui, view))
            .unwrap_or_default()
    })
}

pub(crate) fn draw_host_frame(ui: &mut egui::Ui, view: &ChromeView) -> Vec<ChromeCommand> {
    HOST_CHROME.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(|chrome| chrome.draw_frame(ui, view))
            .unwrap_or_default()
    })
}

pub(crate) fn take_control_socket() -> Option<PathBuf> {
    CONTROL_SOCKET.with(|slot| slot.borrow().clone())
}

pub(crate) fn push_commands(commands: Vec<ChromeCommand>) {
    PENDING_COMMANDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .extend(commands);
}

/// Parse a toolbar or control-socket URL without rewriting `about:blank`.
///
/// The returned [`servo::ServoUrl`] is the native stored URL. Callers load that
/// value. They do not round-trip it through a WHATWG view.
#[cfg(feature = "servo")]
pub(crate) fn servo_url_for_navigation(url: &str) -> Option<servo::ServoUrl> {
    let trimmed = url.trim();
    if let Ok(parsed) = servo::ServoUrl::parse(trimmed) {
        return Some(parsed);
    }
    let parsed = crate::ParsedUrl::parse(trimmed).ok()?;
    servo::ServoUrl::parse(&parsed.serialize()).ok()
}

/// Chrome display spelling of the committed load, including the egress used.
#[cfg(feature = "servo")]
pub(crate) fn chrome_url_for_view(stored: &str) -> String {
    let chrome = crate::chrome_url_for_stored(stored);
    set_current_chrome_url(chrome.clone());
    chrome
}

/// Resolve the latest hovered href and return its chrome spelling.
///
/// The base is the committed stored URL when that report exists. Resolution
/// uses the same parse, join, sticky-host, and policy path a click would use.
#[cfg(feature = "servo")]
pub(crate) fn chrome_hover_for_view(stored: &str) -> String {
    let href = hovered_href();
    if href.is_empty() {
        set_current_hover(String::new(), String::new());
        return String::new();
    }
    let base = crate::committed_load()
        .map(|load| load.stored_url)
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| stored.to_string());
    match crate::resolve_link(&base, &href) {
        Ok(link) => {
            set_current_hover(link.chrome_url.clone(), link.egress);
            link.chrome_url
        }
        Err(_) => {
            set_current_hover(String::new(), String::new());
            String::new()
        }
    }
}

static CURRENT_CHROME_URL: Mutex<String> = Mutex::new(String::new());
static CURRENT_HOVER_CHROME: Mutex<String> = Mutex::new(String::new());
static CURRENT_HOVER_EGRESS: Mutex<String> = Mutex::new(String::new());

#[cfg(feature = "servo")]
pub(crate) fn set_current_chrome_url(url: String) {
    *CURRENT_CHROME_URL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = url;
}

static CURRENT_LOADING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "servo")]
static PENDING_LOADS: std::sync::LazyLock<Mutex<std::collections::HashSet<servo::WebViewId>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(feature = "servo")]
pub(crate) fn set_current_loading(loading: bool) {
    CURRENT_LOADING.store(loading, std::sync::atomic::Ordering::Relaxed);
}

/// Remember that this document is waiting for its first load status.
#[cfg(feature = "servo")]
pub(crate) fn mark_webview_load_started(id: servo::WebViewId) {
    PENDING_LOADS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id);
    set_current_loading(true);
}

/// Clear the pending-load mark for this document.
#[cfg(feature = "servo")]
pub(crate) fn clear_webview_load_pending(id: servo::WebViewId) {
    PENDING_LOADS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&id);
}

/// True when this document is still waiting for Servo to report load status.
#[cfg(feature = "servo")]
pub(crate) fn webview_load_pending(id: servo::WebViewId) -> bool {
    PENDING_LOADS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(&id)
}

/// True while the active document is still loading.
#[cfg(feature = "servo")]
pub fn current_loading() -> bool {
    CURRENT_LOADING.load(std::sync::atomic::Ordering::Relaxed)
}

static CURRENT_CAN_GO_BACK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static CURRENT_CAN_GO_FORWARD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static CURRENT_TAB_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
static CURRENT_ACTIVE_TAB: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Record how many documents are open and which one is active.
#[cfg(feature = "servo")]
pub(crate) fn set_current_tabs(count: usize, active: usize) {
    CURRENT_TAB_COUNT.store(count, std::sync::atomic::Ordering::Relaxed);
    CURRENT_ACTIVE_TAB.store(active, std::sync::atomic::Ordering::Relaxed);
}

/// Documents open in the window.
#[cfg(feature = "servo")]
pub fn current_tab_count() -> usize {
    CURRENT_TAB_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Index of the document currently shown.
#[cfg(feature = "servo")]
pub fn current_active_tab() -> usize {
    CURRENT_ACTIVE_TAB.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(feature = "servo")]
pub(crate) fn set_current_history(can_go_back: bool, can_go_forward: bool) {
    CURRENT_CAN_GO_BACK.store(can_go_back, std::sync::atomic::Ordering::Relaxed);
    CURRENT_CAN_GO_FORWARD.store(can_go_forward, std::sync::atomic::Ordering::Relaxed);
}

/// Whether Back is available on the active document.
#[cfg(feature = "servo")]
pub fn current_can_go_back() -> bool {
    CURRENT_CAN_GO_BACK.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether Forward is available on the active document.
#[cfg(feature = "servo")]
pub fn current_can_go_forward() -> bool {
    CURRENT_CAN_GO_FORWARD.load(std::sync::atomic::Ordering::Relaxed)
}

/// Last chrome URL painted for the address bar.
#[cfg(feature = "servo")]
pub fn current_chrome_url() -> String {
    CURRENT_CHROME_URL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

#[cfg(feature = "servo")]
pub(crate) fn set_current_hover(chrome: String, egress: String) {
    *CURRENT_HOVER_CHROME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = chrome;
    *CURRENT_HOVER_EGRESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = egress;
}

/// Last chrome spelling resolved for the hovered link.
#[cfg(feature = "servo")]
pub fn current_hover_chrome() -> String {
    CURRENT_HOVER_CHROME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Egress a click on the hovered link would use.
#[cfg(feature = "servo")]
pub fn current_hover_egress() -> String {
    CURRENT_HOVER_EGRESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub(crate) fn take_commands() -> Vec<ChromeCommand> {
    std::mem::take(
        &mut *PENDING_COMMANDS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

pub(crate) fn clear_host_chrome() {
    HOST_CHROME.with(|slot| *slot.borrow_mut() = None);
    CONTROL_SOCKET.with(|slot| *slot.borrow_mut() = None);
    PENDING_COMMANDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    set_current_chrome_url(String::new());
    set_hovered_href(None);
    set_current_hover(String::new(), String::new());
}

#[cfg(all(test, feature = "servo"))]
mod tests {
    use super::*;

    #[test]
    fn empty_hover_stays_empty() {
        set_hovered_href(None);
        assert_eq!(chrome_hover_for_view("https://example.com/"), "");
        assert_eq!(current_hover_chrome(), "");
        assert_eq!(current_hover_egress(), "");
    }

    #[test]
    fn default_chrome_keeps_the_toolbar_path() {
        struct Bar;
        impl HostChrome for Bar {
            fn draw(&mut self, _ui: &mut egui::Ui, _view: &ChromeView) -> Vec<ChromeCommand> {
                Vec::new()
            }
        }
        let bar = Bar;
        assert!(!bar.draws_window_frame());
        assert_eq!(bar.toolbar_height(), 48.0);
    }

    #[test]
    fn chrome_view_starts_with_no_load_error() {
        let view = ChromeView {
            url: String::new(),
            hover: String::new(),
            title: String::new(),
            tcp: false,
            tor: true,
            can_go_back: false,
            can_go_forward: false,
            loading: false,
            load_error: String::new(),
            tabs: Vec::new(),
        };
        assert!(view.load_error.is_empty());
        assert!(!view.loading);
    }
}
