// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tauri::menu::Menu;
// Only the macOS branch builds a custom menu; importing these unconditionally warns on
// every other platform.
use active_win_pos_rs::get_active_window;
#[cfg(target_os = "macos")]
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::Manager;

mod ai;
mod browser_drop;
mod content;
mod contexts;
mod copy;
pub mod db;
mod downloads;
mod drafts;
mod e2ee;
mod e2ee_enrol;
mod e2ee_session;
mod envelope;
mod handover;
pub mod ids;
mod keychain;
mod localkey;
mod logging;
mod models;
mod navigation_guard;
mod net;
mod project_digest;
mod project_folders;
mod settings;
mod shortcuts;
mod startup_failure;
mod stash_ops;
mod stashes;
mod state;
mod sync;
mod sync_engine;
mod sync_host;
mod time;
mod transfer;
mod uierror;
mod utils;
mod window_frame;

use db::DbManager;
use models::Context;
use settings::load_settings_from_disk;
use state::{lock_or_recover, DbState, SettingsState, TrackerState, WsState};
use utils::{
    apply_window_background, apply_window_effects_to_window, ensure_storage_ready, get_app_dir,
    get_system_prompt_path,
};

/// How often the active window is sampled for auto context detection.
///
/// Sampled, because a change of window is not all there is to see: another project in the same
/// editor window changes nothing but its title, and not every system reports that. The
/// interface does not ask, it is told with [`ACTIVE_WINDOW_CHANGED`].
const WINDOW_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The event that carries an `AppContext` when the user went to another window.
const ACTIVE_WINDOW_CHANGED: &str = "active-window-changed";

/// Matches the active window against context rules, caching compiled regexes.
///
/// The regex for a rule used to be compiled on every tick - in fact twice, since the
/// first compile's result was discarded. Rules change rarely, so the compilation is
/// cached and keyed by the pattern actually used.
struct ContextMatcher {
    /// pattern (already case-folded when needed) -> compiled regex, or `None` when the
    /// pattern does not compile, so a bad rule is not retried twice a second.
    compiled: HashMap<String, Option<regex::Regex>>,
}

impl ContextMatcher {
    fn new() -> Self {
        Self {
            compiled: HashMap::new(),
        }
    }

    /// The id of the first context whose rules match, if any.
    ///
    /// `folder_names` maps a context id to the name of the project folder linked to it on
    /// this device, which a rule's `{folder}` stands for. A rule using it for a context with
    /// no folder never matches.
    fn match_context(
        &mut self,
        contexts: &[Context],
        folder_names: &HashMap<String, String>,
        app_name: &str,
        title: &str,
    ) -> Option<String> {
        for ctx in contexts {
            let folder = folder_names.get(&ctx.id).map(String::as_str);
            for rule in &ctx.rules {
                let target = if rule.rule_type == "process" {
                    app_name
                } else {
                    title
                };
                let Some(value) =
                    project_folders::expand_folder_variable(&rule.value, folder, rule.use_regex)
                else {
                    continue;
                };

                let matched = if rule.use_regex {
                    let pattern = if rule.match_case {
                        value
                    } else {
                        format!("(?i){}", value)
                    };
                    self.regex_for(pattern)
                        .map(|re| re.is_match(target))
                        .unwrap_or(false)
                } else if rule.match_case {
                    if rule.match_type == "exact" {
                        target == value
                    } else {
                        target.contains(&value)
                    }
                } else {
                    let target = target.to_lowercase();
                    let value = value.to_lowercase();
                    if rule.match_type == "exact" {
                        target == value
                    } else {
                        target.contains(&value)
                    }
                };

                if matched {
                    return Some(ctx.id.clone());
                }
            }
        }
        None
    }

    /// The compiled form of `pattern`, compiling it at most once.
    fn regex_for(&mut self, pattern: String) -> Option<&regex::Regex> {
        self.compiled
            .entry(pattern)
            .or_insert_with_key(|p| match regex::Regex::new(p) {
                Ok(re) => Some(re),
                Err(e) => {
                    log::warn!("Ignoring context rule with invalid regex {:?}: {}", p, e);
                    None
                }
            })
            .as_ref()
    }
}

