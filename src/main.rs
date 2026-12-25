#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adapters;
mod agent;
mod ai;
mod app_registry;
mod app_understanding;
mod browser;
mod chess;
mod conversation;
mod coords;
mod cursor_overlay;
mod desktop_state;
mod diagnostics;
mod engine;
mod error;
mod execution;
mod form_controller;
mod gemini_live;
mod http;
mod hud;
mod info_tools;
mod input_monitor;
mod live_models;
mod method_selector;
mod procedural;
mod providers;
mod router;
mod screen_perception;
mod security;
mod semantic_plan;
mod settings;
mod task_state;
mod theme;
mod timer;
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

fn maybe_run_probe() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--probe-window") {
        // Usage: skydesk.exe --probe-window <action> <hwnd> [out.json]
        // action: inspect | restore | maximize | minimize | focus | list
        let action = args.get(2).map(|s| s.as_str()).unwrap_or("list");
        let hwnd: isize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
        let out_path = args.get(4).map(|s| s.as_str()).unwrap_or("probe_window.json");
        #[cfg(windows)]
        let payload = match action {
            "inspect" => serde_json::to_string_pretty(&win::inspect_window_state(hwnd)).unwrap_or_default(),
            "restore" => serde_json::to_string_pretty(&win::restore_and_activate_window(hwnd, false, false)).unwrap_or_default(),
            "restore_hidden" => serde_json::to_string_pretty(&win::restore_and_activate_window(hwnd, false, true)).unwrap_or_default(),
            "maximize" => serde_json::to_string_pretty(&win::maximize_window_exact(hwnd)).unwrap_or_default(),
            "minimize" => serde_json::to_string_pretty(&win::minimize_window_exact(hwnd)).unwrap_or_default(),
            "focus" => serde_json::to_string_pretty(&win::focus_window_exact(hwnd)).unwrap_or_default(),
            _ => {
                let rows: Vec<serde_json::Value> = win::enumerate_top_level_windows(false)
                    .into_iter()
                    .map(|(h, pid, title, exe, vis, iconic, zoomed, owner)| {
                        serde_json::json!({
                            "hwnd": h as isize, "pid": pid, "exe": exe, "title": title,
                            "visible": vis, "iconic": iconic, "zoomed": zoomed, "owner_hwnd": owner
                        })
                    })
                    .collect();
                serde_json::to_string_pretty(&serde_json::json!({"ok": true, "windows": rows})).unwrap_or_default()
            }
        };
        #[cfg(not(windows))]
        let payload = serde_json::json!({"ok": false, "error": "windows only"}).to_string();
        let _ = std::fs::write(out_path, payload);
        return true;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--probe-snap") {
        // Usage: skydesk.exe --probe-snap <hwnd> <position> <out.json> [monitor]
        let hwnd: isize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
        let pos = args.get(3).map(|s| s.as_str()).unwrap_or("top-left");
        let out_path = args.get(4).map(|s| s.as_str()).unwrap_or("probe_snap.json");
        let monitor = args.get(5).and_then(|s| s.parse::<usize>().ok());
        #[cfg(windows)]
        let payload = match win::snap_window_ex(None, Some(hwnd), pos, monitor, None) {
            Ok(rep) => serde_json::to_string_pretty(&rep).unwrap_or_default(),
            Err(e) => serde_json::json!({"ok": false, "error": e}).to_string(),
        };
        #[cfg(not(windows))]
        let payload = serde_json::json!({"ok": false, "error": "windows only"}).to_string();
        let _ = std::fs::write(out_path, payload);
        return true;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--probe-apps") {
        // Usage: skydesk.exe --probe-apps <out.json> [query1 query2 ...]
        let out_path = args.get(2).map(|s| s.as_str()).unwrap_or("probe_apps.json");
        let t0 = std::time::Instant::now();
        let mut reg = app_registry::ApplicationRegistry::load_or_build();
        let load_ms = t0.elapsed().as_millis() as u64;
        let queries: Vec<String> = if args.len() > 3 {
            args[3..].to_vec()
        } else {
            vec!["Chrome".into(), "google crom".into(), "anti gravity".into(), "my browser".into(), "notepad".into()]
        };
        let mut results = Vec::new();
        for q in queries {
            let tq = std::time::Instant::now();
            let r = reg.resolve(&q);
            results.push(serde_json::json!({
                "query": q,
                "resolve_ms": tq.elapsed().as_millis() as u64,
                "ok": r.ok,
                "ambiguous": r.ambiguous,
                "selected": r.selected,
                "clarification": r.clarification,
                "candidate_count": r.candidates.len()
            }));
        }
        let payload = serde_json::json!({
            "ok": true,
            "indexed_count": reg.len(),
            "load_or_build_ms": load_ms,
            "results": results
        });
        let _ = std::fs::write(out_path, serde_json::to_string_pretty(&payload).unwrap_or_default());
        return true;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--probe-open-app") {
        // Usage: skydesk.exe --probe-open-app <app_query> <out.json>
        let app_q = args.get(2).map(|s| s.as_str()).unwrap_or("");
        let out_path = args.get(3).map(|s| s.as_str()).unwrap_or("probe_open_app.json");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let res = {
            let mut reg = app_registry::ApplicationRegistry::load_or_build();
            reg.open_app(app_q, &cancel)
        };
        let _ = std::fs::write(out_path, serde_json::to_string_pretty(&res).unwrap_or_default());
        return true;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--probe-exec") {
        // Usage: skydesk.exe --probe-exec <out.json>
        // Exercises the real local ExecutionOrchestrator (parallel independent workers,
        // DAG dependencies, desktop observation sync, pause/redirect/cancel, verification).
        let out_path = args.get(2).map(|s| s.as_str()).unwrap_or("probe_exec.json");
        desktop_state::start_event_monitor();
        let t0 = std::time::Instant::now();
        let orch = execution::ExecutionOrchestrator::new(false);
        let specs = vec![
            execution::planner::StepSpec {
                id: "clock".into(),
                description: "Read local system time".into(),
                tool: "get_current_time".into(),
                args: serde_json::json!({}),
                depends_on: vec![],
                expected_evidence: "timestamp".into(),
                max_retries: Some(1),
                requires_approval: Some(false),
            },
            execution::planner::StepSpec {
                id: "dir".into(),
                description: "Inspect temp directory".into(),
                tool: "list_directory".into(),
                args: serde_json::json!({"path": std::env::temp_dir().to_string_lossy().to_string()}),
                depends_on: vec![],
                expected_evidence: "entries".into(),
                max_retries: Some(1),
                requires_approval: Some(false),
            },
            execution::planner::StepSpec {
                id: "apps".into(),
                description: "List running desktop windows".into(),
                tool: "application_list_running".into(),
                args: serde_json::json!({}),
                depends_on: vec!["clock".into(), "dir".into()],
                expected_evidence: "windows".into(),
                max_retries: Some(1),
                requires_approval: Some(false),
            },
        ];
        let payload = match orch.delegate_task(
            "Check clock and temp dir in parallel, then list running apps".into(),
            "Live parallel delegation probe".into(),
            vec![],
            specs,
            execution::worker::WorkerExecOptions::default(),
        ) {
            Ok(tid) => {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while std::time::Instant::now() < deadline {
                    if orch.get_task(&tid).is_some_and(|t| t.state.is_terminal()) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let obs = orch.request_observation(Some(&tid));
                let ver = orch.verify_task_result(&tid).unwrap_or(serde_json::json!({}));
                let task = orch.get_task(&tid);
                let evs = orch.task_events(&tid, 40);
                serde_json::json!({
                    "ok": task.as_ref().is_some_and(|t| t.state == execution::ExecutionState::Completed),
                    "total_ms": t0.elapsed().as_millis() as u64,
                    "task_id": tid,
                    "task": task,
                    "verification": ver,
                    "observation": obs,
                    "events_count": evs.len(),
                })
            }
            Err(e) => serde_json::json!({"ok": false, "error": e}),
        };
        let _ = std::fs::write(out_path, serde_json::to_string_pretty(&payload).unwrap_or_default());
        return true;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--probe-dialog") {
        // Usage: skydesk.exe --probe-dialog <out.json> [title_filter] [click_button]
        let out_path = args.get(2).map(|s| s.as_str()).unwrap_or("probe_dialog.json");
        let title_filter = args.get(3).map(|s| s.as_str()).filter(|s| !s.is_empty());
        let click_btn = args.get(4).map(|s| s.as_str()).filter(|s| !s.is_empty());
        #[cfg(windows)]
        let payload = {
            let dlgs = win::inspect_dialogs(None, title_filter);
            let click_res = if let (Some(btn), Some(d)) = (click_btn, dlgs.first()) {
                match win::click_dialog_button(d.hwnd, btn) {
                    Ok((msg, ver)) => serde_json::json!({"ok": true, "verified": ver, "message": msg}),
                    Err(e) => serde_json::json!({"ok": false, "verified": false, "error": e}),
                }
            } else {
                serde_json::Value::Null
            };
            serde_json::json!({"ok": true, "dialogs": dlgs, "click_result": click_res})
        };
        #[cfg(not(windows))]
        let payload = serde_json::json!({"ok": false, "error": "windows only"});
        let _ = std::fs::write(out_path, serde_json::to_string_pretty(&payload).unwrap_or_default());
        return true;
    }
    false
}

fn main() {
    error::install_panic_hook();
    win::enable_per_monitor_dpi_aware();
    if maybe_run_probe() {
        return;
    }
    desktop_state::start_event_monitor();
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
        let (w, h) = if scenario.starts_with("compact") {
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
