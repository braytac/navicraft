// No console window on Windows.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod cnx;
mod db;
mod settings;
mod startup;
mod fileio;
mod i18n;
mod pg;
mod readonly;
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

fn main() -> std::process::ExitCode {
    startup::init();
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            startup::fail(&e.to_string());
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> eframe::Result<()> {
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
        // With vsync, swapping buffers blocks until the compositor sends a frame
        // callback. Wayland compositors (Hyprland, among others) send none while
        // the window is hidden on another workspace, so any repaint then froze
        // the event loop; the window stopped answering the compositor's pings
        // and the "application not responding" dialog appeared even though
        // nothing was wrong. The app limits its own frame rate instead
        // (see `NavicraftApp::limit_frame_rate`).
        vsync: false,
        ..Default::default()
    };

    startup::step("creating the window (winit + OpenGL/glow)");
    eframe::run_native(
        "navicraft",
        options,
        Box::new(move |cc| {
            startup::step("window and OpenGL context created");
            startup::log_gl(cc.gl.as_deref());
            let app = ui::app::NavicraftApp::new(screenshot_path);
            startup::step("application state loaded");
            Ok(Box::new(app))
        }),
    )
}