/// Whether a window is one of ours, by the name the system gives its app.
fn is_stashpad(app_name: &str) -> bool {
    let name = app_name.to_lowercase();
    name.contains("stashpad") || name == "app" || name == "webview"
}

/// Follow the window in front for as long as the app runs, and tell the interface about it.
///
/// This thread used to hold the global DB mutex across `get_contexts()` *and* the whole nested
/// rule loop, recompiling every regex rule twice per tick (the first compile's result was
/// thrown away outright) - twice a second, forever. Every stash and sync command contends on
/// that same mutex, so the poller was a permanent tax on the rest of the app. Now it copies the
/// rules out under the lock, releases it, and matches against the copy, with compiled regexes
/// cached between ticks.
fn watch_active_window(
    app: tauri::AppHandle,
    tracker: Arc<Mutex<TrackerState>>,
    settings: Arc<SettingsState>,
    db: Arc<DbState>,
) {
    use tauri::Emitter;

    thread::spawn(move || {
        let mut matcher = ContextMatcher::new();

        loop {
            let is_auto = settings.lock_settings().auto_context_detection;
            let window = if is_auto {
                get_active_window().ok()
            } else {
                None
            };

            if let Some(window) = window.filter(|window| !is_stashpad(&window.app_name)) {
                // Copy the rules out and drop the lock immediately. Matching is
                // pure computation and has no business holding the database.
                let (contexts, folder_names) = {
                    let db = db.lock_db();
                    let folder_names: HashMap<String, String> = db
                        .get_context_folders()
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(id, path)| {
                            project_folders::folder_name(&path).map(|name| (id, name))
                        })
                        .collect();
                    (db.get_contexts().unwrap_or_default(), folder_names)
                };
                let context = matcher.match_context(
                    &contexts,
                    &folder_names,
                    &window.app_name,
                    &window.title,
                );

                let news = lock_or_recover(&tracker).note(window.title, window.app_name, context);
                if let Some(news) = news {
                    if let Err(e) = app.emit(ACTIVE_WINDOW_CHANGED, news) {
                        log::warn!("Could not report the window in front: {}", e);
                    }
                }
            }
            thread::sleep(WINDOW_POLL_INTERVAL);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 0. Before anything can log: everything up to the setup hook is held for the file.
    logging::install();

    // 1. Initialize Storage
    ensure_storage_ready();

    // 1b. Probe the OS credential store before anything reads a secret.
    //
    // `load_settings_from_disk` below pulls the cloud token and the provider key, and it
    // asks the credential store first - so the probe has to have run by then, or every
    // read takes the file fallback and every write puts the secret back there.
    keychain::probe_keychain();

    // 1c. On a machine with no credential store, work out whether a device passphrase is
    // set and whether it can be restored without asking. Must follow the probe: on every
    // machine that has a store this is a no-op.
    let local_key_status = localkey::initialize();
    log::info!("Device key status at startup: {:?}", local_key_status);

    let settings = load_settings_from_disk();

    // 2. Initialize DB
    let db_path = get_app_dir().join("stashpad.db");
    let db_manager = DbManager::new(&db_path).unwrap_or_else(|e| {
        startup_failure::cannot_open_database(&db_path, &e, settings.locale.as_deref())
    });

    let db_state = Arc::new(DbState {
        db: Arc::new(Mutex::new(db_manager)),
    });

    let tracker_state = Arc::new(Mutex::new(TrackerState::default()));
    let settings_state = Arc::new(SettingsState {
        settings: Mutex::new(settings),
    });

    // 2b. First launch after the credential store started working: move the secrets out
    // of settings.json. No-op on every later launch, and on machines that have no store.
    settings::migrate_secrets_into_keychain(&settings_state);

    let ws_state = Arc::new(WsState {
        task_handle: Mutex::new(None),
    });

    // The sync engine. Idle until the interface is up and asks for it.
    sync_host::install(db_state.clone(), settings_state.clone(), ws_state.clone());

    // Clone for setup hook
    let settings_state_for_setup = settings_state.clone();
    let db_state_for_setup = db_state.clone();
    let tracker_state_for_setup = tracker_state.clone();

    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut context = tauri::generate_context!();
    #[cfg(target_os = "macos")]
    window_frame::centre_buttons(context.config_mut(), window_frame::macos_version());

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _| {
            // Not what they are: after linking, the browser passes the sign-in code here.
            log::info!("A second instance was started ({} arguments)", argv.len());
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .setup(move |app| {
            // The log file needs the app's log folder, which only exists from here on.
            // Everything logged before now - settings validation, the database migration,
            // the credential store probe - was held by `logging` and is replayed into it.
            let (log_plugin, max_level, logger) = tauri_plugin_log::Builder::default()
                .level(logging::OTHER_LEVEL)
                .level_for("app_lib", logging::APP_LEVEL)
                .max_file_size(logging::MAX_FILE_BYTES)
                .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepSome(
                    logging::KEEP_ARCHIVED,
                ))
                .targets([
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
                    // Dev runs get their own file, so they never mix into the log a user
                    // of the installed app would send.
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
                        file_name: cfg!(debug_assertions).then(|| "stashpad-dev".to_string()),
                    }),
                ])
                .split(app.handle())?;
            logging::attach(logger, max_level);
            app.handle().plugin(log_plugin)?;

            // Clear completed stashes. Only here: a second start of the app gets as far as the
            // single-instance plugin, which runs before this, and used to clear the queue of
            // the one that is open. Settings are copied out first so the two locks are never
            // held at once - the same ordering every command uses.
            {
                let settings = settings_state_for_setup.lock_settings().clone();
                stashes::tidy_up_at_startup(&db_state_for_setup, &settings);
                transfer::clear_leftovers();
            }

            sync_host::attach(app.handle().clone());

            // Open this installation's copy of the content key, if there is one.
            //
            // The key is memory-only by design and has to be recovered on every start. Until
            // this existed the only thing that did it was `e2ee_status`, reached from the
            // encryption panel alone - so an encrypted account came up locked, every sync was
            // refused with "Update Stashpad: this account is now encrypted and this version
            // cannot read it", and the panel's answer was to type the recovery code. None of
            // that was needed: the device key was sitting in the credential store the whole
            // time.
            e2ee_enrol::unlock_in_background(&settings_state_for_setup);

            // Apply initial window effects based on saved settings
            let settings = settings_state_for_setup.lock_settings();
            let visual_effects_enabled = settings.visual_effects_enabled;
            let theme = settings.theme.clone();
            let global_toggle = settings.shortcuts.get(shortcuts::GLOBAL_TOGGLE).cloned();
            // The native menu is built here, before the webview reports a locale, so the
            // one label we own is picked from the saved setting instead. It only changes
            // on restart, which matches the rest of the menu.
            #[cfg(target_os = "macos")]
            let locale = settings.locale.clone();
            drop(settings); // Release lock

            // The shortcut that shows and hides the window. Registered here as well as on
            // every change, because a saved shortcut has to work from the first launch.
            shortcuts::apply_global_toggle(app.handle(), None, global_toggle.as_deref());

            if let Some(window) = app.get_webview_window("main") {
                // Clear only when translucency is actually on. A permanently transparent
                // window is what let the desktop show through wherever the webview had
                // not painted.
                apply_window_background(&window, visual_effects_enabled, theme.as_deref());

                // Build app menu with "Check for Updates…" item on macOS;
                // fall back to default menu on other platforms.
                #[cfg(target_os = "macos")]
                {
                    let _ = (|| -> Result<(), Box<dyn std::error::Error>> {
                        let check_updates_label = match locale.as_deref() {
                            Some("de") => "Nach Updates suchen…",
                            Some("zh") => "检查更新…",
                            _ => "Check for Updates…",
                        };
                        let check_updates_item = MenuItemBuilder::new(check_updates_label)
                            .id("check_for_updates")
                            .build(app)?;
                        // Not the predefined item: that one ends the process on the spot,
                        // without asking about text that has not been saved.
                        let quit_label = match locale.as_deref() {
                            Some("de") => "Stashpad beenden",
                            Some("zh") => "退出 Stashpad",
                            _ => "Quit Stashpad",
                        };
                        let quit_item = MenuItemBuilder::new(quit_label)
                            .id("quit")
                            .accelerator("Cmd+Q")
                            .build(app)?;
                        // Named here, because the default for both is the name of the app
                        // file, which is lower case.
                        let about_label = match locale.as_deref() {
                            Some("de") => "Über Stashpad",
                            Some("zh") => "关于 Stashpad",
                            _ => "About Stashpad",
                        };
                        let about_item = PredefinedMenuItem::about(app, Some(about_label), None)?;
                        let hide_label = match locale.as_deref() {
                            Some("de") => "Stashpad ausblenden",
                            Some("zh") => "隐藏 Stashpad",
                            _ => "Hide Stashpad",
                        };
                        let hide_item = PredefinedMenuItem::hide(app, Some(hide_label))?;
                        // macOS shows the bundle's name in place of this title, see
                        // `bundleName` in tauri.macos.conf.json.
                        let app_submenu = SubmenuBuilder::new(app, "Stashpad")
                            .item(&about_item)
                            .item(&check_updates_item)
                            .separator()
                            .services()
                            .separator()
                            .item(&hide_item)
                            .hide_others()
                            .show_all()
                            .separator()
                            .item(&quit_item)
                            .build()?;
                        let edit_submenu = SubmenuBuilder::new(app, "Edit")
                            .undo()
                            .redo()
                            .separator()
                            .cut()
                            .copy()
                            .paste()
                            .select_all()
                            .build()?;
                        let window_submenu = SubmenuBuilder::new(app, "Window")
                            .minimize()
                            .separator()
                            .close_window()
                            .build()?;
                        let menu = MenuBuilder::new(app)
                            .item(&app_submenu)
                            .item(&edit_submenu)
                            .item(&window_submenu)
                            .build()?;
                        app.set_menu(menu)?;
                        Ok(())
                    })();
                }
                #[cfg(not(target_os = "macos"))]
                {
                    if let Ok(menu) = Menu::default(app.handle()) {
                        let _ = app.set_menu(menu);
                    }
                }

                // The two menu items of our own
                app.on_menu_event(|app, event| match event.id().0.as_str() {
                    "check_for_updates" => {
                        use tauri::Emitter;
                        let _ = app.emit("menu:check-for-updates", ());
                    }
                    // Closing the only window ends the app, and the window asks first.
                    "quit" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.close();
                        }
                    }
                    _ => {}
                });

                apply_window_effects_to_window(&window, visual_effects_enabled, theme.as_deref());
            }

            watch_active_window(
                app.handle().clone(),
                tracker_state_for_setup.clone(),
                settings_state_for_setup.clone(),
                db_state_for_setup.clone(),
            );

            // Watch system prompt file
            let app_handle = app.handle().clone();
            thread::spawn(move || {
                let path = get_system_prompt_path();
                let mut last_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();

                loop {
                    thread::sleep(Duration::from_secs(2));
                    let current_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
                    if current_mtime != last_mtime {
                        last_mtime = current_mtime;
                        // Emit event
                        use tauri::Emitter;
                        let _ = app_handle.emit("system-prompt-changed", ());
                    }
                }
            });

            Ok(())
        })
        .manage(tracker_state)
        .manage(db_state)
        .manage(settings_state);

    builder
        .plugin(navigation_guard::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_frame::remembered_state())
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, _shortcut, event| {
                    // Handle global shortcut (toggle window)
                    use tauri::Manager;
                    use tauri_plugin_global_shortcut::ShortcutState; // For get_webview_window

                    if event.state == ShortcutState::Pressed {
                        if let Some(window) = app.get_webview_window("main") {
                            let is_shown = window.is_visible().unwrap_or(false)
                                && window.is_focused().unwrap_or(false)
                                && !window.is_minimized().unwrap_or(false);
                            if is_shown {
                                // On macOS, minimize instead of hide to stay in Cmd+Tab and dock
                                #[cfg(target_os = "macos")]
                                {
                                    let _ = window.minimize();
                                }
                                #[cfg(not(target_os = "macos"))]
                                {
                                    let _ = window.hide();
                                }
                            } else {
                                // Restore: unminimize on macOS, show on all platforms
                                #[cfg(target_os = "macos")]
                                {
                                    let _ = window.unminimize();
                                }
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            utils::get_previous_app_info,
            utils::get_smart_transfer_target,
            stashes::create_stash,
            stashes::update_stash,
            stashes::set_stash_completed,
            stashes::move_stash,
            stashes::duplicate_stash,
            stashes::save_stash_order,
            transfer::export_context_archive,
            transfer::read_import_archive,
            transfer::commit_import,
            transfer::discard_import,
            stashes::load_stashes,
            drafts::load_drafts,
            drafts::save_drafts,
            stashes::delete_stash,
            stashes::complete_open_stashes,
            stashes::delete_completed_stashes,
            copy::copy_stash,
            stashes::trigger_auto_cleanup,
            stashes::save_asset,
            stashes::save_asset_from_path,
            stashes::attach_file,
            ai::ai_enhance,
            ai::ai_test_connection,
            stashes::delete_asset,
            stashes::read_file_for_preview,
            utils::show_in_folder,
            utils::copy_to_clipboard,
            utils::read_clipboard_text,
            utils::start_drag,
            utils::get_device_id,
            settings::get_settings,
            settings::save_settings,
            settings::save_video_volume,
            settings::remove_api_key,
            settings::cloud_logout,
            localkey::local_key_status,
            localkey::local_key_is_remembered,
            localkey::unlock_local_key,
            localkey::set_local_passphrase,
            localkey::set_local_key_remembered,
            localkey::decline_local_key,
            localkey::forget_local_passphrase,
            e2ee_enrol::e2ee_status,
            e2ee_enrol::e2ee_register_device,
            e2ee_enrol::e2ee_enable,
            e2ee_enrol::e2ee_reissue_recovery,
            e2ee_enrol::e2ee_approve_device,
            e2ee_enrol::e2ee_recover,
            e2ee_enrol::e2ee_acknowledge_recovery,
            e2ee_enrol::e2ee_start_conversion,
            e2ee_enrol::e2ee_conversion_progress,
            e2ee_enrol::e2ee_seal,
            e2ee_enrol::e2ee_create_access_key,
            handover::pick_files,
            handover::pick_save_path,
            handover::read_handed_over_file,
            handover::file_size,
            utils::is_windows_10,
            contexts::get_contexts,
            contexts::create_context,
            contexts::update_context,
            contexts::mark_context_used,
            contexts::delete_context,
            project_folders::get_context_folders,
            project_folders::pick_context_folder,
            project_folders::unlink_context_folder,
            project_folders::clear_context_folders,
            project_folders::list_context_files,
            project_folders::preview_context_file,
            project_digest::preview_context_digest,
            project_digest::ai_suggest_description,
            utils::set_autostart,
            utils::get_autostart_enabled,
            sync::fetch_cloud_account,
            sync::fetch_cloud_usage,
            utils::check_screen_recording_permission,
            utils::open_macos_screen_recording_settings,
            utils::check_apple_intelligence_available,
            utils::apple_intelligence_enhance,
            utils::get_system_prompt,
            utils::get_system_prompt_path_str,
            utils::check_system_prompt_exists,
            utils::create_system_prompt_file,
            utils::open_system_prompt_file,
            sync::exchange_link_code_api,
            sync_host::cloud_sync_start,
            sync_host::cloud_sync_status,
            sync_host::cloud_sync_now,
            sync_host::cloud_sync_authenticated,
            sync_host::attachment_downloads,
            sync_host::request_attachment,
            utils::get_installation_source,
            logging::log_frontend,
            browser_drop::read_dropped_image,
            shortcuts::global_shortcut_error
        ])
        .plugin(tauri_plugin_deep_link::init())
        // There is no `.setup()` here on purpose.
        //
        // `Builder::setup` keeps one boxed closure and a second call silently replaces the
        // first. An empty `.setup(|_app| Ok(()))` used to sit on this line, so the real
        // setup registered further up - window effects, the theme, and later the credential
        // store diagnostics and the startup unlock - never ran at all. Nothing warns about
        // it: the build succeeds and the hook is simply gone.
        //
        // Anything that needs to happen at startup belongs in that one hook.
        .build(context)
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            // A drop is the user handing these files over; only they may be read later.
            // Recorded here, before the webview hears of the drop. Enter carries the same
            // paths, so they are known even before the drop lands. See handover.rs.
            if let tauri::RunEvent::WindowEvent {
                event:
                    tauri::WindowEvent::DragDrop(
                        tauri::DragDropEvent::Enter { paths, .. }
                        | tauri::DragDropEvent::Drop { paths, .. },
                    ),
                ..
            } = &event
            {
                handover::record(paths);
            }
            if let tauri::RunEvent::WebviewEvent {
                event:
                    tauri::WebviewEvent::DragDrop(
                        tauri::DragDropEvent::Enter { paths, .. }
                        | tauri::DragDropEvent::Drop { paths, .. },
                    ),
                ..
            } = &event
            {
                handover::record(paths);
            }
            if let tauri::RunEvent::WindowEvent {
                event: tauri::WindowEvent::Focused(_),
                ..
            } = &event
            {
                if let Some(tracker) = app_handle.try_state::<Arc<Mutex<TrackerState>>>() {
                    lock_or_recover(&tracker).stashpad_had_focus();
                }
            }
            if let tauri::RunEvent::Exit = event {
                log::info!("App exiting, cleaning up...");
                cleanup_websocket_state(app_handle);
                cleanup_database_state(app_handle);
            }
        });
}

