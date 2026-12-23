#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod ai;
mod browser;
mod conversation;
mod cursor_overlay;
mod diagnostics;
mod engine;
mod gemini_live;
mod http;
mod info_tools;
mod input_monitor;
mod providers;
mod router;
mod screen_perception;
mod security;
mod settings;
mod theme;
mod uia_worker;
mod ui;
mod voice;
mod win;

use std::path::PathBuf;

fn parse_screenshot_arg() -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--screenshot" {
            let raw = args.get(i + 1).cloned().unwrap_or_else(|| "screenshot.png".to_string());
            return Some(resolve_path(raw));
        }
        if let Some(rest) = arg.strip_prefix("--screenshot=") {
            let raw = if rest.is_empty() { "screenshot.png".to_string() } else { rest.to_string() };
            return Some(resolve_path(raw));
        }
        i += 1;
    }
    None
}

fn resolve_path(raw: String) -> PathBuf {
    let p = PathBuf::from(&raw);
    let abs = if p.is_absolute() {
        p
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(p)
    };
    if let Some(parent) = abs.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(abs.with_extension("log"));
    abs
}

fn main() {
    win::enable_per_monitor_dpi_aware();
    let screenshot = parse_screenshot_arg();
    let shot_mode = screenshot.is_some();

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("SkyDesk")
        .with_app_id("skydesk")
        .with_inner_size([ui::COMPACT_W, ui::COMPACT_H])
        .with_min_inner_size([260.0, 96.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(true)
        .with_active(!shot_mode)
        .with_visible(true);

    if shot_mode {
        let scenario = std::env::var("SKYDESK_SHOT_SCENARIO").unwrap_or_default();
        let (w, h) = if scenario == "compact" || scenario == "compact_working" {
            (ui::COMPACT_W, ui::COMPACT_H)
        } else {
            (ui::WINDOW_W, ui::WINDOW_H)
        };
        // Testing mode: never take focus and stay beneath other windows.
        viewport = viewport
            .with_inner_size([w, h])
            .with_window_level(eframe::egui::WindowLevel::AlwaysOnBottom)
            .with_position([18.0, 6.0])
            .with_taskbar(false);
    } else {
        let (sw, _sh) = win::screen_size();
        let scale = win::dpi_scale().max(1.0);
        let logical_w = sw as f32 / scale;
        let x = ((logical_w - ui::COMPACT_W) * 0.5).max(16.0);
        viewport = viewport.with_position([x, 6.0]);
    }

    let options = eframe::NativeOptions {
        viewport,
        centered: false,
        ..Default::default()
    };

    let result = eframe::run_native(
        "SkyDesk",
        options,
        Box::new(move |cc| Ok(Box::new(ui::SkyDeskApp::new(cc, screenshot)))),
    );

    if let Err(err) = result {
        let msg = format!("SkyDesk could not start: {err:?}\n");
        let _ = std::fs::write(settings::data_dir().join("startup-error.log"), &msg);
        let _ = std::fs::write("skydesk-error.log", &msg);
    }
}
