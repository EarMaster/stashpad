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

//! What a user can do to a stash: create it, change it, complete it, move it, copy it.
//!
//! Each of these changes the row in the database, and only the columns it is about. The
//! interface used to send a whole stash back for every one of them, as it last knew it, so
//! ticking one off also wrote back a text that had changed on another device since.
//!
//! No Tauri here. The commands are in `stashes.rs`.

use std::fs;
use std::path::{Component, Path, PathBuf};

use rusqlite::{named_params, params, Connection, OptionalExtension};
use serde::Deserialize;
use uuid::Uuid;

use crate::db::{next_position_at_end, DbManager, WriteOrigin, NEXT_VERSION};
use crate::models::{Attachment, StashItem};
use crate::time::{now_iso, now_ts};
use crate::uierror::UiError;

/// Which end of the queue a stash goes to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Top,
    Bottom,
}

impl Place {
    /// `setting` is the user's "new stash position"; `invert` is Shift, which picks the other.
    pub fn new(setting: &str, invert: bool) -> Self {
        if (setting == "bottom") == invert {
            Self::Top
        } else {
            Self::Bottom
        }
    }

    fn position(self, conn: &Connection) -> rusqlite::Result<f64> {
        match self {
            Self::Bottom => next_position_at_end(conn),
            Self::Top => {
                let first: Option<f64> = conn.query_row(
                    "SELECT MIN(position) FROM stashes WHERE deleted = 0",
                    [],
                    |row| row.get(0),
                )?;
                Ok(first.unwrap_or(0.0) - 1.0)
            }
        }
    }
}

/// A stash as the editor hands it over.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewStash {
    /// Chosen by the editor, because files go into the stash's folder before it exists.
    pub id: String,
    pub context_id: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// What an edit changes. What is absent stays as it is.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct StashChange {
    pub content: Option<String>,
    /// Empty removes the AI's version.
    pub enhanced_content: Option<String>,
    pub removed_attachments: Vec<String>,
    /// Files added in the edit. They are in the cache already, and become part of the stash
    /// only here, together with the rest of the edit.
    pub added_attachments: Vec<Attachment>,
}

fn failed(e: rusqlite::Error) -> UiError {
    UiError::plain(format!("Could not save the change: {}", e))
}

fn stash_gone() -> UiError {
    UiError::new("stash.gone", "This stash no longer exists")
}

/// Fails unless `id` is a context a stash can be filed under.
fn check_context(conn: &Connection, id: &str) -> Result<(), UiError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM contexts WHERE id = ?1 AND COALESCE(deleted, 0) = 0",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(failed)?;
    found
        .map(|_| ())
        .ok_or_else(|| UiError::new("stash.context_gone", "This context no longer exists"))
}

/// A stash that is there and not deleted.
pub fn live_stash(db: &DbManager, id: &str) -> Result<StashItem, UiError> {
    db.get_stash(id)
        .map_err(failed)?
        .filter(|stash| !stash.deleted)
        .ok_or_else(stash_gone)
}

/// Whether `path` is inside `dir`. By its components, so a file that is gone can be checked
/// too - and anything with a `..` in it is not.
pub fn is_inside(dir: &Path, path: &Path) -> bool {
    path.starts_with(dir) && !path.components().any(|c| c == Component::ParentDir)
}

/// Fails unless these files from the editor can be recorded for this stash.
fn check_new_files(
    conn: &Connection,
    attachments: &[Attachment],
    stash_id: &str,
    cache: &Path,
) -> Result<(), UiError> {
    for att in attachments {
        // Whatever path is recorded gets uploaded, so it has to be one of our own files.
        let path = Path::new(&att.file_path);
        if !crate::ids::is_record_id(&att.id) || !is_inside(cache, path) {
            return Err(format!("{} is not an attachment of this stash", att.file_name).into());
        }
        let owner: Option<String> = conn
            .query_row(
                "SELECT stash_id FROM attachments WHERE id = ?1",
                params![att.id],
                |row| row.get(0),
            )
            .optional()
            .map_err(failed)?;
        if owner.is_some_and(|id| id != stash_id) {
            return Err(format!("{} belongs to another stash", att.file_name).into());
        }
    }
    Ok(())
}