fn cleanup_websocket_state<R: tauri::Runtime>(app_handle: &tauri::AppHandle<R>) {
    use tauri::Manager;
    if let Some(ws_arc_state) = app_handle.try_state::<Arc<WsState>>() {
        let ws_arc: &Arc<WsState> = ws_arc_state.inner();
        if let Some(handle) = lock_or_recover(&ws_arc.task_handle).take() {
            handle.abort();
        }
    }
}

/// Checkpoint the WAL on the way out, but never at the cost of hanging the exit.
///
/// This runs on the main thread during `RunEvent::Exit`. A plain `.lock()` here blocks
/// until whatever worker holds the database is done - a large archive import or a
/// cleanup pass over thousands of stashes - so the window disappeared while the process
/// stayed alive, which is the "app won't close, needs killing" report.
///
/// Skipping the checkpoint is safe: the WAL is not lost, SQLite simply replays it the
/// next time the database is opened. A missed truncation is a slightly larger file, not
/// data loss, so a bounded wait is strictly better than an unbounded one.
fn cleanup_database_state<R: tauri::Runtime>(app_handle: &tauri::AppHandle<R>) {
    use std::sync::Arc;
    use tauri::Manager;

    /// Total time we are willing to spend waiting for the database on shutdown.
    const SHUTDOWN_LOCK_BUDGET: Duration = Duration::from_secs(2);
    const RETRY_DELAY: Duration = Duration::from_millis(25);

    let Some(db_state) = app_handle.try_state::<Arc<DbState>>() else {
        return;
    };
    let db_arc = &db_state.db;
    let deadline = std::time::Instant::now() + SHUTDOWN_LOCK_BUDGET;

    loop {
        match db_arc.try_lock() {
            Ok(db) => {
                let _: rusqlite::Result<()> = db.prepare_shutdown();
                log::info!("DB shutdown successful (WAL checkpointed).");
                return;
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                // A panic already happened; still worth checkpointing.
                let _: rusqlite::Result<()> = poisoned.into_inner().prepare_shutdown();
                return;
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    log::warn!(
                        "Database still busy at exit; skipping WAL checkpoint so the \
                         process can terminate. The WAL replays on next launch."
                    );
                    return;
                }
                thread::sleep(RETRY_DELAY);
            }
        }
    }
}

