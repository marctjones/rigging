//! Headless page load used by the repeatable Compass, Harbor, TCP, and closed checks.
//! A headed window with `--control-socket` stays open so a live TCP switch can be tested.
//!
//! ```text
//! cargo run --example page_load --features servo,tor -- \
//!   --url https://example.com/ --policy compass --screenshot /tmp/compass.png
//! ```

use std::env;
use std::path::PathBuf;
use std::process;

use rigging::embed::{BrowserBuilder, BrowserConfig, ChromeCommand, ChromeView, HostChrome};
use rigging::{Policy, Transport};

struct AddressBar;

impl HostChrome for AddressBar {
    fn toolbar_height(&self) -> f32 {
        72.0
    }

    fn draw(&mut self, ui: &mut rigging::egui::Ui, view: &ChromeView) -> Vec<ChromeCommand> {
        ui.vertical(|ui| {
            ui.label(&view.url);
            if !view.hover.is_empty() {
                ui.label(&view.hover);
            }
        });
        Vec::new()
    }
}

fn main() {
    let mut url = None;
    let mut policy = String::from("compass");
    let mut screenshot = None;
    let mut report = None;
    let mut headed = false;
    let mut control_socket = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--policy" => policy = args.next().unwrap_or(policy),
            "--screenshot" => screenshot = args.next().map(PathBuf::from),
            "--report" => report = args.next().map(PathBuf::from),
            "--headed" => headed = true,
            "--control-socket" => control_socket = args.next().map(PathBuf::from),
            other => {
                eprintln!("unknown argument {other}");
                process::exit(2);
            }
        }
    }

    let Some(url) = url else {
        eprintln!("--url is required");
        process::exit(2);
    };
    if !headed && screenshot.is_none() {
        eprintln!("--screenshot is required");
        process::exit(2);
    }

    let mut config = BrowserConfig::new(url).with_size(800, 600);
    if let Some(path) = &screenshot {
        config = config.with_screenshot(path);
    } else if headed {
        config = config.with_headless(false);
    }
    match policy.as_str() {
        "compass" => {}
        "harbor" => config = config.unix_only(),
        "tcp" => config = config.with_transport_restriction(vec![Transport::Tcp]),
        "tcp-tor" => {
            let mut both = Policy::compass();
            both.tcp = true;
            config = config.with_policy(both);
        }
        "pipe" => config = config.with_transport_restriction(vec![Transport::NamedPipe]),
        "closed" => config = config.with_transport_restriction(Vec::new()),
        _ => {
            eprintln!("--policy must be compass, harbor, tcp, tcp-tor, pipe, or closed");
            process::exit(2);
        }
    }

    let mut builder = BrowserBuilder::new().config(config);
    if headed {
        builder = builder.host_chrome(Box::new(AddressBar));
    }
    if let Some(path) = control_socket {
        builder = builder.control_socket(path);
    }
    if let Err(error) = builder.run() {
        eprintln!("page load failed: {error}");
        process::exit(1);
    }

    let counts = rigging::egress_counts();
    let title = screenshot
        .as_ref()
        .and_then(|path| {
            let title_path = path.with_file_name(format!(
                "{}.title",
                path.file_name()
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_default()
            ));
            std::fs::read_to_string(title_path).ok()
        })
        .unwrap_or_default()
        .trim()
        .replace(' ', "_");
    let report_load = rigging::committed_load();
    let egress = report_load
        .as_ref()
        .map(|load| load.egress.as_str())
        .unwrap_or("");
    let stored = report_load
        .as_ref()
        .map(|load| load.stored_url.clone())
        .unwrap_or_default();
    let chrome = rigging::chrome_url_for_stored(&stored).replace(' ', "_");
    let stored = stored.replace(' ', "_");
    let line = format!(
        "tcp={} tor={} unix={} pipe={} file={} udp={} egress={} chrome={} stored={} title={} screenshot={}",
        counts.tcp,
        counts.tor,
        counts.unix,
        counts.pipe,
        counts.file,
        counts.udp,
        egress,
        chrome,
        stored,
        title,
        screenshot
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default()
    );
    println!("{line}");
    if let Some(report) = report {
        if let Err(error) = std::fs::write(report, format!("{line}\n")) {
            eprintln!("could not write report: {error}");
            process::exit(1);
        }
    }
    if let Some(screenshot) = screenshot {
        if !screenshot.is_file() {
            eprintln!("screenshot was not written");
            process::exit(1);
        }
    }
}