/// Create a stash from what is in the editor. `cache` is where its files have to be.
pub fn create(
    db: &mut DbManager,
    new: NewStash,
    place: Place,
    cache: &Path,
) -> Result<StashItem, UiError> {
    if !crate::ids::is_record_id(&new.id) {
        return Err("A new stash needs a valid id".into());
    }
    if db.get_stash(&new.id).map_err(failed)?.is_some() {
        return Err("This stash was already saved".into());
    }
    check_context(&db.conn, &new.context_id)?;

    check_new_files(&db.conn, &new.attachments, &new.id, cache)?;

    insert(
        db,
        StashItem {
            id: new.id,
            context_id: new.context_id,
            content: new.content,
            enhanced_content: None,
            files: Vec::new(),
            attachments: new.attachments,
            created_at: now_iso(),
            completed: false,
            completed_at: None,
            updated_at: None,
            deleted: false,
        },
        place,
    )
}

/// Write a stash this device has never had.
pub fn insert(db: &mut DbManager, stash: StashItem, place: Place) -> Result<StashItem, UiError> {
    check_context(&db.conn, &stash.context_id)?;
    let position = place.position(&db.conn).map_err(failed)?;
    db.save_stash(&stash, Some(position), WriteOrigin::LocalEdit)
        .map_err(failed)?;
    live_stash(db, &stash.id)
}

/// Change a stash. Returns the files that nothing refers to any more, for the caller to delete.
///
/// A new text drops the AI's version, which was made from the old one. The card shows that
/// version and copies it, so the edit would not have been seen.
/// `cache` is where added files have to be.
pub fn update(
    db: &mut DbManager,
    id: &str,
    change: &StashChange,
    cache: &Path,
) -> Result<Vec<PathBuf>, UiError> {
    let tx = db.conn.transaction().map_err(failed)?;
    check_new_files(&tx, &change.added_attachments, id, cache)?;
    let changed = tx
        .execute(
            &format!(
                "UPDATE stashes SET content = COALESCE(:content, content), \
                 enhanced_content = CASE \
                     WHEN :enhanced IS NULL AND :content <> content THEN NULL \
                     ELSE COALESCE(:enhanced, enhanced_content) END, \
                 updated_at = {}, pending_sync = 1 WHERE id = :id AND deleted = 0",
                NEXT_VERSION
            ),
            named_params! {
                ":id": id,
                ":content": change.content,
                ":enhanced": change.enhanced_content,
                ":now": now_ts(),
            },
        )
        .map_err(failed)?;
    if changed == 0 {
        return Err(stash_gone());
    }

    for att in &change.added_attachments {
        let att = Attachment {
            stash_id: id.to_string(),
            ..att.clone()
        };
        insert_attachment(&tx, &att).map_err(failed)?;
    }

    let mut paths: Vec<String> = Vec::new();
    for attachment in &change.removed_attachments {
        let path: Option<String> = tx
            .query_row(
                "SELECT file_path FROM attachments WHERE id = ?1 AND stash_id = ?2",
                params![attachment, id],
                |row| row.get(0),
            )
            .optional()
            .map_err(failed)?;
        let Some(path) = path else { continue };
        remove_attachment(&tx, attachment).map_err(failed)?;
        paths.push(path);
    }

    let unused = unused_files(&tx, paths).map_err(failed)?;
    tx.commit().map_err(failed)?;
    Ok(unused)
}

/// Which of the files of removed attachments can go. Rows from before names were made unique
/// can share one.
pub fn unused_files(conn: &Connection, paths: Vec<String>) -> rusqlite::Result<Vec<PathBuf>> {
    let mut unused = Vec::new();
    for path in paths {
        if !path.trim().is_empty() && !is_used(conn, &path)? {
            unused.push(PathBuf::from(path));
        }
    }
    Ok(unused)
}

/// Take an attachment out of its stash, and have the next sync say so.
///
/// Run this in a transaction. Does nothing for an attachment that has no row yet.
pub fn remove_attachment(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO removed_attachments (id, stash_id) \
         SELECT id, stash_id FROM attachments WHERE id = ?1",
        params![id],
    )?;
    // The stash itself has to be sent, because that is what carries its attachments.
    conn.execute(
        &format!(
            "UPDATE stashes SET updated_at = {}, pending_sync = 1 \
             WHERE id = (SELECT stash_id FROM attachments WHERE id = :id)",
            NEXT_VERSION
        ),
        named_params! { ":id": id, ":now": now_ts() },
    )?;
    conn.execute("DELETE FROM attachments WHERE id = ?1", params![id])?;
    Ok(())
}

