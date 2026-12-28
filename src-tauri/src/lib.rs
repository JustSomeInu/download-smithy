//! Download Smithy: Tauri v2 backend.
//!
//! Drives the system or bundled `yt-dlp` / `ffmpeg` binaries through
//! argument vectors (never a shell), so yt-dlp can be updated on its own.

mod binaries;
mod clipboard;
mod commands;
mod config;
mod convert;
mod desktop;
mod error;
mod finish;
mod history;
#[cfg(test)]
mod language_tests;
mod links;
mod metadata;
mod open;
mod options;
mod paths;
mod queue;
mod quick;
mod report;
mod schedule;
mod sites;
mod subscriptions;
#[allow(dead_code)] // shared between apps, this one only sends
mod suite;
mod trash;
mod update;
mod window;

use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

/// Nothing is downloaded or checked, so the computer may sleep.
fn idle(app: &AppHandle) -> bool {
    let busy = app.try_state::<Arc<queue::Queue>>().is_some_and(|q| q.is_busy());
    !busy && !app.try_state::<Arc<subscriptions::Subscriptions>>().is_some_and(|s| s.is_checking())
}

pub fn run() {
    let app = tauri::Builder::default()
        // First, so that a second copy ends before it does anything else.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| open::second_copy(app, &args, &cwd)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri::plugin::Builder::<tauri::Wry>::new("language").js_init_script(suite::language_script(commands::suite_dir())).build())
        .plugin(tauri_plugin_notification::init())
        .plugin(window::check_saved())
        .plugin(window::state())
        .manage(commands::AppState::default())
        .manage(clipboard::CopiedLinks::default())
        .manage(open::Opened::default())
        .manage(finish::Countdown::new(Duration::from_secs(1), suite::sleep_now))
        .on_window_event(|window, event| {
            if let WindowEvent::Focused(focused) = event {
                window.state::<clipboard::CopiedLinks>().focus_changed(*focused);
                if *focused {
                    let _ = window.emit("window:focused", ());
                }
            }
        })
        .setup(|app| {
            window::show(app.handle());
            open::first_copy(app.handle());
            commands::register();
            let events = app.handle().clone();
            let dir = paths::user_config_dir();
            let history = Arc::new(history::History::open(Some(dir.join("history.jsonl"))));
            let recorder = history.clone();
            let queue = queue::Queue::start(
                Box::new(move |event, payload| {
                    if event == "queue:done" {
                        if let Ok(record) = serde_json::from_value::<history::Record>(payload["record"].clone()) {
                            let followed = record.followed.clone();
                            recorder.record(record);
                            let _ = events.emit("history:changed", ());
                            if let Some(id) = followed {
                                // The queue waits for this function, the trash may take a while.
                                let app = events.clone();
                                tauri::async_runtime::spawn_blocking(move || {
                                    if let Some(subs) = app.try_state::<Arc<subscriptions::Subscriptions>>() {
                                        subs.tidy(&id);
                                    }
                                });
                            }
                        }
                    }
                    if event == "queue:item" && matches!(payload["status"].as_str(), Some("queued" | "downloading")) {
                        finish::stop(&events); // new work
                    }
                    if event == "queue:ended" {
                        let tally = serde_json::from_value(payload.clone()).unwrap_or_default();
                        finish::queue_ended(&events, finish::wanted(&config::load_config()), &tally, idle);
                    }
                    let _ = events.emit(event, payload);
                }),
                Some(dir.join("queue.json")),
                config::night(&config::load_config()).active(),
                Box::new(|window| window.gate(&chrono::Local::now())),
            );
            history.seed(queue.records());
            let events = app.handle().clone();
            let subs = subscriptions::Subscriptions::new(
                queue.clone(),
                history.clone(),
                Box::new(move |event, payload| {
                    let _ = events.emit(event, payload);
                }),
                Box::new(trash::put),
                Some(dir.join("subscriptions.json")),
            );
            app.manage(history);
            app.manage(queue);
            app.manage(subs.clone());
            // Resolve binaries and warn about missing ones at startup.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<commands::AppState>();
                let deps = commands::dependencies(&state, false).await;
                for name in ["yt-dlp", "ffmpeg"] {
                    let info = &deps[name];
                    if info["found"].as_bool() == Some(true) {
                        eprintln!("[ytdlp-gui] {name}: {} ({})", info["version"], info["path"]);
                    } else {
                        eprintln!("[ytdlp-gui] WARNING: {name} not found");
                    }
                }
                let wanted = config::load_config()["check_subscriptions_on_start"] == true;
                if wanted && !subs.is_empty() && commands::require_ytdlp(&state).await.is_ok() {
                    let _ = subs.check(None, binaries::get(false).await);
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::newer_version,
            commands::open_download_page,
            commands::get_status,
            commands::recheck_status,
            commands::update_ytdlp,
            commands::get_config,
            commands::put_config,
            commands::copied_link,
            commands::take_opened,
            commands::fetch_metadata,
            commands::quick_look,
            commands::preview,
            commands::safari_closed,
            commands::get_queue,
            commands::enqueue,
            commands::queue_log,
            commands::cancel_item,
            commands::retry_item,
            commands::start_now,
            commands::reveal_item,
            commands::remove_item,
            commands::clear_finished,
            commands::back_up_accounts,
            commands::restore_accounts,
            commands::choose_folder,
            commands::choose_file,
            commands::notify,
            commands::cancel_sleep,
            commands::send_targets,
            commands::send_to,
            commands::error_report,
            commands::get_history,
            commands::find_in_history,
            commands::open_history,
            commands::reveal_history,
            commands::redownload_history,
            commands::remove_history,
            commands::undo_history,
            commands::get_subscriptions,
            commands::add_subscription,
            commands::cancel_add_subscription,
            commands::update_subscription,
            commands::remove_subscription,
            commands::check_subscriptions,
            commands::cancel_subscription_check,
            commands::download_new_videos,
            commands::skip_new_videos,
            commands::undo_subscriptions,
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Tauri application");

    app.run(|handle, event| match event {
        RunEvent::Exit => {
            if let Some(subs) = handle.try_state::<Arc<subscriptions::Subscriptions>>() {
                subs.shutdown();
            }
            if let Some(queue) = handle.try_state::<Arc<queue::Queue>>() {
                queue.shutdown();
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => open::urls(handle, urls),
        _ => {}
    });
}