#[cfg(test)]
mod matcher_tests {
    use super::*;
    use crate::models::ContextRule;

    fn rule(rule_type: &str, value: &str, match_type: &str, use_regex: bool) -> ContextRule {
        ContextRule {
            rule_type: rule_type.to_string(),
            value: value.to_string(),
            match_type: match_type.to_string(),
            match_case: false,
            use_regex,
        }
    }

    fn context(id: &str, rules: Vec<ContextRule>) -> Context {
        Context {
            id: id.to_string(),
            name: id.to_string(),
            description: None,
            rules,
            last_used: None,
            updated_at: None,
            deleted: false,
        }
    }

    fn folders(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect()
    }

    fn matched(
        contexts: &[Context],
        folder_names: &HashMap<String, String>,
        app: &str,
        title: &str,
    ) -> Option<String> {
        ContextMatcher::new().match_context(contexts, folder_names, app, title)
    }

    #[test]
    fn rules_without_the_variable_match_as_they_always_did() {
        let contexts = vec![
            context("work", vec![rule("process", "excel", "contains", false)]),
            context("notes", vec![rule("title", "Project X", "exact", false)]),
        ];
        let none = HashMap::new();

        assert_eq!(
            matched(&contexts, &none, "EXCEL.EXE", "Book1").as_deref(),
            Some("work")
        );
        assert_eq!(
            matched(&contexts, &none, "code", "project x").as_deref(),
            Some("notes")
        );
        assert_eq!(matched(&contexts, &none, "code", "Project X - draft"), None);
    }

