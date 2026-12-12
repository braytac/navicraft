// No console window on Windows.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod cnx;
mod db;
mod settings;
mod fileio;
mod pg;
mod transfer;
mod users;
mod icons;
mod models;
mod ssh;
mod ui;

use std::path::PathBuf;

fn parse_screenshot_arg() -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--screenshot" {
            return args.next().map(PathBuf::from);
        }
        if let Some(val) = arg.strip_prefix("--screenshot=") {
            return Some(PathBuf::from(val));
        }
    }
    None
}

fn main() -> eframe::Result<()> {
    let screenshot_path = parse_screenshot_arg();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("navicraft")
        .with_app_id("navicraft")
        .with_inner_size([1200.0, 680.0])
        .with_min_inner_size([860.0, 520.0]);

    if screenshot_path.is_some() {
        viewport = viewport.with_active(false);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "navicraft",
        options,
        Box::new(move |_cc| Ok(Box::new(ui::app::NavicraftApp::new(screenshot_path)))),
    )
}
