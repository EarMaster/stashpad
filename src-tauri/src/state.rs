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

use crate::db::DbManager;
use crate::models::{AppContext, Settings};
use std::sync::{Arc, Mutex, MutexGuard};

/// Take a lock, recovering the guard if a previous holder panicked.
///
/// `std::sync::Mutex` poisons itself when a thread panics while holding it, so the
/// usual `.lock().unwrap()` turns one panic into a permanent outage: every later
/// lock panics too, for the life of the process. Because Tauri does not
/// `catch_unwind` command bodies, a panicking command also drops its IPC responder
/// without answering, so the webview's `await invoke(...)` never settles - not
/// resolve, not reject. The two together are exactly the "app frozen, must be
/// force-closed" report: the window still paints while every command is dead.
///
/// The data behind these mutexes is a database handle, a settings struct and a
/// window tracker. A panic mid-update can leave them stale, never structurally
/// broken, so continuing with the value is strictly better than bricking the app.
/// The recovery is logged because it means a panic happened somewhere that must be
/// fixed at the source.
pub fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            log::error!(
                "Recovered a poisoned lock - a previous holder panicked. \
                 State may be stale; the panic itself needs fixing."
            );
            poisoned.into_inner()
        }
    }
}

pub struct DbState {
    pub db: Arc<Mutex<DbManager>>,
}

impl DbState {
    /// The database handle. Never poisons the app - see [`lock_or_recover`].
    pub fn lock_db(&self) -> MutexGuard<'_, DbManager> {
        lock_or_recover(&self.db)
    }
}

pub struct WsState {
    /// Handle to the background task that manages the WebSocket connection
    pub task_handle: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

/// The last window in front that was not Stashpad's own.
#[derive(Default)]
pub struct TrackerState {
    pub last_external_app: Option<AppContext>,
    /// Stashpad had the focus since the last report.
    was_in_stashpad: bool,
}

impl TrackerState {
    /// Take down the window in front. Returns what to tell the interface, if it is news:
    /// another window, another title, or the same window after a while in Stashpad. The last
    /// counts because a context picked by hand only holds until the user goes back to work.
    pub fn note(
        &mut self,
        window_title: String,
        process_name: String,
        detected_context_id: Option<String>,
    ) -> Option<AppContext> {
        let visit = match &self.last_external_app {
            Some(last)
                if !self.was_in_stashpad
                    && last.window_title == window_title
                    && last.process_name == process_name
                    && last.detected_context_id == detected_context_id =>
            {
                return None;
            }
            Some(last) => last.visit + 1,
            None => 1,
        };
        let seen = AppContext {
            window_title,
            process_name,
            detected_context_id,
            visit,
        };
        self.was_in_stashpad = false;
        self.last_external_app = Some(seen.clone());
        Some(seen)
    }

    /// Stashpad got or lost the focus. Said by the window rather than found out by looking,
    /// which happens once a second and would miss a short stay.
    pub fn stashpad_had_focus(&mut self) {
        self.was_in_stashpad = true;
    }
}

pub struct SettingsState {
    pub settings: Mutex<Settings>,
}

impl SettingsState {
    /// The live settings. Never poisons the app - see [`lock_or_recover`].
    pub fn lock_settings(&self) -> MutexGuard<'_, Settings> {
        lock_or_recover(&self.settings)
    }
}

#[cfg(test)]
mod tracker_tests {
    use super::TrackerState;

    fn note(tracker: &mut TrackerState, title: &str, context: Option<&str>) -> Option<u64> {
        tracker
            .note(title.into(), "code".into(), context.map(str::to_string))
            .map(|seen| seen.visit)
    }

    #[test]
    fn a_window_is_reported_once() {
        let mut tracker = TrackerState::default();
        assert_eq!(note(&mut tracker, "one", Some("a")), Some(1));
        assert_eq!(note(&mut tracker, "one", Some("a")), None);
        assert_eq!(note(&mut tracker, "one", Some("a")), None);
    }

    #[test]
    fn another_title_in_the_same_window_is_news() {
        let mut tracker = TrackerState::default();
        note(&mut tracker, "one", Some("a"));
        assert_eq!(note(&mut tracker, "two", Some("b")), Some(2));
    }

    /// The rules may have changed while the window stayed the same.
    #[test]
    fn another_context_for_the_same_window_is_news() {
        let mut tracker = TrackerState::default();
        note(&mut tracker, "one", None);
        assert_eq!(note(&mut tracker, "one", Some("a")), Some(2));
    }

    #[test]
    fn going_back_from_stashpad_is_news_once() {
        let mut tracker = TrackerState::default();
        note(&mut tracker, "one", Some("a"));
        tracker.stashpad_had_focus();
        assert_eq!(note(&mut tracker, "one", Some("a")), Some(2));
        assert_eq!(note(&mut tracker, "one", Some("a")), None);
    }
}