    #[test]
    fn the_variable_matches_the_name_of_the_contexts_own_folder() {
        let contexts = vec![
            context(
                "a",
                vec![rule(
                    "title",
                    "{folder} - Visual Studio Code",
                    "contains",
                    false,
                )],
            ),
            context(
                "b",
                vec![rule(
                    "title",
                    "{folder} - Visual Studio Code",
                    "contains",
                    false,
                )],
            ),
        ];
        let names = folders(&[("a", "stashpad"), ("b", "website")]);

        assert_eq!(
            matched(
                &contexts,
                &names,
                "code",
                "main.rs - stashpad - Visual Studio Code"
            )
            .as_deref(),
            Some("a")
        );
        assert_eq!(
            matched(
                &contexts,
                &names,
                "code",
                "index.astro - website - Visual Studio Code"
            )
            .as_deref(),
            Some("b")
        );
        assert_eq!(
            matched(&contexts, &names, "code", "other - Visual Studio Code"),
            None
        );
    }

    #[test]
    fn a_rule_using_the_variable_never_matches_a_context_with_no_folder_here() {
        // An empty expansion would make "{folder}" contain nothing, and match every window.
        let contexts = vec![context(
            "a",
            vec![rule("title", "{folder}", "contains", false)],
        )];

        assert_eq!(
            matched(&contexts, &HashMap::new(), "code", "any window at all"),
            None
        );
        assert_eq!(
            matched(&contexts, &folders(&[("other", "x")]), "code", "x"),
            None
        );
    }

