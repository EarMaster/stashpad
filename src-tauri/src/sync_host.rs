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

//! Plugs the sync engine into the app: its database, its settings, its network calls, and
//! the webview it reports to. The decisions are all in [`crate::sync_engine`].

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter};

use crate::downloads::{DownloadUpdate, Downloads, Fetcher};
use crate::models::{CloudConfig, Context, StashItem, StashPosition};
use crate::settings::persist_settings_off_thread;
use crate::state::{DbState, SettingsState, WsState};
use crate::sync_engine::{RemoteListener, StatusUpdate, SyncBackend, SyncEngine, SyncEvent};
use crate::uierror::UiError;

/// One engine per process. Global because everything that changes local data has to reach it,
/// and threading it through a dozen unrelated commands would make it easy to forget one.
static ENGINE: OnceLock<Arc<SyncEngine<Host>>> = OnceLock::new();

/// Brings in the files of attachments that synced without them.
static DOWNLOADS: OnceLock<Arc<Downloads<Files>>> = OnceLock::new();

/// Set once the app is up. Nothing syncs before the interface has asked for it.
static APP: OnceLock<AppHandle> = OnceLock::new();

pub struct Host {
    db: Arc<DbState>,
    settings: Arc<SettingsState>,
    ws: Arc<WsState>,
}

struct Files {
    db: Arc<DbState>,
    settings: Arc<SettingsState>,
}

/// Create the engine. It stays idle until the interface calls [`cloud_sync_start`].
pub fn install(db: Arc<DbState>, settings: Arc<SettingsState>, ws: Arc<WsState>) {
    let runtime = tauri::async_runtime::handle().inner().clone();
    let files = Files {
        db: db.clone(),
        settings: settings.clone(),
    };
    let _ = DOWNLOADS.set(Downloads::new(files, runtime.clone()));
    let _ = ENGINE.set(SyncEngine::new(Host { db, settings, ws }, runtime));
}

/// Where to send events.
pub fn attach(app: AppHandle) {
    let _ = APP.set(app);
}

/// Start or stop syncing when the settings now say otherwise.
pub fn settings_changed() {
    if let Some(engine) = ENGINE.get() {
        engine.settings_changed();
    }
}

/// Schedule a sync for something this device changed.
pub fn local_change() {
    if let Some(engine) = ENGINE.get() {
        engine.trigger();
    }
}

/// Calls [`local_change`] when it goes out of scope.
///
/// Take it on the first line of a command that changes local data. Being declared first it
/// is dropped last, after the database lock is released: scheduling reads the settings, and
/// the two locks are never held together.
#[must_use]
pub struct SyncAfter;

impl Drop for SyncAfter {
    fn drop(&mut self) {
        local_change();
    }
}

impl Host {
    fn user_id(&self) -> String {
        crate::sync::account_id(&self.settings)
    }
}

impl SyncBackend for Host {
    fn config(&self) -> Option<CloudConfig> {
        self.settings.lock_settings().cloud_config.clone()
    }

    async fn save_cursor(&self, user_id: Option<String>, cursor: String) {
        {
            let mut settings = self.settings.lock_settings();
            let config = settings.cloud_config.as_mut();
            if !config.is_some_and(|config| config.advance(&user_id, cursor)) {
                return;
            }
        }
        persist_settings_off_thread(&self.settings).await;
    }

    async fn refresh_account(&self) -> Result<(), UiError> {
        crate::sync::refresh_cloud_account(&self.settings)
            .await
            .map(|_| ())
    }

    async fn device_id(&self, migrate_from: Option<String>) -> Result<String, UiError> {
        crate::utils::get_device_id(migrate_from).await
    }

    async fn device_name(&self) -> String {
        crate::utils::device_name()
    }

    fn load_stashes(&self) -> Result<Vec<StashItem>, UiError> {
        db(self.db.lock_db().get_stashes_for_sync())
    }

    fn load_contexts(&self) -> Result<Vec<Context>, UiError> {
        db(self.db.lock_db().get_contexts_for_sync())
    }

    fn claim_stashes(&self) -> Result<Vec<StashItem>, UiError> {
        db(self.db.lock_db().claim_pending_stashes())
    }

    fn claim_contexts(&self) -> Result<Vec<Context>, UiError> {
        db(self.db.lock_db().claim_pending_contexts())
    }

    fn claim_positions(&self) -> Result<Vec<StashPosition>, UiError> {
        db(self.db.lock_db().claim_pending_positions())
    }

    fn queue_everything(&self) -> Result<(), UiError> {
        // An encrypted account may already hold them unsealed, and is never done converting
        // as long as it does.
        let with_intro = crate::e2ee_session::is_encrypted(&self.user_id());
        db(self.db.lock_db().queue_everything(with_intro))
    }

    fn drop_attachments(&self, ids: &[String]) -> Result<usize, UiError> {
        let (files, rows) = db(self.db.lock_db().delete_removed_attachments(ids))?;
        crate::stash_ops::delete_files(&crate::stashes::cache_dir(), &files);
        Ok(rows)
    }

    fn forget_uploads(&self, ids: &[String]) -> Result<(), UiError> {
        db(self.db.lock_db().forget_uploads(ids))
    }

    fn delete_vanished(&self, stashes: &[String], contexts: &[String]) -> Result<usize, UiError> {
        let deleted = db(self.db.lock_db().delete_vanished(stashes, contexts))?;
        crate::stash_ops::remove_files(&crate::stashes::cache_dir(), &deleted);
        Ok(deleted.len())
    }

    fn may_open_more(&self) -> bool {
        crate::e2ee_session::may_open_more(&self.user_id())
    }

    fn note_records(&self, unreadable: &[String], readable: &[String], everything: bool) -> usize {
        crate::e2ee_session::note_records(&self.user_id(), unreadable, readable, everything)
    }