/// Whether this attachment was taken out here and the server has not heard of it yet.
pub fn was_removed(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM removed_attachments WHERE id = ?1)",
        params![id],
        |row| row.get(0),
    )
}

/// Whether an attachment still refers to this file.
pub fn is_used(conn: &Connection, path: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM attachments WHERE file_path = ?1)",
        params![path],
        |row| row.get(0),
    )
}

/// Add a file that is already in the cache to a stash.
pub fn attach(db: &mut DbManager, att: &Attachment) -> Result<(), UiError> {
    let tx = db.conn.transaction().map_err(failed)?;
    // The stash itself has to be sent, because that is what carries its attachments.
    let changed = tx
        .execute(
            &format!(
                "UPDATE stashes SET updated_at = {}, pending_sync = 1 \
                 WHERE id = :id AND deleted = 0",
                NEXT_VERSION
            ),
            named_params! { ":id": att.stash_id, ":now": now_ts() },
        )
        .map_err(failed)?;
    if changed == 0 {
        return Err(stash_gone());
    }
    insert_attachment(&tx, att).map_err(failed)?;
    tx.commit().map_err(failed)
}

pub fn insert_attachment(conn: &Connection, att: &Attachment) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO attachments (id, stash_id, file_path, file_name, file_size, mime_type, \
         syntax, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            att.id,
            att.stash_id,
            att.file_path,
            att.file_name,
            att.file_size,
            att.mime_type,
            att.syntax,
            att.created_at
        ],
    )
}

/// Complete a stash or open it again. Either way it goes to `place` in the list it joins.
pub fn set_completed(
    db: &mut DbManager,
    id: &str,
    completed: bool,
    place: Place,
) -> Result<(), UiError> {
    let was: bool = db
        .conn
        .query_row(
            "SELECT completed FROM stashes WHERE id = ?1 AND deleted = 0",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(failed)?
        .ok_or_else(stash_gone)?;
    if was == completed {
        return Ok(());
    }

    let position = place.position(&db.conn).map_err(failed)?;
    db.conn
        .execute(
            &format!(
                "UPDATE stashes SET completed = :completed, completed_at = :at, \
                 updated_at = {}, pending_sync = 1, position = :position, \
                 position_updated_at = MAX(:now, COALESCE(position_updated_at, 0) + 1), \
                 pending_position = 1 WHERE id = :id",
                NEXT_VERSION
            ),
            named_params! {
                ":id": id,
                ":completed": completed,
                ":at": completed.then(now_iso),
                ":now": now_ts(),
                ":position": position,
            },
        )
        .map_err(failed)?;
    Ok(())
}

/// File a stash under another context. Its files stay where they are: every attachment
/// records its own path, and deleting a stash looks for them in every context.
pub fn move_to(db: &mut DbManager, id: &str, context_id: &str) -> Result<(), UiError> {
    check_context(&db.conn, context_id)?;
    if live_stash(db, id)?.context_id == context_id {
        return Ok(());
    }
    db.conn
        .execute(
            &format!(
                "UPDATE stashes SET context_id = :context, updated_at = {}, pending_sync = 1 \
                 WHERE id = :id",
                NEXT_VERSION
            ),
            named_params! { ":id": id, ":context": context_id, ":now": now_ts() },
        )
        .map_err(failed)?;
    Ok(())
}

/// The stash to copy, once it is clear that it can go to `context_id`.
pub fn copy_source(db: &DbManager, id: &str, context_id: &str) -> Result<StashItem, UiError> {
    check_context(&db.conn, context_id)?;
    live_stash(db, id)
}

/// Turn `source` into a new stash for a context, with files of its own. All of its files have
/// to be on this device. Touches the disk only, so nothing else waits for a large file.
pub fn copy_with_files(
    source: StashItem,
    context_id: &str,
    cache: &Path,
) -> Result<StashItem, UiError> {
    let id = Uuid::new_v4().to_string();
    let folder = cache.join(safe_component(context_id)).join(&id);
    // A recorded path outside the cache is not one of ours. Copied, its content would become an
    // attachment and be uploaded, whatever file it is.
    let foreign = |att: &&Attachment| !is_inside(cache, Path::new(&att.file_path));
    if let Some(att) = source.attachments.iter().find(foreign) {
        return Err(format!("{} is not in the attachment cache", att.file_name).into());
    }
    let attachments = copy_files(&source.attachments, &id, &folder).inspect_err(|_| {
        // The folder is this copy's alone.
        let _ = fs::remove_dir_all(&folder);
    })?;
    Ok(StashItem {
        id,
        context_id: context_id.to_string(),
        created_at: now_iso(),
        attachments,
        ..source
    })
}

fn copy_files(
    attachments: &[Attachment],
    stash_id: &str,
    folder: &Path,
) -> Result<Vec<Attachment>, UiError> {
    attachments
        .iter()
        .map(|att| {
            let could_not = |e: std::io::Error| {
                UiError::plain(format!("Could not copy {}: {}", att.file_name, e))
            };
            let path =
                crate::utils::reserve_unique_path(folder, &att.file_name).map_err(could_not)?;
            let size = fs::copy(&att.file_path, &path).map_err(could_not)?;
            Ok(Attachment {
                id: Uuid::new_v4().to_string(),
                stash_id: stash_id.to_string(),
                file_path: path.to_string_lossy().into_owned(),
                file_size: size as i64,
                created_at: now_iso(),
                ..att.clone()
            })
        })
        .collect()
}

/// Make an id safe to use as the name of a folder.
pub fn safe_component(value: &str) -> String {
    value.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '.'], "_")
}