    #[test]
    fn the_variable_works_in_exact_and_case_sensitive_rules() {
        let mut exact = rule("title", "{folder}", "exact", false);
        let contexts = vec![context("a", vec![exact.clone()])];
        let names = folders(&[("a", "Stashpad")]);
        assert_eq!(
            matched(&contexts, &names, "code", "stashpad").as_deref(),
            Some("a")
        );

        exact.match_case = true;
        let contexts = vec![context("a", vec![exact])];
        assert_eq!(matched(&contexts, &names, "code", "stashpad"), None);
        assert_eq!(
            matched(&contexts, &names, "code", "Stashpad").as_deref(),
            Some("a")
        );
    }

    #[test]
    fn in_a_regex_rule_the_folder_name_matches_only_itself() {
        let contexts = vec![context(
            "a",
            vec![rule("title", r"^{folder} \(Git\)", "contains", true)],
        )];
        let names = folders(&[("a", "c++.app")]);

        assert_eq!(
            matched(&contexts, &names, "x", "c++.app (Git)").as_deref(),
            Some("a")
        );
        // Unescaped, `c++.app` would match "cc-app" - the dots and pluses are not wildcards.
        assert_eq!(matched(&contexts, &names, "x", "ccc-app (Git)"), None);
    }

    #[test]
    fn a_rule_that_cannot_expand_does_not_stop_the_contexts_other_rules() {
        let contexts = vec![context(
            "a",
            vec![
                rule("title", "{folder}", "contains", false),
                rule("process", "excel", "contains", false),
            ],
        )];

        assert_eq!(
            matched(&contexts, &HashMap::new(), "excel.exe", "Book1").as_deref(),
            Some("a")
        );
    }
}
