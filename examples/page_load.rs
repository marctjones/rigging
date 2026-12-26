//! Headless page load used by the repeatable Compass, Harbor, TCP, and closed checks.
//!
//! ```text
//! cargo run --example page_load --features servo,tor -- \
//!   --url https://example.com/ --policy compass --screenshot /tmp/compass.png
//! ```

use std::env;
use std::path::PathBuf;
use std::process;

use rigging::embed::{BrowserBuilder, BrowserConfig};
use rigging::Transport;

fn main() {
    let mut url = None;
    let mut policy = String::from("compass");
    let mut screenshot = None;
    let mut report = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--policy" => policy = args.next().unwrap_or(policy),
            "--screenshot" => screenshot = args.next().map(PathBuf::from),
            "--report" => report = args.next().map(PathBuf::from),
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
    let Some(screenshot) = screenshot else {
        eprintln!("--screenshot is required");
        process::exit(2);
    };

    let mut config = BrowserConfig::new(url)
        .with_size(800, 600)
        .with_screenshot(&screenshot);
    match policy.as_str() {
        "compass" => {}
        "harbor" => config = config.unix_only(),
        "tcp" => config = config.with_transport_restriction(vec![Transport::Tcp]),
        "closed" => config = config.with_transport_restriction(Vec::new()),
        _ => {
            eprintln!("--policy must be compass, harbor, tcp, or closed");
            process::exit(2);
        }
    }

    if let Err(error) = BrowserBuilder::new().config(config).run() {
        eprintln!("page load failed: {error}");
        process::exit(1);
    }

    let counts = rigging::egress_counts();
    let title_path = screenshot.with_file_name(format!(
        "{}.title",
        screenshot
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default()
    ));
    let title = std::fs::read_to_string(&title_path)
        .unwrap_or_default()
        .trim()
        .replace(' ', "_");
    let line = format!(
        "tcp={} tor={} unix={} file={} title={} screenshot={}",
        counts.tcp,
        counts.tor,
        counts.unix,
        counts.file,
        title,
        screenshot.display()
    );
    println!("{line}");
    if let Some(report) = report {
        if let Err(error) = std::fs::write(report, format!("{line}\n")) {
            eprintln!("could not write report: {error}");
            process::exit(1);
        }
    }
    if !screenshot.is_file() {
        eprintln!("screenshot was not written");
        process::exit(1);
    }
}
