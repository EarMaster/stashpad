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
use crate::models::{Attachment, Settings, StashItem};
use crate::stash_ops::{self, safe_component, NewStash, Place, StashChange};
use crate::state::{DbState, SettingsState};
use crate::uierror::UiError;
use crate::utils::{get_app_dir, run_blocking};
use rusqlite::params;
use rusqlite::OptionalExtension;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::State;

/// Where attachments are kept.
pub(crate) fn cache_dir() -> PathBuf {
    get_app_dir().join("cache")
}

/// Where a stash goes that has just been created, completed or opened again.
fn place(settings: &SettingsState, invert: bool) -> Place {
    Place::new(&settings.lock_settings().new_stash_position, invert)
}

/// Create a stash from what is in the editor. `invert_position` puts it at the end of the
/// queue that the settings do not name.
#[tauri::command]
pub async fn create_stash(
    state: State<'_, Arc<DbState>>,
    settings: State<'_, Arc<SettingsState>>,
    stash: NewStash,
    invert_position: bool,
) -> Result<StashItem, UiError> {
    let _sync = crate::sync_host::SyncAfter;
    let place = place(&settings, invert_position);
    stash_ops::create(&mut state.lock_db(), stash, place, &cache_dir())
}

/// Change a stash's text, the AI's version of it, or its attachments.
#[tauri::command]
pub async fn update_stash(
    state: State<'_, Arc<DbState>>,
    id: String,
    change: StashChange,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    let unused = stash_ops::update(&mut state.lock_db(), &id, &change, &cache_dir())?;
    if unused.is_empty() {
        return Ok(());
    }
    run_blocking(move || {
        stash_ops::delete_files(&cache_dir(), &unused);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_stash_completed(
    state: State<'_, Arc<DbState>>,
    settings: State<'_, Arc<SettingsState>>,
    id: String,
    completed: bool,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    let place = place(&settings, false);
    stash_ops::set_completed(&mut state.lock_db(), &id, completed, place)
}

/// File a stash under another context.
#[tauri::command]
pub async fn move_stash(
    state: State<'_, Arc<DbState>>,
    id: String,
    context_id: String,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    stash_ops::move_to(&mut state.lock_db(), &id, &context_id)
}

/// Copy a stash into a context, with files of its own. Files that are still in the cloud are
/// fetched first, so a copy is never missing any.
#[tauri::command]
pub async fn duplicate_stash(
    state: State<'_, Arc<DbState>>,
    settings: State<'_, Arc<SettingsState>>,
    id: String,
    context_id: String,
) -> Result<StashItem, UiError> {
    let _sync = crate::sync_host::SyncAfter;
    let mut source = stash_ops::copy_source(&state.lock_db(), &id, &context_id)?;
    for att in &mut source.attachments {
        if att.file_path.trim().is_empty() || !Path::new(&att.file_path).exists() {
            att.file_path = crate::sync_host::fetch_attachment(att.id.clone()).await?;
        }
    }

    let copy =
        run_blocking(move || stash_ops::copy_with_files(source, &context_id, &cache_dir())).await?;
    let copy_id = copy.id.clone();
    let place = place(&settings, false);
    let saved = stash_ops::insert(&mut state.lock_db(), copy, place);
    if saved.is_err() {
        stash_ops::remove_files(&cache_dir(), &[copy_id]);
    }
    saved
}

#[tauri::command]
pub async fn load_stashes(state: State<'_, Arc<DbState>>) -> Result<Vec<StashItem>, UiError> {
    // An error, not an empty list: that would look like a queue somebody has emptied.
    let stashes = state.lock_db().get_stashes();
    stashes.map_err(|e| format!("Could not load the stashes: {}", e).into())
}

pub fn get_stash_cache_path(id: &str, context_id: Option<&str>) -> PathBuf {
    cache_dir()
        .join(safe_component(context_id.unwrap_or("default")))
        .join(safe_component(id))
}

/// Delete stashes, and then what the cache holds for them. The files go last: if the deletion
/// cannot be saved, the stashes still have them.
async fn delete_with_files(state: &DbState, ids: Vec<String>) -> Result<(), UiError> {
    if ids.is_empty() {
        return Ok(());
    }
    state
        .lock_db()
        .delete_stashes(&ids)
        .map_err(|e| format!("Could not delete the stashes: {}", e))?;
    run_blocking(move || {
        stash_ops::remove_files(&cache_dir(), &ids);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn delete_stash(state: State<'_, Arc<DbState>>, id: String) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    delete_with_files(&state, vec![id]).await
}

/// Mark every open stash in a context as completed.
#[tauri::command]
pub async fn complete_open_stashes(
    state: State<'_, Arc<DbState>>,
    context_id: String,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    state
        .lock_db()
        .complete_open_stashes(&context_id)
        .map_err(|e| format!("Could not complete the stashes: {}", e))?;
    Ok(())
}

#[tauri::command]
pub async fn delete_completed_stashes(
    state: State<'_, Arc<DbState>>,
    context_id: Option<String>,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    let ids = all_completed(&state.lock_db(), context_id.as_deref())
        .map_err(|e| format!("Could not list the completed stashes: {}", e))?;
    delete_with_files(&state, ids).await
}

/// The completed stashes of a context, or of all of them.
fn all_completed(db: &DbManager, context_id: Option<&str>) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.conn.prepare(
        "SELECT id FROM stashes \
         WHERE completed = 1 AND deleted = 0 AND (?1 IS NULL OR context_id = ?1)",
    )?;
    let ids = stmt.query_map(params![context_id], |row| row.get(0))?;
    ids.collect()
}

/// Keeps auto-clear away from a completed stash that an open stash in the same context
/// still references.
///
/// Auto-clear's "clear" is a soft delete that syncs as a tombstone, and the cloud purges
/// tombstones for good 30 days later, so without this a working reference would quietly
/// turn into a dead one. It reaches one level only: the referrer must itself be open, so
/// a completed stash protects nothing, and a chain of old completed stashes cannot keep
/// each other alive. Once the open referrer is completed, its targets clear on the next
/// run.
///
/// References are `[label](stash:<id>)` links in the content (`src/lib/utils/stash-refs.ts`).
/// Matching `stash:<id>` anywhere, including inside code, errs towards keeping a stash.
const NOT_REFERENCED_BY_OPEN_STASH: &str = "AND NOT EXISTS (\
     SELECT 1 FROM stashes r \
     WHERE r.deleted = 0 AND r.completed = 0 AND r.id <> s.id \
     AND r.context_id = s.context_id \
     AND (instr(lower(r.content), 'stash:' || lower(s.id)) > 0 \
          OR instr(lower(COALESCE(r.enhanced_content, '')), 'stash:' || lower(s.id)) > 0))";

/// Completed, not-yet-deleted stashes that auto-clear may remove, optionally only those
/// completed before `cutoff` (an RFC3339 timestamp).
fn completed_stashes(db: &DbManager, cutoff: Option<&str>) -> Vec<String> {
    let list = || -> rusqlite::Result<Vec<String>> {
        let mut stmt = db.conn.prepare(&format!(
            "SELECT s.id FROM stashes s WHERE s.completed = 1 AND s.deleted = 0 \
             AND (?1 IS NULL OR s.completed_at < ?1) {}",
            NOT_REFERENCED_BY_OPEN_STASH
        ))?;
        let ids = stmt.query_map(params![cutoff], |row| row.get(0))?;
        ids.collect()
    };
    list().unwrap_or_else(|e| {
        log::error!("Cleanup: could not list completed stashes: {}", e);
        Vec::new()
    })
}

/// Delete the completed stashes whose time has come. Returns them, so the caller can remove
/// their files once it has let go of the database: on a slow disk every other command waited
/// for that.
fn clear_completed(db: &mut DbManager, settings: &Settings) -> Vec<String> {
    let stale = match settings.clear_completed_strategy.as_str() {
        "on-close" => completed_stashes(db, None),
        "after-n-days" => {
            let cutoff = crate::time::days_ago_iso(settings.clear_completed_days as i64);
            completed_stashes(db, Some(&cutoff))
        }
        _ => return Vec::new(),
    };
    if stale.is_empty() {
        return stale;
    }

    log::info!("Cleanup: clearing {} completed stash(es)", stale.len());
    if let Err(e) = db.delete_stashes(&stale) {
        log::error!("Cleanup: could not delete the stashes: {}", e);
        return Vec::new();
    }
    stale
}

/// Bring the stashes and their files in order, before anything shows them.
pub fn tidy_up_at_startup(db: &Arc<DbState>, settings: &Settings) {
    let cache = cache_dir();
    let mut gone = {
        let mut db = db.lock_db();
        if let Err(e) = db.adopt_cache(&cache) {
            log::error!("[Attachments] Could not check where the files are: {}", e);
        }
        clear_completed(&mut db, settings)
    };
    match db.lock_db().release_deleted_files() {
        Ok(ids) => gone.extend(ids),
        Err(e) => log::error!("Cleanup: could not look for left-over files: {}", e),
    }
    if !gone.is_empty() {
        tauri::async_runtime::spawn_blocking(move || stash_ops::remove_files(&cache, &gone));
    }
}

/// Store the order of the queue: `ids`, first to last.
#[tauri::command]
pub async fn save_stash_order(
    state: State<'_, Arc<DbState>>,
    ids: Vec<String>,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;
    log::debug!("Saving stash order ({} items)", ids.len());
    let saved = state.lock_db().update_stash_positions(&ids);
    saved.map_err(|e| format!("Could not save the order: {}", e).into())
}

#[tauri::command]
pub async fn trigger_auto_cleanup(
    state: State<'_, Arc<DbState>>,
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<u32, UiError> {
    // Copy the settings out before taking the database lock. Holding both at once was
    // the only place in the codebase that established the reverse ordering, and this
    // command fires every five minutes from the frontend, so it was a standing
    // deadlock risk against the commands that take settings then db.
    let settings = settings_state.lock_settings().clone();
    let removed = clear_completed(&mut state.lock_db(), &settings);
    let count = removed.len() as u32;
    // Only when something went: this runs every five minutes and usually finds nothing.
    if count > 0 {
        crate::sync_host::local_change();
        run_blocking(move || {
            stash_ops::remove_files(&cache_dir(), &removed);
            Ok(())
        })
        .await?;
    }
    Ok(count)
}

/// Metadata that travels alongside a raw asset upload.
///
/// Sent as one URI-encoded JSON header rather than as separate headers, because a
/// filename is arbitrary Unicode and HTTP header values are not.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetMeta {
    name: String,
    context_id: Option<String>,
    stash_id: String,
    syntax: Option<String>,
}

/// Header carrying the URI-encoded [`AssetMeta`] JSON.
const ASSET_META_HEADER: &str = "x-stashpad-asset";

/// Save an asset whose bytes arrive as a raw IPC body.
///
/// The bytes used to be sent as a JSON array of integers - the frontend did
/// `Array.from(new Uint8Array(buffer))`, so a pasted screenshot became a
/// multi-million-element JavaScript array that then had to be `JSON.stringify`d, all on
/// the webview's main thread. That is the "app freezes when I paste an image" path. A
/// raw body transfers the same bytes with no per-byte JavaScript work at all.
///
/// Like [`save_asset_from_path`] this only stores the file. It belongs to the stash once the
/// editor saves, through `create_stash` or `update_stash`: recorded straight away it was sent
/// with the next sync, and stayed on the other devices when the edit was discarded.
#[tauri::command]
pub async fn save_asset(request: tauri::ipc::Request<'_>) -> Result<Attachment, UiError> {
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err("Asset upload must send a raw body".into());
    };

    let raw_meta = request
        .headers()
        .get(ASSET_META_HEADER)
        .ok_or_else(|| format!("Missing `{}` header", ASSET_META_HEADER))?
        .to_str()
        .map_err(|_| "Asset metadata header is not valid text".to_string())?;

    let decoded = urlencoding::decode(raw_meta)
        .map_err(|e| format!("Could not decode asset metadata: {}", e))?;
    let meta: AssetMeta = serde_json::from_str(&decoded)
        .map_err(|e| format!("Could not parse asset metadata: {}", e))?;

    let data = data.clone();
    let size = data.len() as u64;
    store_asset(meta, size, move |path| fs::write(path, data)).await
}

/// Put a file into the cache, at `<context>/<stash>/<name>`. `write` fills in its content,
/// which is `size` bytes long.
async fn store_asset<W>(meta: AssetMeta, size: u64, write: W) -> Result<Attachment, UiError>
where
    W: FnOnce(&Path) -> std::io::Result<()> + Send + 'static,
{
    let AssetMeta {
        name,
        context_id,
        stash_id,
        syntax,
    } = meta;
    // The last part only, whatever the name claims to be.
    let file_name = Path::new(&name).file_name().map_or_else(
        || "unknown_file".to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    crate::net::check_attachment_size(&file_name, size)?;
    let folder = get_stash_cache_path(&stash_id, context_id.as_deref());

    // Blocking, and an attachment is a whole file: not for an async worker.
    run_blocking(move || {
        // Reserved before it is written, or two attachments called `image.png` on one stash
        // would share a file.
        let path = crate::utils::reserve_unique_path(&folder, &file_name)
            .map_err(|e| format!("Failed to create file: {}", e))?;
        if let Err(e) = write(&path) {
            // Do not leave the reservation behind as an empty file.
            let _ = fs::remove_file(&path);
            return Err(format!("Failed to write file: {}", e).into());
        }
        let file_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0) as i64;
        log::info!("Saved attachment {} ({} bytes)", path.display(), file_size);

        Ok(Attachment {
            id: uuid::Uuid::new_v4().to_string(),
            stash_id,
            mime_type: mime_guess::from_path(&path).first().map(|m| m.to_string()),
            file_path: path.to_string_lossy().into_owned(),
            // The name the user sees; only the path carries a suffix.
            file_name,
            file_size,
            syntax,
            created_at: crate::time::now_iso(),
        })
    })
    .await
}

/// Copy a file the user dropped or picked into the cache - see handover.rs.
async fn import_asset(
    path: &str,
    context_id: Option<String>,
    stash_id: String,
    syntax: Option<String>,
) -> Result<Attachment, UiError> {
    let source = crate::handover::check(path)?;
    if !source.exists() {
        return Err("File does not exist".into());
    }
    let size = fs::metadata(&source).map_err(|e| e.to_string())?.len();
    let meta = AssetMeta {
        name: source.to_string_lossy().into_owned(),
        context_id,
        stash_id,
        syntax,
    };
    store_asset(meta, size, move |path| fs::copy(&source, path).map(|_| ())).await
}

/// Add a dropped or picked file to what is in the editor.
#[tauri::command]
pub async fn save_asset_from_path(
    path: String,
    context_id: Option<String>,
    stash_id: String,
    syntax: Option<String>,
) -> Result<Attachment, UiError> {
    import_asset(&path, context_id, stash_id, syntax).await
}

/// Add a dropped or picked file to a stash in the queue.
#[tauri::command]
pub async fn attach_file(
    state: State<'_, Arc<DbState>>,
    stash_id: String,
    path: String,
) -> Result<Attachment, UiError> {
    let _sync = crate::sync_host::SyncAfter;
    let stash = stash_ops::live_stash(&state.lock_db(), &stash_id)?;
    let att = import_asset(&path, Some(stash.context_id), stash.id, None).await?;
    if let Err(e) = stash_ops::attach(&mut state.lock_db(), &att) {
        let _ = fs::remove_file(&att.file_path);
        return Err(e);
    }
    Ok(att)
}

/// Where an attachment's file is on this device. Empty if it is not here.
fn attachment_path(conn: &rusqlite::Connection, id: &str) -> rusqlite::Result<String> {
    let path = conn
        .query_row(
            "SELECT file_path FROM attachments WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(path.unwrap_or_default())
}

/// The attachments whose file is at this path.
fn attachments_at(conn: &rusqlite::Connection, path: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT id FROM attachments WHERE file_path = ?1")?;
    let ids = stmt.query_map(params![path], |row| row.get(0))?;
    ids.collect()
}

fn remove_rows(conn: &mut rusqlite::Connection, ids: &[String]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for id in ids {
        stash_ops::remove_attachment(&tx, id)?;
    }
    tx.commit()
}

/// Deletes an asset file from the cache directory, and the row that referenced it.
///
/// Only deletes files that are within the cache directory structure
/// to prevent deletion of files outside the app's control.
///
/// Keyed by attachment id, with the path along only so the containment check below has
/// something to test. It used to delete `WHERE file_path = ?1`, which was fine while a
/// path belonged to exactly one row - but two attachments of one name shared a path, so
/// removing either took out both rows and the single file underneath them. New saves
/// reserve a unique path, and this keeps the older shared ones honest.
#[tauri::command]
pub async fn delete_asset(
    state: State<'_, Arc<DbState>>,
    id: Option<String>,
    path: String,
) -> Result<(), UiError> {
    let _sync = crate::sync_host::SyncAfter;

    // The interface knows no path for an attachment whose file is still in the cloud, or has
    // come in since it loaded the stash. The database does; if it has none either, there is
    // only the row to remove.
    let path = match id.as_deref() {
        Some(id) if path.trim().is_empty() => {
            let mut db = state.lock_db();
            let stored = attachment_path(&db.conn, id).map_err(|e| e.to_string())?;
            if stored.trim().is_empty() {
                remove_rows(&mut db.conn, &[id.to_string()]).map_err(|e| e.to_string())?;
                return Ok(());
            }
            stored
        }
        _ => path,
    };
    log::info!("Deleting asset: {}", path);

    let file_path = std::path::Path::new(&path);

    // Security check: ensure the file is within our cache directory
    if !stash_ops::is_inside(&cache_dir(), file_path) {
        return Err("Cannot delete files outside cache directory".into());
    }

    let path_str = file_path.to_string_lossy().into_owned();

    let still_used = {
        let mut db = state.lock_db();
        // A file added in an edit that is not saved yet has no row, and then this removes
        // none.
        let ids = match id.filter(|id| !id.is_empty()) {
            Some(id) => vec![id],
            None => attachments_at(&db.conn, &path_str).map_err(|e| e.to_string())?,
        };
        remove_rows(&mut db.conn, &ids).map_err(|e| e.to_string())?;
        // Rows from before names were made unique can share a file.
        stash_ops::is_used(&db.conn, &path_str).map_err(|e| e.to_string())?
    };
    if still_used {
        log::info!("Kept {}: another attachment uses it", path);
        return Ok(());
    }

    if file_path.exists() {
        fs::remove_file(file_path).map_err(|e| format!("Failed to delete file: {}", e))?;
    }

    log::info!("Successfully deleted asset: {}", path);
    Ok(())
}

/// Reads a file and returns preview data based on its type.
/// - Images: Returns base64 encoded data
/// - Videos: Returns the file path (frontend converts to asset URL)
/// - Text files: Returns first 10KB of content
/// - Other: Returns unsupported type indicator
#[tauri::command]
pub async fn read_file_for_preview(
    path: String,
) -> Result<crate::models::FilePreviewData, UiError> {
    // On the blocking pool, not the async worker: this canonicalizes a path, reads a
    // whole file, and base64-encodes it into a String. A large screenshot is tens of
    // megabytes of allocation and encoding, and Tokio does not move a task that blocks
    // its worker - so doing it inline starved the pool every other command shares.
    match tauri::async_runtime::spawn_blocking(move || read_file_for_preview_blocking(path)).await {
        Ok(result) => result,
        Err(e) => Err(format!("Preview task failed: {}", e).into()),
    }
}

fn read_file_for_preview_blocking(path: String) -> Result<crate::models::FilePreviewData, UiError> {
    let file_path = std::path::Path::new(&path);

    // Security: validate that the path is within the cache directory
    // to prevent arbitrary file reads via IPC
    let cache_dir = get_app_dir().join("cache");
    let canonical_path = file_path
        .canonicalize()
        .map_err(|_| "File does not exist")?;
    let canonical_cache = cache_dir.canonicalize().unwrap_or(cache_dir);
    if !canonical_path.starts_with(&canonical_cache) {
        return Err("Access denied: file outside cache directory".into());
    }

    if !file_path.exists() {
        return Err("File does not exist".into());
    }

    build_file_preview(file_path)
}

/// The most of a text file a preview shows, and the largest image it does.
const MAX_PREVIEW_TEXT_BYTES: u64 = 10 * 1024;
const MAX_PREVIEW_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

/// The start of a file, without reading the rest: a preview is of any file in a project folder,
/// and those can be gigabytes.
fn read_up_to(path: &std::path::Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut data = Vec::new();
    fs::File::open(path)?.take(limit).read_to_end(&mut data)?;
    Ok(data)
}

/// The preview of a file the caller has already decided may be read.
///
/// Shared by attachments, which are gated to the cache directory above, and by `@path`
/// references, which project_folders.rs gates to the context's linked folder. Each caller
/// owns its own access check; this only decides what kind of file it is and how much of it
/// to hand over.
pub(crate) fn build_file_preview(
    file_path: &std::path::Path,
) -> Result<crate::models::FilePreviewData, UiError> {
    let metadata = std::fs::metadata(file_path).map_err(|e| e.to_string())?;
    let file_size = metadata.len();

    let file_name = file_path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("unknown"))
        .to_string_lossy()
        .into_owned();

    let extension = file_path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    // Determine file type based on extension
    let (file_type, mime_type) = match extension.as_str() {
        // Image types
        "png" => ("image", "image/png"),
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "gif" => ("image", "image/gif"),
        "webp" => ("image", "image/webp"),
        "svg" => ("image", "image/svg+xml"),
        "bmp" => ("image", "image/bmp"),
        "ico" => ("image", "image/x-icon"),

        // Video types
        "mp4" => ("video", "video/mp4"),
        "webm" => ("video", "video/webm"),
        "ogg" | "ogv" => ("video", "video/ogg"),
        "mov" => ("video", "video/quicktime"),
        "avi" => ("video", "video/x-msvideo"),
        "mkv" => ("video", "video/x-matroska"),

        // Text and code types
        "txt" | "md" | "markdown" => ("text", "text/plain"),
        "json" => ("text", "application/json"),
        "xml" => ("text", "application/xml"),
        "html" | "htm" => ("text", "text/html"),
        "css" => ("text", "text/css"),
        "js" | "mjs" => ("text", "application/javascript"),
        "ts" | "tsx" => ("text", "text/typescript"),
        "jsx" => ("text", "text/jsx"),
        "py" => ("text", "text/x-python"),
        "rs" => ("text", "text/x-rust"),
        "go" => ("text", "text/x-go"),
        "java" => ("text", "text/x-java"),
        "c" | "h" => ("text", "text/x-c"),
        "cpp" | "hpp" | "cc" => ("text", "text/x-c++"),
        "cs" => ("text", "text/x-csharp"),
        "rb" => ("text", "text/x-ruby"),
        "php" => ("text", "text/x-php"),
        "sh" | "bash" | "zsh" => ("text", "text/x-shellscript"),
        "ps1" => ("text", "text/x-powershell"),
        "yaml" | "yml" => ("text", "text/yaml"),
        "toml" => ("text", "text/toml"),
        "ini" | "cfg" | "conf" => ("text", "text/plain"),
        "log" => ("text", "text/plain"),
        "sql" => ("text", "text/x-sql"),
        "svelte" => ("text", "text/x-svelte"),
        "vue" => ("text", "text/x-vue"),

        _ => ("unsupported", "application/octet-stream"),
    };

    // An image goes to the interface whole, as text. A huge one is named instead of shown.
    let file_type = if file_type == "image" && file_size > MAX_PREVIEW_IMAGE_BYTES {
        "unsupported"
    } else {
        file_type
    };

    let content = match file_type {
        "image" => {
            use base64::{engine::general_purpose, Engine as _};
            let data = read_up_to(file_path, MAX_PREVIEW_IMAGE_BYTES)
                .map_err(|e| format!("Failed to read image: {}", e))?;
            let b64 = general_purpose::STANDARD.encode(&data);
            format!("data:{};base64,{}", mime_type, b64)
        }
        "video" => {
            // For videos, return the file path - frontend will convert to asset URL
            file_path.to_string_lossy().into_owned()
        }
        "text" => {
            let data = read_up_to(file_path, MAX_PREVIEW_TEXT_BYTES)
                .map_err(|e| format!("Failed to read file: {}", e))?;
            String::from_utf8_lossy(&data).into_owned()
        }
        _ => String::new(),
    };

    Ok(crate::models::FilePreviewData {
        file_type: file_type.into(),
        content,
        file_name,
        mime_type: mime_type.into(),
        file_size,
    })
}

#[cfg(test)]
mod reference_cleanup_tests {
    use super::*;
    use rusqlite::Connection;

    const A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const B: &str = "bbbbbbbb-0000-4000-8000-000000000002";
    const C: &str = "cccccccc-0000-4000-8000-000000000003";

    fn db() -> DbManager {
        let db = DbManager {
            conn: Connection::open_in_memory().unwrap(),
        };
        db.init_tables().unwrap();
        db
    }

    fn insert(db: &DbManager, id: &str, content: &str, completed: bool) {
        db.conn
            .execute(
                "INSERT INTO stashes (id, context_id, content, files, created_at, completed, completed_at) \
                 VALUES (?1, 'default', ?2, '[]', '2026-01-01T00:00:00Z', ?3, ?4)",
                params![
                    id,
                    content,
                    completed,
                    completed.then_some("2026-01-02T00:00:00Z")
                ],
            )
            .unwrap();
    }

    fn clearable(db: &DbManager) -> Vec<String> {
        let mut ids: Vec<String> = completed_stashes(db, Some("2026-06-01T00:00:00Z"));
        ids.sort();
        ids
    }

    #[test]
    fn an_open_referrer_keeps_a_completed_stash() {
        let db = db();
        insert(&db, A, &format!("see [b](stash:{B})"), false);
        insert(&db, B, "done", true);
        assert!(clearable(&db).is_empty());
    }

    #[test]
    fn a_completed_referrer_keeps_nothing() {
        let db = db();
        insert(&db, A, &format!("see [b](stash:{B})"), true);
        insert(&db, B, "done", true);
        assert_eq!(clearable(&db), vec![A.to_string(), B.to_string()]);
    }

    #[test]
    fn protection_reaches_one_level_only() {
        // A (open) -> B (completed) -> C (completed): B is kept for A, and C, referenced
        // only by the completed B, clears on schedule.
        let db = db();
        insert(&db, A, &format!("[b](stash:{B})"), false);
        insert(&db, B, &format!("[c](stash:{C})"), true);
        insert(&db, C, "old", true);
        assert_eq!(clearable(&db), vec![C.to_string()]);
    }

    #[test]
    fn a_deleted_referrer_or_another_context_keeps_nothing() {
        let db = db();
        insert(&db, A, &format!("[b](stash:{B})"), false);
        insert(&db, B, "done", true);
        db.conn
            .execute("UPDATE stashes SET deleted = 1 WHERE id = ?1", params![A])
            .unwrap();
        assert_eq!(clearable(&db), vec![B.to_string()]);

        db.conn
            .execute(
                "UPDATE stashes SET deleted = 0, context_id = 'other' WHERE id = ?1",
                params![A],
            )
            .unwrap();
        assert_eq!(clearable(&db), vec![B.to_string()]);
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn a_preview_reads_no_more_than_it_shows() {
        let folder = tempfile::tempdir().unwrap();
        let text = folder.path().join("dump.sql");
        fs::write(&text, "a".repeat(50_000)).unwrap();
        let preview = build_file_preview(&text).unwrap();
        assert_eq!(preview.content.len() as u64, MAX_PREVIEW_TEXT_BYTES);
        assert_eq!(preview.file_size, 50_000);

        let image = folder.path().join("scan.png");
        let file = fs::File::create(&image).unwrap();
        file.set_len(MAX_PREVIEW_IMAGE_BYTES + 1).unwrap();
        let preview = build_file_preview(&image).unwrap();
        assert_eq!(preview.file_type, "unsupported");
        assert_eq!(preview.content, "");
        file.set_len(3).unwrap();
        assert_eq!(build_file_preview(&image).unwrap().file_type, "image");
    }
}