/// Remove files that no attachment refers to any more, as far as they are in `cache`.
pub fn delete_files(cache: &Path, files: &[PathBuf]) {
    for path in files.iter().filter(|path| is_inside(cache, path)) {
        if let Err(e) = fs::remove_file(path) {
            log::warn!("Could not remove {}: {}", path.display(), e);
        }
    }
}

/// Remove what `cache` holds for these stashes. Looks in every context: a stash that was moved
/// keeps its files in the folder of the one it came from.
pub fn remove_files(cache: &Path, stash_ids: &[String]) {
    if stash_ids.is_empty() {
        return;
    }
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    for context in entries.flatten().map(|entry| entry.path()) {
        // An empty id would name the context's own folder.
        for id in stash_ids.iter().filter(|id| !id.is_empty()) {
            let folder = context.join(safe_component(id));
            if !folder.is_dir() {
                continue;
            }
            if let Err(e) = fs::remove_dir_all(&folder) {
                log::warn!("Could not remove {}: {}", folder.display(), e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Context;

    const WORK: &str = "00000000-0000-4000-8000-0000000000c1";
    const NOTE: &str = "00000000-0000-4000-8000-000000000001";
    const OTHER: &str = "00000000-0000-4000-8000-000000000002";
    const FILE: &str = "00000000-0000-4000-8000-0000000000f1";

    fn setup() -> (DbManager, tempfile::TempDir) {
        let mut db = DbManager {
            conn: Connection::open_in_memory().unwrap(),
        };
        db.init_tables().unwrap();
        // Without the notes a new installation starts with.
        db.conn.execute("DELETE FROM stashes", []).unwrap();
        let work = Context {
            id: WORK.into(),
            name: "Work".into(),
            description: None,
            rules: vec![],
            last_used: None,
            updated_at: None,
            deleted: false,
        };
        db.save_context(&work, WriteOrigin::LocalEdit).unwrap();
        (db, tempfile::tempdir().unwrap())
    }

    fn note(id: &str) -> NewStash {
        NewStash {
            id: id.into(),
            context_id: "default".into(),
            content: "text".into(),
            attachments: vec![],
        }
    }

    /// An attachment of `stash`, with its file on the disk.
    fn file(cache: &Path, stash: &str) -> Attachment {
        let folder = cache.join("default").join(stash);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("shot.png");
        fs::write(&path, b"image").unwrap();
        Attachment {
            id: FILE.into(),
            stash_id: stash.into(),
            file_path: path.to_string_lossy().into_owned(),
            file_name: "shot.png".into(),
            file_size: 5,
            mime_type: Some("image/png".into()),
            syntax: None,
            created_at: now_iso(),
        }
    }

    fn with_file(db: &mut DbManager, cache: &Path) -> StashItem {
        let new = NewStash {
            attachments: vec![file(cache, NOTE)],
            ..note(NOTE)
        };
        create(db, new, Place::Top, cache).unwrap()
    }

    fn duplicate(db: &mut DbManager, cache: &Path) -> Result<StashItem, UiError> {
        let source = copy_source(db, NOTE, WORK)?;
        insert(db, copy_with_files(source, WORK, cache)?, Place::Top)
    }

    /// Everything that is waiting to be sent goes out and is confirmed.
    fn all_synced(db: &DbManager) {
        db.conn
            .execute(
                "UPDATE stashes SET pending_sync = 0, pending_position = 0, updated_at = 1",
                [],
            )
            .unwrap();
    }

    fn pending(db: &DbManager, id: &str) -> (bool, bool) {
        db.conn
            .query_row(
                "SELECT pending_sync, pending_position FROM stashes WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    fn order(db: &DbManager) -> Vec<String> {
        let stashes = db.get_stashes().unwrap();
        stashes.into_iter().map(|s| s.id).collect()
    }

    #[test]
    fn shift_picks_the_other_end() {
        assert_eq!(Place::new("top", false), Place::Top);
        assert_eq!(Place::new("top", true), Place::Bottom);
        assert_eq!(Place::new("bottom", false), Place::Bottom);
        assert_eq!(Place::new("bottom", true), Place::Top);
    }

    #[test]
    fn a_new_stash_goes_where_it_was_put_and_is_sent() {
        let (mut db, cache) = setup();
        let made = create(&mut db, note(NOTE), Place::Top, cache.path()).unwrap();
        assert!(!made.created_at.is_empty());
        create(&mut db, note(OTHER), Place::Top, cache.path()).unwrap();
        assert_eq!(order(&db), [OTHER, NOTE]);
        assert_eq!(pending(&db, NOTE), (true, true));
    }

    #[test]
    fn creating_never_replaces_a_stash() {
        let (mut db, cache) = setup();
        create(&mut db, note(NOTE), Place::Top, cache.path()).unwrap();
        let again = NewStash {
            content: "other".into(),
            ..note(NOTE)
        };
        assert!(create(&mut db, again, Place::Top, cache.path()).is_err());
        assert_eq!(live_stash(&db, NOTE).unwrap().content, "text");
    }

    #[test]
    fn a_stash_is_refused_for_a_context_that_is_gone() {
        let (mut db, cache) = setup();
        db.delete_context(WORK).unwrap();
        let new = NewStash {
            context_id: WORK.into(),
            ..note(NOTE)
        };
        let err = create(&mut db, new, Place::Top, cache.path()).unwrap_err();
        assert_eq!(err.code, "stash.context_gone");
    }

    #[test]
    fn only_files_from_the_cache_can_be_attached() {
        let (mut db, cache) = setup();
        let outside = tempfile::tempdir().unwrap();
        let walks_out = cache.path().join("..").join("secret");
        for path in [outside.path().join("secret"), walks_out] {
            let new = NewStash {
                attachments: vec![Attachment {
                    file_path: path.to_string_lossy().into_owned(),
                    ..file(cache.path(), NOTE)
                }],
                ..note(NOTE)
            };
            assert!(create(&mut db, new, Place::Top, cache.path()).is_err());
        }
    }

    #[test]
    fn a_new_stash_cannot_take_an_attachment_from_another() {
        let (mut db, cache) = setup();
        let first = with_file(&mut db, cache.path());
        let thief = NewStash {
            attachments: first.attachments,
            ..note(OTHER)
        };
        assert!(create(&mut db, thief, Place::Top, cache.path()).is_err());
        assert_eq!(live_stash(&db, NOTE).unwrap().attachments.len(), 1);
    }

    #[test]
    fn a_new_text_drops_the_version_made_from_the_old_one() {
        let (mut db, cache) = setup();
        create(&mut db, note(NOTE), Place::Top, cache.path()).unwrap();
        all_synced(&db);

        let mut after = |content: Option<&str>, enhanced: Option<&str>| {
            let change = StashChange {
                content: content.map(Into::into),
                enhanced_content: enhanced.map(Into::into),
                ..Default::default()
            };
            update(&mut db, NOTE, &change, cache.path()).unwrap();
            let saved = live_stash(&db, NOTE).unwrap();
            (saved.content, saved.enhanced_content)
        };
        let better = Some("better".to_string());
        assert_eq!(after(None, Some("better")), ("text".into(), better.clone()));
        // Saved without a change to the text, for its attachments for example.
        assert_eq!(after(Some("text"), None), ("text".into(), better.clone()));
        assert_eq!(after(None, None), ("text".into(), better.clone()));
        assert_eq!(after(Some("new"), None), ("new".into(), None));
        // Both at once: the version is of the new text.
        assert_eq!(
            after(Some("newer"), Some("better")),
            ("newer".into(), better)
        );
        assert_eq!(pending(&db, NOTE), (true, false));
    }

    #[test]
    fn an_edit_removes_attachments_and_names_their_files() {
        let (mut db, cache) = setup();
        let made = with_file(&mut db, cache.path());
        let change = StashChange {
            removed_attachments: vec![FILE.into()],
            ..Default::default()
        };
        let unused = update(&mut db, NOTE, &change, cache.path()).unwrap();
        assert_eq!(unused, [PathBuf::from(&made.attachments[0].file_path)]);
        assert!(live_stash(&db, NOTE).unwrap().attachments.is_empty());
    }

    #[test]
    fn a_file_added_in_an_edit_is_recorded_with_it() {
        let (mut db, cache) = setup();
        create(&mut db, note(NOTE), Place::Top, cache.path()).unwrap();
        all_synced(&db);
        let added = file(cache.path(), NOTE);
        let change = StashChange {
            content: Some("new text".into()),
            added_attachments: vec![added.clone()],
            ..Default::default()
        };
        update(&mut db, NOTE, &change, cache.path()).unwrap();
        let stash = live_stash(&db, NOTE).unwrap();
        assert_eq!(stash.content, "new text");
        assert_eq!(stash.attachments.len(), 1);
        assert_eq!(pending(&db, NOTE), (true, false));

        // Any file the user can read would otherwise be uploaded with the stash.
        let outside = StashChange {
            content: Some("lost".into()),
            added_attachments: vec![Attachment {
                id: "00000000-0000-4000-8000-0000000000f2".into(),
                file_path: "/etc/passwd".into(),
                ..added
            }],
            ..Default::default()
        };
        assert!(update(&mut db, NOTE, &outside, cache.path()).is_err());
        assert_eq!(live_stash(&db, NOTE).unwrap().content, "new text");
    }

    #[test]
    fn a_removed_attachment_stays_removed_until_the_server_knows() {
        let (mut db, cache) = setup();
        let before = with_file(&mut db, cache.path());
        all_synced(&db);
        let tx = db.conn.transaction().unwrap();
        remove_attachment(&tx, FILE).unwrap();
        tx.commit().unwrap();
        assert!(pending(&db, NOTE).0, "the stash has to be sent for it");
        assert_eq!(db.removed_attachments().unwrap()[NOTE], [FILE]);

        // An answer to a request from before the removal still lists it.
        db.import_stashes(&vec![before]).unwrap();
        assert!(live_stash(&db, NOTE).unwrap().attachments.is_empty());

        db.forget_removed_attachments(&[FILE.into()]).unwrap();
        assert!(db.removed_attachments().unwrap().is_empty());
    }

    #[test]
    fn a_file_another_attachment_uses_is_kept() {
        let (mut db, cache) = setup();
        let made = with_file(&mut db, cache.path());
        let twin = Attachment {
            id: OTHER.into(),
            ..made.attachments[0].clone()
        };
        attach(&mut db, &twin).unwrap();
        let change = StashChange {
            removed_attachments: vec![FILE.into()],
            ..Default::default()
        };
        assert!(update(&mut db, NOTE, &change, cache.path())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn adding_a_file_sends_the_stash_again() {
        let (mut db, cache) = setup();
        create(&mut db, note(NOTE), Place::Top, cache.path()).unwrap();
        all_synced(&db);
        attach(&mut db, &file(cache.path(), NOTE)).unwrap();
        assert_eq!(pending(&db, NOTE), (true, false));
        assert_eq!(live_stash(&db, NOTE).unwrap().attachments.len(), 1);
    }

    #[test]
    fn completing_keeps_the_text_and_moves_it_to_the_chosen_end() {
        let (mut db, cache) = setup();
        for id in [NOTE, OTHER] {
            create(&mut db, note(id), Place::Bottom, cache.path()).unwrap();
        }
        all_synced(&db);

        set_completed(&mut db, NOTE, true, Place::Bottom).unwrap();
        let done = live_stash(&db, NOTE).unwrap();
        assert!(done.completed && done.completed_at.is_some());
        assert_eq!(done.content, "text");
        assert_eq!(order(&db), [OTHER, NOTE]);
        assert_eq!(pending(&db, NOTE), (true, true));

        set_completed(&mut db, NOTE, false, Place::Top).unwrap();
        assert_eq!(live_stash(&db, NOTE).unwrap().completed_at, None);
        assert_eq!(order(&db), [NOTE, OTHER]);
    }

    #[test]
    fn completing_twice_changes_nothing() {
        let (mut db, cache) = setup();
        create(&mut db, note(NOTE), Place::Top, cache.path()).unwrap();
        set_completed(&mut db, NOTE, true, Place::Top).unwrap();
        all_synced(&db);
        set_completed(&mut db, NOTE, true, Place::Top).unwrap();
        assert_eq!(pending(&db, NOTE), (false, false));
    }

    #[test]
    fn nothing_brings_a_deleted_stash_back() {
        let (mut db, cache) = setup();
        create(&mut db, note(NOTE), Place::Top, cache.path()).unwrap();
        db.delete_stashes(&[NOTE.to_string()]).unwrap();

        let text = StashChange {
            content: Some("new".into()),
            ..Default::default()
        };
        let errors = [
            update(&mut db, NOTE, &text, cache.path()).unwrap_err(),
            attach(&mut db, &file(cache.path(), NOTE)).unwrap_err(),
            set_completed(&mut db, NOTE, true, Place::Top).unwrap_err(),
            move_to(&mut db, NOTE, WORK).unwrap_err(),
            duplicate(&mut db, cache.path()).unwrap_err(),
        ];
        assert!(errors.iter().all(|e| e.code == "stash.gone"));
        assert!(db.get_stashes().unwrap().is_empty());
    }

    #[test]
    fn a_moved_stash_keeps_its_files_until_it_is_deleted() {
        let (mut db, cache) = setup();
        let made = with_file(&mut db, cache.path());
        let path = PathBuf::from(&made.attachments[0].file_path);
        all_synced(&db);

        move_to(&mut db, NOTE, WORK).unwrap();
        let moved = live_stash(&db, NOTE).unwrap();
        assert_eq!(moved.context_id, WORK);
        assert_eq!(moved.created_at, made.created_at);
        assert_eq!(pending(&db, NOTE), (true, false));
        assert!(path.exists());

        db.delete_stashes(&[NOTE.to_string()]).unwrap();
        remove_files(cache.path(), &[NOTE.to_string()]);
        assert!(!path.exists());
    }

    #[test]
    fn a_copy_has_files_of_its_own() {
        let (mut db, cache) = setup();
        let source = with_file(&mut db, cache.path());
        let copy = duplicate(&mut db, cache.path()).unwrap();

        assert_ne!(copy.id, source.id);
        assert_eq!(copy.context_id, WORK);
        assert_eq!(copy.content, source.content);
        assert_eq!(copy.attachments.len(), 1);
        assert_ne!(copy.attachments[0].id, source.attachments[0].id);
        assert_eq!(copy.attachments[0].file_name, "shot.png");

        // Deleting one leaves the other complete.
        remove_files(cache.path(), &[NOTE.to_string()]);
        assert_eq!(fs::read(&copy.attachments[0].file_path).unwrap(), b"image");
        assert_eq!(live_stash(&db, NOTE).unwrap().attachments.len(), 1);
    }

    #[test]
    fn a_copy_that_cannot_be_completed_leaves_nothing_behind() {
        let (mut db, cache) = setup();
        let source = with_file(&mut db, cache.path());
        fs::remove_file(&source.attachments[0].file_path).unwrap();

        let err = duplicate(&mut db, cache.path()).unwrap_err();
        assert!(err.message.contains("shot.png"));
        assert_eq!(order(&db), [NOTE]);
        let left = fs::read_dir(cache.path().join(WORK)).unwrap().count();
        assert_eq!(left, 0);
    }

    #[test]
    fn removing_files_touches_no_other_stash() {
        let cache = tempfile::tempdir().unwrap();
        let kept = file(cache.path(), OTHER).file_path;
        let gone = file(cache.path(), NOTE).file_path;
        remove_files(cache.path(), &[NOTE.to_string(), String::new()]);
        assert!(Path::new(&kept).exists());
        assert!(!Path::new(&gone).exists());
    }
}
