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

use crate::db::{DbManager, WriteOrigin};
use crate::models::{Context, ContextRule};
use crate::state::DbState;
use crate::uierror::UiError;
use crate::utils::run_blocking;
use rusqlite::params;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn get_contexts(state: State<'_, Arc<DbState>>) -> Result<Vec<Context>, UiError> {
    // A read failure still resolves to an empty list rather than rejecting: the callers
    // treat "no contexts" as a valid state, and surfacing an error here would break the
    // startup path. The Result is required because async commands that borrow State
    // must return one.
    Ok(match state.lock_db().get_contexts() {
        Ok(contexts) => contexts,
        Err(e) => {
            log::error!("Failed to get contexts: {}", e);
            vec![]
        }
    })
}

/// Create a context. It counts as used, so that it comes first in the switcher.
#[tauri::command]
pub async fn create_context(
    state: State<'_, Arc<DbState>>,
    name: String,
) -> Result<Context, UiError> {
    let _sync = crate::sync_host::SyncAfter;
    create(&mut state.lock_db(), name)
}

/// Change a context's name, description and rules.
#[tauri::command]
pub async fn update_context(
    state: State<'_, Arc<DbState>>,
    id: String,
    change: ContextChange,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    update(&mut state.lock_db(), &id, change)
}

/// Note that a context has just been switched to. Returns when, for the interface to show.
#[tauri::command]
pub async fn mark_context_used(
    state: State<'_, Arc<DbState>>,
    id: String,
) -> Result<String, UiError> {
    let _sync = crate::sync_host::SyncAfter;
    mark_used(&state.lock_db(), &id)
}

/// Delete a context and every stash filed under it - the same rule the cloud applies, so
/// the result is the same whichever side the deletion starts on.
#[tauri::command]
pub async fn delete_context(state: State<'_, Arc<DbState>>, id: String) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    log::info!("Deleting context: {}", id);
    let deleted = state.lock_db().delete_context(&id).map_err(failed)?;
    run_blocking(move || {
        crate::stash_ops::remove_files(&crate::stashes::cache_dir(), &deleted);
        Ok(())
    })
    .await
}

/// What can be edited about a context.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextChange {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub rules: Vec<ContextRule>,
}

fn failed(e: rusqlite::Error) -> UiError {
    UiError::plain(format!("Could not save the context: {}", e))
}

fn context_gone() -> UiError {
    UiError::new("stash.context_gone", "This context no longer exists")
}

fn create(db: &mut DbManager, name: String) -> Result<Context, UiError> {
    let context = Context {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        description: None,
        rules: Vec::new(),
        last_used: Some(crate::time::now_iso()),
        updated_at: None,
        deleted: false,
    };
    db.save_context(&context, WriteOrigin::LocalEdit)
        .map_err(failed)?;
    Ok(context)
}

fn update(db: &mut DbManager, id: &str, change: ContextChange) -> Result<(), UiError> {
    let saved = db
        .get_contexts()
        .map_err(failed)?
        .into_iter()
        .find(|context| context.id == id)
        .ok_or_else(context_gone)?;
    let changed = Context {
        name: change.name,
        description: change.description,
        rules: change.rules,
        ..saved.clone()
    };
    // The interface saves whenever a field loses the focus. Writing that down as a change
    // would make this version win over a real one from another device.
    if changed.name == saved.name
        && changed.description == saved.description
        && changed.rules == saved.rules
    {
        return Ok(());
    }
    db.save_context(&changed, WriteOrigin::LocalEdit)
        .map_err(failed)
}

fn mark_used(db: &DbManager, id: &str) -> Result<String, UiError> {
    let now = crate::time::now_iso();
    let changed = db
        .conn
        .execute(
            "UPDATE contexts SET last_used = ?2, updated_at = ?3, pending_sync = 1 \
             WHERE id = ?1 AND COALESCE(deleted, 0) = 0",
            params![id, now, crate::time::now_ts()],
        )
        .map_err(failed)?;
    if changed == 0 {
        return Err(context_gone());
    }
    Ok(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn db() -> DbManager {
        let db = DbManager {
            conn: Connection::open_in_memory().unwrap(),
        };
        db.init_tables().unwrap();
        db
    }

    fn change(name: &str) -> ContextChange {
        ContextChange {
            name: name.into(),
            description: Some("about".into()),
            rules: vec![],
        }
    }

    fn read(db: &DbManager, id: &str) -> Context {
        let contexts = db.get_contexts().unwrap();
        contexts.into_iter().find(|c| c.id == id).unwrap()
    }

    fn synced(db: &DbManager) {
        db.conn
            .execute("UPDATE contexts SET pending_sync = 0", [])
            .unwrap();
    }

    fn pending(db: &DbManager, id: &str) -> bool {
        db.conn
            .query_row(
                "SELECT pending_sync FROM contexts WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn an_edit_keeps_when_it_was_last_used() {
        let mut db = db();
        let made = create(&mut db, "Work".into()).unwrap();
        update(&mut db, &made.id, change("Play")).unwrap();
        let saved = read(&db, &made.id);
        assert_eq!(saved.name, "Play");
        assert_eq!(saved.description.as_deref(), Some("about"));
        assert_eq!(saved.last_used, made.last_used);
    }

    #[test]
    fn using_it_changes_nothing_else() {
        let mut db = db();
        let made = create(&mut db, "Work".into()).unwrap();
        update(&mut db, &made.id, change("Play")).unwrap();
        synced(&db);
        let when = mark_used(&db, &made.id).unwrap();
        let saved = read(&db, &made.id);
        assert_eq!(saved.name, "Play");
        assert_eq!(saved.last_used, Some(when));
        assert!(pending(&db, &made.id));
    }

    #[test]
    fn saving_it_unchanged_sends_nothing() {
        let mut db = db();
        let made = create(&mut db, "Work".into()).unwrap();
        update(&mut db, &made.id, change("Play")).unwrap();
        synced(&db);
        update(&mut db, &made.id, change("Play")).unwrap();
        assert!(!pending(&db, &made.id));
    }

    #[test]
    fn a_deleted_context_stays_deleted() {
        let mut db = db();
        let made = create(&mut db, "Work".into()).unwrap();
        db.delete_context(&made.id).unwrap();
        for err in [
            update(&mut db, &made.id, change("Play")).unwrap_err(),
            mark_used(&db, &made.id).unwrap_err(),
        ] {
            assert_eq!(err.code, "stash.context_gone");
        }
        assert!(db.get_contexts().unwrap().iter().all(|c| c.id != made.id));
    }
}