    fn removed_attachments(&self) -> Result<HashMap<String, Vec<String>>, UiError> {
        db(self.db.lock_db().removed_attachments())
    }

    fn forget_removed_attachments(&self, ids: &[String]) -> Result<(), UiError> {
        db(self.db.lock_db().forget_removed_attachments(ids))
    }

    fn mark_stashes_synced(&self, ids: &[String]) -> Result<(), UiError> {
        db(self.db.lock_db().mark_synced("stashes", ids))
    }

    fn mark_contexts_synced(&self, ids: &[String]) -> Result<(), UiError> {
        db(self.db.lock_db().mark_synced("contexts", ids))
    }

    fn mark_positions_synced(&self, ids: &[String], latest: u64) -> Result<(), UiError> {
        db(self.db.lock_db().mark_positions_synced(ids, latest))
    }

    fn import_stashes(&self, stashes: Vec<StashItem>) -> Result<(), UiError> {
        let deleted = db(self.db.lock_db().import_stashes(&stashes))?;
        crate::stash_ops::remove_files(&crate::stashes::cache_dir(), &deleted);
        Ok(())
    }

    fn import_contexts(&self, contexts: Vec<Context>) -> Result<(), UiError> {
        // A context deleted on another device takes its stashes with it here too.
        let deleted = db(self.db.lock_db().import_contexts(&contexts))?;
        crate::stash_ops::remove_files(&crate::stashes::cache_dir(), &deleted);
        Ok(())
    }

    fn import_positions(
        &self,
        positions: Vec<StashPosition>,
        latest: u64,
    ) -> Result<usize, UiError> {
        db(self.db.lock_db().import_positions(&positions, latest))
    }

    async fn push_stashes(&self, payload: Value) -> Result<Value, UiError> {
        crate::sync::push_stashes(&self.settings, payload).await
    }

    async fn push_contexts(&self, payload: Value) -> Result<Value, UiError> {
        crate::sync::push_contexts(&self.settings, payload).await
    }

    async fn upload_attachment(&self, id: String) -> Result<bool, UiError> {
        crate::sync::upload_attachment_to_cloud(&self.db, &self.settings, id).await
    }

    async fn convert_attachments(&self) -> Result<bool, UiError> {
        let report =
            crate::sync::convert_attachments_to_encrypted(&self.db, &self.settings).await?;
        if report.converted > 0 {
            log::info!(
                "[CloudSync] Re-encrypted {} of {} older attachment(s)",
                report.converted,
                report.remaining
            );
        }
        Ok(report.more)
    }

    fn connect(&self, on_remote_change: RemoteListener) -> Result<(), UiError> {
        crate::sync::connect_websocket(&self.settings, &self.ws, on_remote_change)
    }

    fn disconnect(&self) {
        crate::sync::disconnect_websocket(&self.ws);
    }

    fn emit(&self, event: SyncEvent) {
        match event {
            SyncEvent::Status(update) => send("cloud:sync-status", update),
            SyncEvent::AttachmentsMissing(ids) => {
                if let Some(downloads) = DOWNLOADS.get() {
                    downloads.enqueue(ids);
                }
            }
        }
    }
}

impl Fetcher for Files {
    async fn fetch(&self, id: String) -> Result<String, UiError> {
        crate::sync::download_attachment_from_cloud(&self.db, &self.settings, id).await
    }

    fn report(&self, update: DownloadUpdate) {
        send("attachment:download", update);
    }
}

fn send(event: &str, payload: impl Serialize + Clone) {
    let Some(app) = APP.get() else { return };
    if let Err(e) = app.emit(event, payload) {
        log::warn!("Could not send {} to the interface: {}", event, e);
    }
}

fn db<T>(result: rusqlite::Result<T>) -> Result<T, UiError> {
    result.map_err(|e| UiError::plain(e.to_string()))
}

fn engine() -> Result<&'static Arc<SyncEngine<Host>>, UiError> {
    ENGINE
        .get()
        .ok_or_else(|| "Cloud sync is not set up".into())
}

/// Begin syncing, if this account may. Called once the interface is listening, so it cannot
/// miss being told to reload.
#[tauri::command]
pub async fn cloud_sync_start(legacy_device_id: Option<String>) -> Result<(), UiError> {
    engine()?.start(legacy_device_id).await;
    Ok(())
}

/// The last status reported, for an interface that has just opened.
#[tauri::command]
pub async fn cloud_sync_status() -> Result<StatusUpdate, UiError> {
    Ok(engine()?.status())
}

/// Sync now, because the user asked for it.
#[tauri::command]
pub async fn cloud_sync_now() -> Result<bool, UiError> {
    Ok(engine()?.sync().await)
}

/// The account was linked or unlinked.
#[tauri::command]
pub async fn cloud_sync_authenticated() -> Result<(), UiError> {
    engine()?.authenticated().await;
    Ok(())
}

fn downloads() -> Result<&'static Arc<Downloads<Files>>, UiError> {
    DOWNLOADS
        .get()
        .ok_or_else(|| "Attachment downloads are not set up".into())
}

/// The downloads that are waiting, running or failed, for an interface that has just opened.
#[tauri::command]
pub async fn attachment_downloads() -> Result<Vec<DownloadUpdate>, UiError> {
    Ok(downloads()?.snapshot())
}

/// Fetch an attachment ahead of all others, because the user is waiting for it. Returns where
/// it is, at once if it is already here.
#[tauri::command]
pub async fn request_attachment(id: String) -> Result<String, UiError> {
    fetch_attachment(id).await
}

/// Download an attachment ahead of all others. Returns where it is.
pub async fn fetch_attachment(id: String) -> Result<String, UiError> {
    downloads()?.request(id).await
}
