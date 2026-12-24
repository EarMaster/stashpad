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

use crate::models::{Attachment, Context, ContextRule, StashItem, StashPosition};
use crate::stash_ops;
pub use crate::time::now_ts;
use crate::time::{canonical, canonical_opt};
use rusqlite::{params, Connection, OptionalExtension, Result};
use std::collections::HashMap;
use std::path::Path;

/// Which clock owns `updated_at` for a given write.
///
/// This distinction is the difference between working and broken cross-device sync.
/// Both paths used to share `updated_at.unwrap_or_else(now_ts)`, and because the UI
/// spreads the loaded stash back into the object it saves (`{ ...item, completed }`),
/// every local edit re-sent the timestamp the server had already stored. The server's
/// last-write-wins check is `client.updated_at > server.updated_at`, so the comparison
/// was `X > X` — false — and edits were silently discarded forever.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WriteOrigin {
    /// The user changed something on this device. Stamp the current time so the record
    /// is genuinely newer than the server's copy.
    LocalEdit,
    /// Applying data received from the server. Preserve the incoming timestamp verbatim
    /// so both sides keep comparing the same value and the merge converges.
    SyncImport,
}

impl WriteOrigin {
    /// Resolve the `updated_at` to persist for this write. For a local edit the statement
    /// that writes it has to go past what is stored as well, see [`NEXT_VERSION`].
    fn stamp(self, supplied: Option<u64>) -> u64 {
        match self {
            WriteOrigin::LocalEdit => now_ts(),
            WriteOrigin::SyncImport => supplied.unwrap_or_else(now_ts),
        }
    }
}

/// The time of a local change: now, but always later than the version it was made to.
///
/// That one can carry the time of a device whose clock is ahead, or of an edit made within
/// the same second. A change stamped with only the time here is then no newer than what the
/// server has, so it is thrown away there while this device goes on showing it. A fragment
/// for a statement that binds the current time as `:now`.
pub(crate) const NEXT_VERSION: &str = "MAX(:now, COALESCE(updated_at, 0) + 1)";

/// The notes a new installation starts with.
const INTRO_NOTES: [&str; 2] = [
    "Install Stashpad and start it ✓",
    "Create a context for your project",
];

/// Whether a row of `stashes` is one of [`INTRO_NOTES`] that nobody has touched.
///
/// Every installation makes its own, so sending them would add two more to an account with
/// each device that is linked, and hand an assistant "Create a context" as its next task.
fn is_untouched_intro() -> String {
    format!(
        "(context_id = 'default' AND enhanced_content IS NULL AND content IN ('{}') \
          AND ABS(COALESCE(updated_at, 0) - CAST(strftime('%s', created_at) AS INTEGER)) <= 1)",
        INTRO_NOTES.join("', '")
    )
}

/// Upsert for a stash row, shared by the single- and multi-row writers so their column
/// lists cannot drift apart.
///
/// Never `INSERT OR REPLACE`: REPLACE deletes the existing row first, and attachments
/// reference stashes `ON DELETE CASCADE`, so replacing a stash silently destroys every
/// attachment hanging off it. `ON CONFLICT` updates the row in place and leaves the
/// children alone.
///
/// `position_updated_at` doubles as "this write placed the row": a zero means the caller
/// did not decide the ordering, so an existing row keeps the ordering state it already
/// has. Anything else queues the placement on the position channel.
const STASH_UPSERT_SQL: &str = r#"
    INSERT INTO stashes
        (id, context_id, content, enhanced_content, files, created_at, completed,
         completed_at, position, updated_at, deleted, pending_sync,
         position_updated_at, pending_position)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
    ON CONFLICT(id) DO UPDATE SET
        context_id=excluded.context_id,
        content=excluded.content,
        enhanced_content=excluded.enhanced_content,
        files=excluded.files,
        created_at=excluded.created_at,
        completed=excluded.completed,
        completed_at=excluded.completed_at,
        position=excluded.position,
        updated_at=CASE WHEN excluded.pending_sync > 0
            THEN MAX(excluded.updated_at, COALESCE(stashes.updated_at, 0) + 1)
            ELSE excluded.updated_at END,
        deleted=excluded.deleted,
        pending_sync=excluded.pending_sync,
        position_updated_at=CASE WHEN excluded.position_updated_at > 0
            THEN excluded.position_updated_at ELSE stashes.position_updated_at END,
        pending_position=CASE WHEN excluded.position_updated_at > 0
            THEN 1 ELSE stashes.pending_position END
"#;

pub struct DbManager {
    pub conn: Connection,
}

impl DbManager {
    pub fn new(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;

        // Enable WAL mode for better concurrency and performance
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;

        let manager = Self { conn };
        manager.init_tables()?;
        Ok(manager)
    }

    pub fn prepare_shutdown(&self) -> Result<()> {
        // Checkpoint WAL and truncate to clean up -wal and -shm files
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    pub(crate) fn init_tables(&self) -> Result<()> {
        // Contexts table
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS contexts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                rules TEXT NOT NULL,
                last_used TEXT,
                updated_at INTEGER, 
                deleted BOOLEAN DEFAULT 0,
                description TEXT
            )",
            [],
        )?;

        // Check/Migrate description column for contexts
        let description_exists: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('contexts') WHERE name='description'",
                [],
                |row| row.get(0).map(|c: i32| c > 0),
            )
            .unwrap_or(false);

        if !description_exists {
            let _ = self
                .conn
                .execute("ALTER TABLE contexts ADD COLUMN description TEXT", []);
        }

        // Stashes table
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS stashes (
                id TEXT PRIMARY KEY,
                context_id TEXT,
                content TEXT NOT NULL,
                files TEXT NOT NULL,
                created_at TEXT NOT NULL,
                completed BOOLEAN DEFAULT 0,
                completed_at TEXT,
                position REAL,
                updated_at INTEGER,
                deleted BOOLEAN DEFAULT 0
            )",
            [],
        )?;

        self.conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_stashes_context ON stashes(context_id)",
            [],
        )?;
        self.conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_stashes_position ON stashes(position)",
            [],
        )?;

        // Attachments table
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS attachments (
                id TEXT PRIMARY KEY,
                stash_id TEXT NOT NULL,
                file_path TEXT NOT NULL,
                file_name TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                mime_type TEXT,
                syntax TEXT,
                created_at TEXT NOT NULL,
                FOREIGN KEY(stash_id) REFERENCES stashes(id) ON DELETE CASCADE
            )",
            [],
        )?;

        // Attachments the user took out of a stash, until the server has heard of it. A push
        // names them, because an attachment that is merely missing from it can also be one
        // this device has not heard of yet.
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS removed_attachments (
                id TEXT PRIMARY KEY,
                stash_id TEXT NOT NULL,
                FOREIGN KEY(stash_id) REFERENCES stashes(id) ON DELETE CASCADE
            )",
            [],
        )?;

        // The project folder each context is linked to on this device. Its own table, not a
        // column on `contexts`: every context write there is INSERT OR REPLACE, which would
        // reset a column the statement does not name, so each save or sync pull would unlink
        // the folder. No foreign key either, for the same reason - REPLACE deletes the row
        // and a cascade would fire. Sync never reads or writes this table.
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS context_folders (
                context_id TEXT PRIMARY KEY,
                path TEXT NOT NULL,
                linked_at INTEGER NOT NULL
            )",
            [],
        )?;

        // Check/Migrate syntax column
        let syntax_exists: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('attachments') WHERE name='syntax'",
                [],
                |row| row.get(0).map(|c: i32| c > 0),
            )
            .unwrap_or(false);

        if !syntax_exists {
            let _ = self
                .conn
                .execute("ALTER TABLE attachments ADD COLUMN syntax TEXT", []);
        }

        // Tracks when this attachment's bytes were successfully pushed to the cloud.
        // Without it every sync re-uploaded every file that ever existed, because the
        // upload path had no idempotency check at all.
        let uploaded_at_exists: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('attachments') WHERE name='uploaded_at'",
                [],
                |row| row.get(0).map(|c: i32| c > 0),
            )
            .unwrap_or(false);

        if !uploaded_at_exists {
            let _ = self
                .conn
                .execute("ALTER TABLE attachments ADD COLUMN uploaded_at INTEGER", []);
        }

        // Marks a record as having local changes the server has not acknowledged yet, so
        // sync can push only what changed instead of the entire table every time.
        //
        // Deliberately a flag rather than a timestamp comparison: `updated_at` is the
        // client's clock while the sync cursor is the server's, and comparing the two is
        // exactly the mistake that made records invisible to sync before.
        //
        // Existing rows default to 1, so the first sync after upgrading pushes
        // everything once and the server ends up with a complete picture.
        for table in ["stashes", "contexts"] {
            let has_flag: bool = self
                .conn
                .query_row(
                    &format!(
                        "SELECT COUNT(*) FROM pragma_table_info('{}') WHERE name='pending_sync'",
                        table
                    ),
                    [],
                    |row| row.get(0).map(|c: i32| c > 0),
                )
                .unwrap_or(false);

            if !has_flag {
                let _ = self.conn.execute(
                    &format!(
                        "ALTER TABLE {} ADD COLUMN pending_sync INTEGER NOT NULL DEFAULT 1",
                        table
                    ),
                    [],
                );
            }

            let _ = self.conn.execute(
                &format!(
                    "CREATE INDEX IF NOT EXISTS idx_{}_pending ON {}(pending_sync)",
                    table, table
                ),
                [],
            );
        }

        // Ordering syncs on its own channel, separate from the record's own timestamp.
        //
        // Reordering used to stamp `updated_at` and `pending_sync`, which made a purely
        // cosmetic move indistinguishable from a content edit: the whole record was
        // pushed, and per-record Last-Write-Wins meant a reorder could overwrite text
        // someone had just written on another device. These two columns let a move carry
        // only its own position and timestamp.
        //
        // Both default to 0 rather than 1: existing rows have an order, but it has never
        // been synced and no device's copy is authoritative, so nothing is pushed until
        // the user actually reorders something.
        for (column, ddl) in [
            (
                "position_updated_at",
                "ALTER TABLE stashes ADD COLUMN position_updated_at INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "pending_position",
                "ALTER TABLE stashes ADD COLUMN pending_position INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            let exists: bool = self
                .conn
                .query_row(
                    &format!(
                        "SELECT COUNT(*) FROM pragma_table_info('stashes') WHERE name='{}'",
                        column
                    ),
                    [],
                    |row| row.get(0).map(|c: i32| c > 0),
                )
                .unwrap_or(false);

            if !exists {
                let _ = self.conn.execute(ddl, []);
            }
        }

        let _ = self.conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_stashes_pending_position ON stashes(pending_position)",
            [],
        );

        self.conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_attachments_stash_id ON attachments(stash_id)",
            [],
        )?;

        // Migrate enhanced_content column for AI enhancement feature
        let enhanced_content_exists: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('stashes') WHERE name='enhanced_content'",
                [],
                |row| row.get(0).map(|c: i32| c > 0),
            )
            .unwrap_or(false);

        if !enhanced_content_exists {
            let _ = self
                .conn
                .execute("ALTER TABLE stashes ADD COLUMN enhanced_content TEXT", []);
        }

        // Migrate potentially existing files to attachments
        self.migrate_v1_files_to_attachments()?;

        // Ensure default context exists
        self.ensure_default_context()?;

        // Every stash belongs to a context. Bring old rows into line, then refuse new ones
        // that are not: the column has been nullable since it was created, and adding NOT
        // NULL would mean rebuilding the table under attachments' ON DELETE CASCADE.
        self.file_under_existing_contexts()?;
        self.conn.execute_batch(
            "CREATE TRIGGER IF NOT EXISTS stashes_context_required_on_insert
             BEFORE INSERT ON stashes WHEN NEW.context_id IS NULL
             BEGIN SELECT RAISE(ABORT, 'every stash belongs to a context'); END;
             CREATE TRIGGER IF NOT EXISTS stashes_context_required_on_update
             BEFORE UPDATE OF context_id ON stashes WHEN NEW.context_id IS NULL
             BEGIN SELECT RAISE(ABORT, 'every stash belongs to a context'); END;",
        )?;

        // Repair rows left behind by the name-collision bug.
        self.reconcile_colliding_attachment_sizes();

        // Last, so it also covers whatever the migrations above just wrote.
        self.canonicalize_timestamps()?;

        Ok(())
    }

    /// Rewrite every text timestamp into the canonical format, once.
    ///
    /// These columns used to hold two formats at once: the backend wrote chrono's
    /// `+00:00` with up to nine fractional digits, the frontend `Date`'s `Z` with three.
    /// SQLite compares them as text, and within one second the two do not order the same
    /// way (`.5Z` sorts after `.500000001+00:00`), so the completed-stash cleanup and the
    /// newest-first export could each misjudge a pair of rows. Every writer now produces
    /// the one format and normalises what it is handed, so only rows from before this need
    /// converting.
    ///
    /// `PRAGMA user_version` records that it ran, because nothing else uses it and it
    /// lives in the database file itself. A value that does not parse is left as it is:
    /// inventing a time would be worse than keeping an unreadable one.
    fn canonicalize_timestamps(&self) -> Result<()> {
        const CANONICAL_TIMESTAMPS: i64 = 1;
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version >= CANONICAL_TIMESTAMPS {
            return Ok(());
        }

        let tx = self.conn.unchecked_transaction()?;
        for (table, column) in [
            ("stashes", "created_at"),
            ("stashes", "completed_at"),
            ("contexts", "last_used"),
            ("attachments", "created_at"),
        ] {
            let rows: Vec<(String, String)> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT id, {column} FROM {table} WHERE {column} IS NOT NULL"
                ))?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<Result<_>>()?
            };
            for (id, raw) in rows {
                let fixed = canonical(&raw);
                if fixed != raw {
                    tx.execute(
                        &format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2"),
                        params![fixed, id],
                    )?;
                }
            }
        }
        tx.execute_batch(&format!("PRAGMA user_version = {CANONICAL_TIMESTAMPS}"))?;
        tx.commit()
    }

    /// Apply the rules that decide where a stash lives, and return the stashes it deleted.
    ///
    /// The cloud applies the same two rules to everything it stores, so a stash ends up in
    /// the same place on every side:
    ///
    /// * **No context, or one this device does not have, means the default context.** Older
    ///   builds, older exports and an older server all wrote NULL, and the queue already
    ///   showed those stashes under Default - but deleting completed stashes there, exporting
    ///   the account, or filing attachments all looked for `'default'` and missed them.
    /// * **A deleted context means a deleted stash.** Deleting a context used to leave its
    ///   stashes pointing at it, where no view shows them, while they were still counted,
    ///   synced and kept. The same holds when the deletion arrives from another device.
    ///
    /// Safe to run at any time and as often as needed: it only touches rows that break a
    /// rule. The rows it deletes are stamped and queued like any other local deletion, and
    /// the caller removes their files.
    pub fn enforce_context_rules(&self) -> Result<Vec<String>> {
        let mut gone = self.file_under_existing_contexts()?;
        for id in self.release_deleted_files()? {
            if !gone.contains(&id) {
                gone.push(id);
            }
        }
        Ok(gone)
    }

    /// [`enforce_context_rules`](Self::enforce_context_rules) without looking at the files.
    fn file_under_existing_contexts(&self) -> Result<Vec<String>> {
        self.conn.execute(
            "UPDATE stashes SET context_id = 'default' \
             WHERE context_id IS NULL OR context_id = '' \
                OR context_id NOT IN (SELECT id FROM contexts)",
            [],
        )?;

        let mut stmt = self.conn.prepare(&format!(
            "UPDATE stashes SET deleted = 1, updated_at = {}, pending_sync = 1 \
             WHERE deleted = 0 AND context_id IN \
             (SELECT id FROM contexts WHERE deleted = 1 AND id != 'default') RETURNING id",
            NEXT_VERSION
        ))?;
        let doomed = stmt.query_map(rusqlite::named_params! { ":now": now_ts() }, |r| r.get(0))?;
        doomed.collect()
    }

    /// The deleted stashes that still have files here, which the caller removes next. From
    /// then on nothing names them any more.
    ///
    /// A stash deleted here loses its files with it. One deleted on another device used to
    /// keep them on the disk for good.
    pub fn release_deleted_files(&self) -> Result<Vec<String>> {
        let ids: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT DISTINCT a.stash_id FROM attachments a JOIN stashes s ON s.id = a.stash_id \
                 WHERE s.deleted = 1 AND TRIM(a.file_path) <> ''",
            )?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_>>()?
        };
        for id in &ids {
            self.conn.execute(
                "UPDATE attachments SET file_path = '' WHERE stash_id = ?1",
                params![id],
            )?;
        }
        Ok(ids)
    }

    /// Point attachments at the files in `cache`, where they name the same ones in another
    /// folder. Paths are kept whole, so a backup of the data brought back under another user
    /// name had every attachment looking broken, with all of the files there.
    ///
    /// One whose file is not in here either is fetched again if the cloud has it.
    pub fn adopt_cache(&self, cache: &Path) -> Result<()> {
        let elsewhere: Vec<(String, String, bool)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, file_path, uploaded_at IS NOT NULL FROM attachments \
                 WHERE TRIM(file_path) <> ''",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let rows: Vec<(String, String, bool)> = rows.collect::<Result<_>>()?;
            let is_ours = |path: &str| stash_ops::is_inside(cache, Path::new(path));
            rows.into_iter().filter(|(_, p, _)| !is_ours(p)).collect()
        };
        let mut found = 0;
        for (id, path, is_uploaded) in &elsewhere {
            if Path::new(path).exists() {
                continue;
            }
            // `<context>/<stash>/<name>`, whichever system it was written on.
            let mut parts = path.rsplit(['/', '\\']);
            let (name, stash, context) = (parts.next(), parts.next(), parts.next());
            let here = match (context, stash, name) {
                (Some(context), Some(stash), Some(name)) => {
                    cache.join(context).join(stash).join(name)
                }
                _ => continue,
            };
            let path = if stash_ops::is_inside(cache, &here) && here.is_file() {
                found += 1;
                here.to_string_lossy().into_owned()
            } else if *is_uploaded {
                String::new()
            } else {
                continue;
            };
            self.conn.execute(
                "UPDATE attachments SET file_path = ?2 WHERE id = ?1",
                params![id, path],
            )?;
        }
        if found > 0 {
            log::info!(
                "[Attachments] {} file(s) had moved with the data folder",
                found
            );
        }
        Ok(())
    }

    /// Correct the recorded size of attachments that share a file with another row.
    ///
    /// Attachments used to be written straight to `cache/<ctx>/<stash>/<file name>`, so two
    /// files of one name on one stash resolved to the same path: the second write replaced
    /// the first one's bytes, and the losing row went on recording a size the file no
    /// longer had. That row's size is what the app declares when it uploads, and the cloud
    /// rejects a confirmation whose size does not match what it stored - which wedged sync
    /// on a 400 that no amount of retrying could clear.
    ///
    /// New attachments get a unique path (`utils::reserve_unique_path`), so this only has
    /// to deal with rows already on disk. It runs on every start rather than behind a
    /// version flag because it is idempotent by construction and normally selects nothing:
    /// the query returns only paths claimed by more than one row, which is rare, and the
    /// stat is per colliding row rather than per attachment.
    ///
    /// What it deliberately does *not* do:
    ///
    /// - It never copies, blanks or deletes. Nothing records which row the surviving file
    ///   belonged to, so handing it to both fabricates history, and making a file vanish at
    ///   startup with no explanation is worse than a stale size. The overwritten bytes are
    ///   gone either way; the honest repair is to make the row describe the file it
    ///   actually resolves to.
    /// - It skips rows that have already been uploaded. Their bytes are published and the
    ///   cloud copy is authoritative, so rewriting the size here would push a figure that
    ///   disagrees with the stored object and skew quota accounting, while fixing nothing -
    ///   the confirmation those rows failed at never runs again.
    ///
    /// Failures are logged, never propagated: a repair that cannot run is not a reason to
    /// refuse to open the database.
    fn reconcile_colliding_attachment_sizes(&self) {
        let colliding: Vec<String> = match self.conn.prepare(
            "SELECT file_path FROM attachments WHERE TRIM(file_path) <> '' \
             GROUP BY file_path HAVING COUNT(*) > 1",
        ) {
            Ok(mut stmt) => match stmt.query_map([], |row| row.get::<_, String>(0)) {
                Ok(rows) => rows.filter_map(|r| r.ok()).collect(),
                Err(e) => {
                    log::warn!("[Attachments] could not scan for shared paths: {}", e);
                    return;
                }
            },
            Err(e) => {
                log::warn!("[Attachments] could not scan for shared paths: {}", e);
                return;
            }
        };

        if colliding.is_empty() {
            return;
        }

        let mut repaired = 0usize;
        for path in &colliding {
            let Ok(actual) = std::fs::metadata(path).map(|m| m.len() as i64) else {
                // The file is gone. The upload path already blanks paths like this the
                // next time it meets them; there is nothing to reconcile against here.
                continue;
            };

            match self.conn.execute(
                "UPDATE attachments SET file_size = ?2 \
                 WHERE file_path = ?1 AND uploaded_at IS NULL AND file_size <> ?2",
                params![path, actual],
            ) {
                Ok(changed) => repaired += changed,
                Err(e) => log::warn!(
                    "[Attachments] could not correct the size of {}: {}",
                    path,
                    e
                ),
            }
        }

        if repaired > 0 {
            log::info!(
                "[Attachments] corrected the recorded size of {} attachment(s) sharing a file with another row",
                repaired
            );
        }
    }

    fn ensure_default_context(&self) -> Result<()> {
        // Check if default context exists
        let exists: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM contexts WHERE id = 'default' AND deleted = 0",
                [],
                |row| row.get(0).map(|c: i32| c > 0),
            )
            .unwrap_or(false);

        if !exists {
            let now = crate::time::now_iso();

            // As old as can be, so that whatever an account already has wins over it. Made
            // now, it was the newest version there is, and linking another device emptied the
            // description somebody had given this context.
            self.conn.execute(
                "INSERT OR REPLACE INTO contexts (id, name, rules, last_used, updated_at, deleted, pending_sync) VALUES ('default', 'Default', '[]', ?1, 1, 0, 0)",
                params![now],
            )?;

            // Create starter stashes to help new users
            // Completed stash: "Install Stashpad and start it"
            let completed_stash_id = uuid::Uuid::new_v4().to_string();
            self.conn.execute(
                "INSERT INTO stashes (id, context_id, content, files, created_at, completed, completed_at, position, updated_at, deleted, pending_sync) VALUES (?1, 'default', ?2, '[]', ?3, 1, ?3, 1.0, ?4, 0, 0)",
                params![
                    completed_stash_id,
                    INTRO_NOTES[0],
                    now,
                    now_ts()
                ],
            )?;

            // Active stash: "Create a context for your project"
            let active_stash_id = uuid::Uuid::new_v4().to_string();
            self.conn.execute(
                "INSERT INTO stashes (id, context_id, content, files, created_at, completed, completed_at, position, updated_at, deleted, pending_sync) VALUES (?1, 'default', ?2, '[]', ?3, 0, NULL, 2.0, ?4, 0, 0)",
                params![
                    active_stash_id,
                    INTRO_NOTES[1],
                    now,
                    now_ts()
                ],
            )?;
        }

        Ok(())
    }

    fn migrate_v1_files_to_attachments(&self) -> Result<()> {
        // Query stashes with files
        let mut stmt = self.conn.prepare(
            "SELECT id, files, created_at FROM stashes WHERE files != '[]' AND files != ''",
        )?;

        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let files_str: String = row.get(1)?;
            let created_at: String = row.get(2)?;
            Ok((id, files_str, created_at))
        })?;

        let mut stashes_to_migrate = Vec::new();
        for val in rows.flatten() {
            stashes_to_migrate.push(val);
        }

        if stashes_to_migrate.is_empty() {
            return Ok(());
        }

        log::info!(
            "Migrating v1 files to attachments for {} stashes...",
            stashes_to_migrate.len()
        );

        // Transaction for migration
        for (stash_id, files_str, created_at) in stashes_to_migrate {
            let files: Vec<String> = serde_json::from_str(&files_str).unwrap_or_default();

            for file_path in files {
                let path = Path::new(&file_path);
                if !path.exists() {
                    continue; // Skip non-existent
                }

                let file_name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let metadata = std::fs::metadata(path);
                let file_size = metadata.map(|m| m.len()).unwrap_or(0) as i64;

                // Generate ID (simple UUID v4 like)
                use uuid::Uuid;
                let att_id = Uuid::new_v4().to_string();

                // Extension mime guess
                let mime_type = mime_guess::from_path(path).first().map(|m| m.to_string());

                self.conn.execute(
                     "INSERT OR IGNORE INTO attachments (id, stash_id, file_path, file_name, file_size, mime_type, syntax, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                     params![
                         att_id,
                         stash_id,
                         file_path,
                         file_name,
                         file_size,
                         mime_type,
                         None::<String>, // syntax
                         created_at // Use stash creation time as fallback
                     ]
                 )?;
            }

            // Clear files column to avoid re-migration
            self.conn.execute(
                "UPDATE stashes SET files = '[]' WHERE id = ?1",
                params![stash_id],
            )?;
        }

        Ok(())
    }

    pub fn migrate_from_json(
        &mut self,
        stashes: Vec<StashItem>,
        contexts: Vec<Context>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;

        // Contexts
        for ctx in contexts {
            let rules_json = serde_json::to_string(&ctx.rules).unwrap_or_default();
            tx.execute(
                "INSERT OR IGNORE INTO contexts (id, name, rules, last_used, updated_at, description) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    ctx.id,
                    ctx.name,
                    rules_json,
                    canonical_opt(ctx.last_used.as_deref()),
                    now_ts(),
                    ctx.description
                ],
            )?;
        }

        // Stashes
        for (i, stash) in stashes.iter().enumerate() {
            let files_json = serde_json::to_string(&stash.files).unwrap_or_default();
            // Assign position based on index (assuming json list was ordered)
            let position = i as f64;
            tx.execute(
                "INSERT OR IGNORE INTO stashes (id, context_id, content, files, created_at, completed, completed_at, position, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    stash.id,
                    stash.context_id,
                    stash.content,
                    files_json,
                    canonical(&stash.created_at),
                    stash.completed,
                    canonical_opt(stash.completed_at.as_deref()),
                    position,
                    now_ts()
                ],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    // --- Context CRUD ---

    pub fn get_contexts(&self) -> Result<Vec<Context>> {
        let mut stmt = self.conn.prepare("SELECT id, name, rules, last_used, updated_at, description FROM contexts WHERE deleted = 0")?;
        let rows = stmt.query_map([], |row| {
            let rules_str: String = row.get(2)?;
            let rules: Vec<ContextRule> = serde_json::from_str(&rules_str).unwrap_or_default();
            Ok(Context {
                id: row.get(0)?,
                name: row.get(1)?,
                rules,
                last_used: row.get(3)?,
                updated_at: row.get(4)?,
                deleted: false,
                description: row.get(5)?,
            })
        })?;

        let mut contexts = Vec::new();
        for context in rows {
            contexts.push(context?);
        }
        Ok(contexts)
    }

    /// Every context's linked project folder on this device, as `(context_id, path)`.
    pub fn get_context_folders(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT context_id, path FROM context_folders")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    pub fn get_context_folder(&self, context_id: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT path FROM context_folders WHERE context_id = ?1",
                params![context_id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_context_folder(&self, context_id: &str, path: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO context_folders (context_id, path, linked_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(context_id) DO UPDATE SET path = excluded.path, linked_at = excluded.linked_at",
            params![context_id, path, now_ts()],
        )?;
        Ok(())
    }

    pub fn remove_context_folder(&self, context_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM context_folders WHERE context_id = ?1",
            params![context_id],
        )?;
        Ok(())
    }

    pub fn clear_context_folders(&self) -> Result<()> {
        self.conn.execute("DELETE FROM context_folders", [])?;
        Ok(())
    }

    pub fn save_context(&mut self, ctx: &Context, origin: WriteOrigin) -> Result<()> {
        // Protect default context from being renamed or having rules modified
        let (name, rules_json) = if ctx.id == "default" {
            // Force default context to keep its name and empty rules
            ("Default".to_string(), "[]".to_string())
        } else {
            (
                ctx.name.clone(),
                serde_json::to_string(&ctx.rules).unwrap_or_default(),
            )
        };

        self.conn.execute(
            "INSERT OR REPLACE INTO contexts (id, name, rules, last_used, updated_at, deleted, description, pending_sync) VALUES (?1, ?2, ?3, ?4, CASE WHEN ?8 THEN MAX(?5, COALESCE((SELECT updated_at FROM contexts WHERE id = ?1), 0) + 1) ELSE ?5 END, ?7, ?6, ?8)",
            params![
                ctx.id,
                name,
                rules_json,
                canonical_opt(ctx.last_used.as_deref()),
                origin.stamp(ctx.updated_at),
                ctx.description,
                if ctx.deleted { 1 } else { 0 },
                // Local edits still need pushing; server data is already in sync.
                if origin == WriteOrigin::LocalEdit { 1 } else { 0 }
            ],
        )?;
        Ok(())
    }

    /// Apply contexts received from the server in one transaction, preserving their
    /// timestamps so last-write-wins stays stable across devices.
    ///
    /// Returns the stashes a deletion took with it - see
    /// [`enforce_context_rules`](Self::enforce_context_rules) - so the caller can remove
    /// their files.
    pub fn import_contexts(&mut self, contexts: &[Context]) -> Result<Vec<String>> {
        let tx = self.conn.transaction()?;
        for ctx in contexts {
            // A context id names a cache directory, so one that is not a UUID is refused
            // rather than written: see `ids`.
            if !crate::ids::is_context_id(&ctx.id) {
                log::warn!("Skipping a synced context with a malformed id");
                continue;
            }
            // Nothing deletes the default context, so a tombstone for it is dropped rather
            // than allowed to take every unfiled stash with it.
            if ctx.id == "default" && ctx.deleted {
                continue;
            }
            if local_copy_wins(&tx, "contexts", &ctx.id, ctx.updated_at)? {
                continue;
            }
            // The default context keeps its name and rules on every device.
            let (name, rules_json) = if ctx.id == "default" {
                ("Default".to_string(), "[]".to_string())
            } else {
                (
                    ctx.name.clone(),
                    serde_json::to_string(&ctx.rules).unwrap_or_default(),
                )
            };

            tx.execute(
                // When it was last used here is not something another device knows, so the
                // later of the two stays.
                "INSERT OR REPLACE INTO contexts (id, name, rules, last_used, updated_at, deleted, description, pending_sync) VALUES (?1, ?2, ?3, NULLIF(MAX(COALESCE(?4, ''), COALESCE((SELECT last_used FROM contexts WHERE id = ?1), '')), ''), ?5, ?7, ?6, 0)",
                params![
                    ctx.id,
                    name,
                    rules_json,
                    canonical_opt(ctx.last_used.as_deref()),
                    WriteOrigin::SyncImport.stamp(ctx.updated_at),
                    ctx.description,
                    if ctx.deleted { 1 } else { 0 }
                ],
            )?;
        }
        tx.commit()?;
        self.enforce_context_rules()
    }

    /// Delete a context and every stash in it, returning those stashes so the caller can
    /// remove their files.
    pub fn delete_context(&mut self, id: &str) -> Result<Vec<String>> {
        // Protect default context from being deleted
        if id == "default" {
            return Ok(Vec::new()); // Silently ignore deletion attempts
        }

        self.conn.execute(
            &format!(
                "UPDATE contexts SET deleted = 1, updated_at = {}, pending_sync = 1 WHERE id = :id",
                NEXT_VERSION
            ),
            rusqlite::named_params! { ":id": id, ":now": now_ts() },
        )?;
        self.enforce_context_rules()
    }

    // --- Stash CRUD ---

    pub fn get_stashes(&self) -> Result<Vec<StashItem>> {
        // 1. Get all stashes
        let mut stmt = self.conn.prepare("SELECT id, context_id, content, files, created_at, completed, completed_at, position, updated_at, enhanced_content FROM stashes WHERE deleted = 0 ORDER BY position ASC, id ASC")?;

        let stash_rows = stmt.query_map([], |row| {
            let files_str: String = row.get(3)?;
            // files_str kept for backward compat or if needed, but we now use attachments table.
            // We'll populate attachments below.

            Ok(StashItem {
                id: row.get(0)?,
                context_id: row.get(1)?,
                content: row.get(2)?,
                enhanced_content: row.get(9)?,
                files: serde_json::from_str(&files_str).unwrap_or_default(),
                attachments: Vec::new(), // Populate later
                created_at: row.get(4)?,
                completed: row.get(5)?,
                completed_at: row.get(6)?,
                updated_at: row.get(8)?,
                deleted: false,
            })
        })?;

        let mut stashes = Vec::new();
        for s in stash_rows {
            stashes.push(s?);
        }

        // 2. Get the attachments of those stashes - not the whole table. The unfiltered
        // scan this replaces read every attachment row in the database on every queue
        // refresh, then handed the lot to the webview to deserialize on its main thread.
        let mut att_stmt = self.conn.prepare(
            "SELECT a.id, a.stash_id, a.file_path, a.file_name, a.file_size, a.mime_type, \
             a.syntax, a.created_at FROM attachments a \
             JOIN stashes s ON s.id = a.stash_id WHERE s.deleted = 0",
        )?;

        let att_rows = att_stmt.query_map([], |row| {
            Ok(Attachment {
                id: row.get(0)?,
                stash_id: row.get(1)?,
                file_path: row.get(2)?,
                file_name: row.get(3)?,
                file_size: row.get(4)?,
                mime_type: row.get(5)?,
                syntax: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;

        // Group by stash_id
        let mut attachments_map: std::collections::HashMap<String, Vec<Attachment>> =
            std::collections::HashMap::new();
        for a in att_rows.flatten() {
            attachments_map
                .entry(a.stash_id.clone())
                .or_default()
                .push(a);
        }

        // 3. Assign attachments to stashes
        for stash in &mut stashes {
            if let Some(atts) = attachments_map.remove(&stash.id) {
                stash.attachments = atts;
            }
        }

        Ok(stashes)
    }

    pub fn get_stashes_for_sync(&mut self) -> Result<Vec<StashItem>> {
        self.load_stashes_where("", &[])
    }

    /// One stash, deleted or not. Ids are compared without case, as links to them are.
    pub fn get_stash(&self, id: &str) -> Result<Option<StashItem>> {
        let found = self.load_stashes_where("WHERE s.id = ?1 COLLATE NOCASE", &[id])?;
        Ok(found.into_iter().next())
    }

    /// Loads whole stashes, deleted ones included. `filter` is a trusted, hard-coded SQL
    /// fragment over `stashes s` - never caller input, which goes in `params`.
    fn load_stashes_where(&self, filter: &str, params: &[&str]) -> Result<Vec<StashItem>> {
        let sql = format!("SELECT id, context_id, content, files, created_at, completed, completed_at, position, updated_at, enhanced_content, deleted FROM stashes s {}", filter);
        let mut stmt = self.conn.prepare(&sql)?;

        let stash_rows = stmt.query_map(rusqlite::params_from_iter(params), |row| {
            let files_str: String = row.get(3)?;
            let deleted_int: i32 = row.get(10)?;

            Ok(StashItem {
                id: row.get(0)?,
                context_id: row.get(1)?,
                content: row.get(2)?,
                enhanced_content: row.get(9)?,
                files: serde_json::from_str(&files_str).unwrap_or_default(),
                attachments: Vec::new(),
                created_at: row.get(4)?,
                completed: row.get(5)?,
                completed_at: row.get(6)?,
                updated_at: row.get(8)?,
                deleted: deleted_int != 0,
            })
        })?;

        let mut stashes = Vec::new();
        for s in stash_rows {
            stashes.push(s?);
        }

        // Only the attachments belonging to the stashes just loaded. This used to be a
        // bare `SELECT ... FROM attachments` with no filter, so pushing a single edited
        // stash still read - and shipped over IPC - every attachment row in the
        // database. The join reuses the same trusted filter, so the two result sets
        // cannot drift apart.
        let att_sql = format!(
            "SELECT a.id, a.stash_id, a.file_path, a.file_name, a.file_size, a.mime_type, \
             a.syntax, a.created_at FROM attachments a \
             JOIN stashes s ON s.id = a.stash_id {}",
            filter
        );
        let mut att_stmt = self.conn.prepare(&att_sql)?;

        let att_rows = att_stmt.query_map(rusqlite::params_from_iter(params), |row| {
            Ok(Attachment {
                id: row.get(0)?,
                stash_id: row.get(1)?,
                file_path: row.get(2)?,
                file_name: row.get(3)?,
                file_size: row.get(4)?,
                mime_type: row.get(5)?,
                syntax: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;

        let mut attachments_map: std::collections::HashMap<String, Vec<Attachment>> =
            std::collections::HashMap::new();
        for a in att_rows.flatten() {
            attachments_map
                .entry(a.stash_id.clone())
                .or_default()
                .push(a);
        }

        for stash in &mut stashes {
            if let Some(atts) = attachments_map.remove(&stash.id) {
                stash.attachments = atts;
            }
        }

        Ok(stashes)
    }

    /// Only these two tables carry the sync flag. Guards against interpolating an
    /// arbitrary caller-supplied name into SQL.
    fn is_syncable_table(table: &str) -> bool {
        table == "stashes" || table == "contexts"
    }

    /// Take ownership of everything waiting to be pushed, marking it in flight.
    ///
    /// `pending_sync` is a small state machine rather than a boolean:
    ///   0 = in sync, 1 = changed locally, 2 = included in a push that is in flight.
    ///
    /// Claiming moves 1 → 2 and returns those ids. A local edit during the request writes
    /// 1 again, so the acknowledgement - which only clears rows still at 2 - leaves it
    /// queued and it goes out next cycle. A push that fails or crashes leaves rows at 2,
    /// which still counts as pending, so they are simply re-claimed later.
    ///
    /// This replaced comparing `updated_at` before and after the push: that column has
    /// one-second granularity, so an edit landing in the same second as the version being
    /// sent was indistinguishable from no edit at all, and would have been dropped.
    fn claim_pending(&mut self, table: &str) -> Result<std::collections::HashSet<String>> {
        if !Self::is_syncable_table(table) {
            return Ok(std::collections::HashSet::new());
        }

        let mut ids = std::collections::HashSet::new();
        {
            let mut stmt = self
                .conn
                .prepare(&format!("SELECT id FROM {} WHERE pending_sync > 0", table))?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for id in rows {
                ids.insert(id?);
            }
        }

        self.conn.execute(
            &format!(
                "UPDATE {} SET pending_sync = 2 WHERE pending_sync > 0",
                table
            ),
            [],
        )?;

        Ok(ids)
    }

    /// Queue every live record for a push, so the conversion sweep can re-send the corpus.
    ///
    /// Deliberately not a bespoke code path: flagging the rows and letting the ordinary
    /// sync machinery carry them means partial failure, backoff and edits arriving
    /// mid-flight are all handled by code that already works. It is resumable for the same
    /// reason - a record the server has taken is no longer pending and is not sent twice.
    ///
    /// Tombstones are skipped: they carry no text to convert, and re-sending them would
    /// push deletes the server has long since recorded.
    pub fn mark_everything_pending(&self) -> Result<usize> {
        let stashes = self.conn.execute(
            "UPDATE stashes SET pending_sync = 1 WHERE deleted = 0 AND pending_sync = 0",
            [],
        )?;
        let contexts = self.conn.execute(
            "UPDATE contexts SET pending_sync = 1 WHERE deleted = 0 AND pending_sync = 0",
            [],
        )?;
        Ok(stashes + contexts)
    }

    /// Queue everything for an account that has none of it yet, or not any more: records,
    /// deletions and the order of the stashes.
    ///
    /// `with_intro` also sends the untouched [`INTRO_NOTES`].
    pub fn queue_everything(&mut self, with_intro: bool) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "UPDATE stashes SET pending_sync = 1 WHERE pending_sync = 0;
             UPDATE contexts SET pending_sync = 1 WHERE pending_sync = 0;
             UPDATE stashes SET pending_position = 1
              WHERE deleted = 0 AND pending_position = 0 AND position_updated_at > 0;
             UPDATE contexts SET updated_at = 1
              WHERE id = 'default' AND COALESCE(description, '') = '';",
        )?;
        if !with_intro {
            tx.execute(
                &format!(
                    "UPDATE stashes SET pending_sync = 0, pending_position = 0 WHERE {}",
                    is_untouched_intro()
                ),
                [],
            )?;
        }
        tx.commit()
    }

    /// Delete attachments that were removed on another device. Returns the files nothing
    /// refers to any more, for the caller to delete, and how many rows there were.
    pub fn delete_removed_attachments(
        &mut self,
        ids: &[String],
    ) -> Result<(Vec<std::path::PathBuf>, usize)> {
        let tx = self.conn.transaction()?;
        let mut paths = Vec::new();
        for id in ids {
            let path: Option<String> = tx
                .query_row(
                    "DELETE FROM attachments WHERE id = ?1 RETURNING file_path",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?;
            paths.extend(path);
            tx.execute("DELETE FROM removed_attachments WHERE id = ?1", params![id])?;
        }
        let rows = paths.len();
        let unused = stash_ops::unused_files(&tx, paths)?;
        tx.commit()?;
        Ok((unused, rows))
    }

    /// Have these attachments uploaded again: the account does not hold them.
    pub fn forget_uploads(&mut self, ids: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute(
                "UPDATE attachments SET uploaded_at = NULL WHERE id = ?1",
                params![id],
            )?;
        }
        tx.commit()
    }

    /// Remove records that were deleted elsewhere so long ago that the server has forgotten
    /// the deletion. What still waits to be sent stays, and so does a context with something
    /// in it. Returns the stashes that went, so the caller can remove their files.
    ///
    /// The rows go for good, unlike with a deletion made here: nobody has to hear about it.
    pub fn delete_vanished(
        &mut self,
        stashes: &[String],
        contexts: &[String],
    ) -> Result<Vec<String>> {
        let tx = self.conn.transaction()?;
        let delete_stash = format!(
            "DELETE FROM stashes WHERE id = ?1 AND pending_sync = 0 AND NOT {}",
            is_untouched_intro()
        );
        let mut gone = Vec::new();
        for id in stashes {
            if tx.execute(&delete_stash, params![id])? > 0 {
                gone.push(id.clone());
            }
        }
        for id in contexts {
            tx.execute(
                "DELETE FROM contexts WHERE id = ?1 AND id != 'default' AND pending_sync = 0 \
                 AND NOT EXISTS (SELECT 1 FROM stashes WHERE context_id = ?1 AND deleted = 0)",
                params![id],
            )?;
        }
        tx.commit()?;
        Ok(gone)
    }

    /// How much of the conversion sweep is left, and how big the corpus is.
    ///
    /// Returns `(remaining, total)` over live stashes and contexts together. Records in
    /// flight (`pending_sync = 2`) count as remaining: they have been claimed by a sync
    /// that has not been acknowledged yet, and a failure puts them back to 1, so calling
    /// them done would make the number walk backwards.
    ///
    /// `total` is every live record rather than the number the sweep started with, so the
    /// figure survives a restart. The panel used to show the one-off return of
    /// `mark_everything_pending`, which meant the count froze at whatever it was when the
    /// conversion began and read 0 after a reload.
    pub fn conversion_progress(&self) -> Result<(usize, usize)> {
        let mut remaining = 0usize;
        let mut total = 0usize;
        for table in ["stashes", "contexts"] {
            let (pending, all): (usize, usize) = self.conn.query_row(
                &format!(
                    "SELECT
                       COALESCE(SUM(CASE WHEN pending_sync IN (1, 2) THEN 1 ELSE 0 END), 0),
                       COUNT(*)
                     FROM {} WHERE deleted = 0",
                    table
                ),
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            remaining += pending;
            total += all;
        }
        Ok((remaining, total))
    }

    /// Stashes with local changes the server has not acknowledged, marked in flight.
    pub fn claim_pending_stashes(&mut self) -> Result<Vec<StashItem>> {
        // Claiming moves every pending row to the in-flight state, so selecting on it
        // returns exactly what was claimed. Filtering in SQL rather than loading the
        // whole table and discarding most of it: with a few hundred stashes that read
        // is the bulk of a sync's local cost, and it runs on every keystroke-triggered
        // sync.
        self.claim_pending("stashes")?;
        self.load_stashes_where("WHERE pending_sync = 2", &[])
    }

    /// Contexts with local changes the server has not acknowledged, marked in flight.
    pub fn claim_pending_contexts(&mut self) -> Result<Vec<Context>> {
        // Same reasoning as claim_pending_stashes: select the claimed rows rather than
        // loading every context and discarding most of them.
        self.claim_pending("contexts")?;
        self.load_contexts_for_sync_where("WHERE pending_sync = 2")
    }

    /// Mark records the server accepted as synced.
    ///
    /// Only clears rows still in the in-flight state, so anything edited while the push
    /// was running stays queued.
    pub fn mark_synced(&mut self, table: &str, ids: &[String]) -> Result<()> {
        if ids.is_empty() || !Self::is_syncable_table(table) {
            return Ok(());
        }

        let sql = format!(
            "UPDATE {} SET pending_sync = 0 WHERE id = ?1 AND pending_sync = 2",
            table
        );
        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute(&sql, params![id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The attachments taken out of each stash that the server has not heard of yet.
    pub fn removed_attachments(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT stash_id, id FROM removed_attachments ORDER BY id")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut removed: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (stash_id, id): (String, String) = row?;
            removed.entry(stash_id).or_default().push(id);
        }
        Ok(removed)
    }

    /// Forget removals the server accepted. By attachment, so that one made while the push
    /// was running stays for the next.
    pub fn forget_removed_attachments(&mut self, ids: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM removed_attachments WHERE id = ?1", params![id])?;
        }
        tx.commit()
    }

    /// Orderings this device has changed and the server has not acknowledged.
    ///
    /// Uses the same three-state machine as `pending_sync` for the same reason: a reorder
    /// landing while a push is in flight must survive the acknowledgement rather than be
    /// cleared with the batch that did not contain it.
    pub fn claim_pending_positions(&mut self) -> Result<Vec<StashPosition>> {
        self.conn.execute(
            "UPDATE stashes SET pending_position = 2 WHERE pending_position > 0",
            [],
        )?;

        let mut stmt = self.conn.prepare(
            "SELECT id, position, position_updated_at FROM stashes WHERE pending_position = 2",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(StashPosition {
                id: row.get(0)?,
                position: row.get(1)?,
                position_updated_at: row.get(2)?,
            })
        })?;

        rows.collect()
    }

    /// Clear the in-flight flag for orderings the server accepted.
    ///
    /// `latest` is the latest time an ordering may carry. A clock that was ahead stamped its
    /// own with one that every other device's stays behind.
    pub fn mark_positions_synced(&mut self, ids: &[String], latest: u64) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }

        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute(
                "UPDATE stashes SET pending_position = 0, \
                 position_updated_at = MIN(position_updated_at, ?2) \
                 WHERE id = ?1 AND pending_position = 2",
                params![id, latest],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Apply orderings received from other devices.
    ///
    /// Writes nothing but the position: content, `updated_at` and `pending_sync` are left
    /// exactly as they are, which is the whole point of giving order its own channel. An
    /// incoming ordering older than the local one is ignored, so a device that reordered
    /// more recently keeps its arrangement. Unless it did so with a clock that is ahead: an
    /// ordering later than `latest` cannot be, and gives way to every other.
    pub fn import_positions(&mut self, positions: &[StashPosition], latest: u64) -> Result<usize> {
        if positions.is_empty() {
            return Ok(0);
        }

        let tx = self.conn.transaction()?;
        let mut applied = 0usize;
        for entry in positions {
            applied += tx.execute(
                "UPDATE stashes SET position = ?2, position_updated_at = ?3 \
                 WHERE id = ?1 AND (position_updated_at < ?3 OR position_updated_at > ?4)",
                params![entry.id, entry.position, entry.position_updated_at, latest],
            )?;
        }
        tx.commit()?;
        Ok(applied)
    }

    pub fn get_contexts_for_sync(&mut self) -> Result<Vec<Context>> {
        self.load_contexts_for_sync_where("")
    }

    /// Shared loader for the context sync payload. `filter` is a trusted, hard-coded SQL
    /// fragment - never caller input.
    fn load_contexts_for_sync_where(&mut self, filter: &str) -> Result<Vec<Context>> {
        let sql = format!(
            "SELECT id, name, rules, last_used, updated_at, deleted, description FROM contexts {}",
            filter
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            let rules_json: String = row.get(2)?;
            let deleted_int: i32 = row.get(5)?;
            Ok(Context {
                id: row.get(0)?,
                name: row.get(1)?,
                rules: serde_json::from_str(&rules_json).unwrap_or_default(),
                last_used: row.get(3)?,
                updated_at: row.get(4)?,
                deleted: deleted_int != 0,
                description: row.get(6)?,
            })
        })?;

        let mut contexts = Vec::new();
        for r in rows {
            contexts.push(r?);
        }
        Ok(contexts)
    }

    /// Apply stashes received from the server. They arrive already in sync, so they are
    /// written with `pending_sync = 0` and their server timestamp preserved.
    ///
    /// Returns the stashes that are deleted now and had files, so the caller can remove them.
    pub fn import_stashes(&mut self, stashes: &Vec<StashItem>) -> Result<Vec<String>> {
        self.write_stashes(stashes, WriteOrigin::SyncImport)?;
        self.release_deleted_files()
    }

    /// Write stashes the user brought in from a file.
    ///
    /// Unlike [`import_stashes`](Self::import_stashes) these are new records on this
    /// device that the server has never seen, so they are stamped now and left pending -
    /// otherwise an imported context would sit locally and never reach the cloud.
    pub fn insert_local_stashes(&mut self, stashes: &Vec<StashItem>) -> Result<()> {
        self.write_stashes(stashes, WriteOrigin::LocalEdit)
    }

    fn write_stashes(&mut self, stashes: &Vec<StashItem>, origin: WriteOrigin) -> Result<()> {
        let pending = match origin {
            WriteOrigin::SyncImport => 0,
            WriteOrigin::LocalEdit => 1,
        };
        let tx = self.conn.transaction()?;
        for stash in stashes {
            // These ids become cache directory names, and they come from the server, another
            // device or an imported file. One that is not a UUID is dropped here, at the
            // door, so nothing downstream ever has to wonder: see `ids`.
            if !crate::ids::is_record_id(&stash.id) || !crate::ids::is_context_id(&stash.context_id)
            {
                log::warn!("Skipping a stash with a malformed id");
                continue;
            }

            // Paths, so for the same reason as an attachment's below never from sync.
            let files_json = match origin {
                WriteOrigin::SyncImport => "[]".to_string(),
                WriteOrigin::LocalEdit => serde_json::to_string(&stash.files).unwrap_or_default(),
            };

            let existing_pos = read_position(&tx, &stash.id)?;

            let final_pos = match existing_pos {
                Some(p) => p,
                None => next_position_at_end(&tx)?,
            };

            // A row this device just created owns an ordering no other device has seen.
            // Queue it on the position channel or the record syncs while its place in the
            // queue does not, which is why a stash added at the top of one device's list
            // turned up at the bottom of every other one.
            let position_stamp = placement_stamp(origin, existing_pos, final_pos);

            // The row stays as it is when the user has the newer version of it - but its
            // attachments below are still taken, since one arriving from another device does
            // not make the text any newer.
            let keep_local = origin == WriteOrigin::SyncImport
                && local_copy_wins(&tx, "stashes", &stash.id, stash.updated_at)?;
            if !keep_local {
                tx.execute(
                    STASH_UPSERT_SQL,
                    params![
                        stash.id,
                        stash.context_id,
                        stash.content,
                        stash.enhanced_content,
                        files_json,
                        canonical(&stash.created_at),
                        stash.completed,
                        canonical_opt(stash.completed_at.as_deref()),
                        final_pos,
                        // Server-supplied value preserved verbatim on a sync import; stamped
                        // now for a local one.
                        origin.stamp(stash.updated_at),
                        if stash.deleted { 1 } else { 0 },
                        pending,
                        position_stamp,
                        if position_stamp > 0 { 1 } else { 0 }
                    ],
                )?;
            }

            for att in &stash.attachments {
                // An attachment hangs off this stash and nowhere else, and its id names the
                // partial file a download writes.
                // An empty `stash_id` means the parent below; any other one must match it.
                if !crate::ids::is_record_id(&att.id)
                    || !(att.stash_id.is_empty() || att.stash_id == stash.id)
                {
                    log::warn!("Skipping an attachment with a malformed id");
                    continue;
                }
                match origin {
                    // Taken out here while the request was running: the server does not know
                    // yet, and its answer must not bring the attachment back.
                    WriteOrigin::SyncImport => {
                        if stash_ops::was_removed(&tx, &att.id)? {
                            continue;
                        }
                    }
                    WriteOrigin::LocalEdit => {
                        tx.execute(
                            "DELETE FROM removed_attachments WHERE id = ?1",
                            params![att.id],
                        )?;
                    }
                }
                tx.execute(
                    // Never blank an existing local path: the server has no concept of a
                    // local file_path and always sends it empty, so an incoming empty
                    // value means "unknown", not "cleared".
                    "INSERT INTO attachments (id, stash_id, file_path, file_name, file_size, mime_type, syntax, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(id) DO UPDATE SET stash_id=excluded.stash_id, file_path=CASE WHEN TRIM(excluded.file_path)='' THEN attachments.file_path ELSE excluded.file_path END, file_name=excluded.file_name, file_size=excluded.file_size, mime_type=excluded.mime_type, syntax=excluded.syntax",
                    params![
                        att.id,
                        stash.id,
                        // A path is only ever this device's own. One arriving through sync
                        // could name any file the user can read, and the upload pass would
                        // send it to the server, so a sync import never records one.
                        match origin {
                            WriteOrigin::SyncImport => "",
                            WriteOrigin::LocalEdit => att.file_path.as_str(),
                        },
                        att.file_name,
                        att.file_size,
                        att.mime_type,
                        att.syntax,
                        canonical(&att.created_at)
                    ]
                )?;
            }
        }
        tx.commit()?;
        // A pulled stash can name a context this device has deleted, or never had.
        self.file_under_existing_contexts()?;
        Ok(())
    }

    pub fn save_stash(
        &mut self,
        stash: &StashItem,
        position: Option<f64>,
        origin: WriteOrigin,
    ) -> Result<()> {
        let files_json = serde_json::to_string(&stash.files).unwrap_or_default();

        // An explicit `position` is a deliberate placement - a new stash going to the top
        // or the bottom, or a completed one moving there. Without one the row keeps the
        // ordering it already has, and a brand new row lands at the end.
        let tx = self.conn.transaction()?;
        let existing_pos = read_position(&tx, &stash.id)?;

        let final_pos = match (position, existing_pos) {
            (Some(p), _) => p,
            (None, Some(p)) => p,
            (None, None) => next_position_at_end(&tx)?,
        };

        // Placing a row locally has to travel, and on its own channel: order carried on
        // the record would let a move overwrite text edited on another device.
        let position_stamp = placement_stamp(origin, existing_pos, final_pos);

        tx.execute(
            STASH_UPSERT_SQL,
            params![
                stash.id,
                stash.context_id,
                stash.content,
                stash.enhanced_content,
                files_json,
                canonical(&stash.created_at),
                stash.completed,
                canonical_opt(stash.completed_at.as_deref()),
                final_pos,
                origin.stamp(stash.updated_at),
                if stash.deleted { 1 } else { 0 },
                // A local edit still needs pushing; data that just came from the server
                // is already in sync by definition.
                if origin == WriteOrigin::LocalEdit {
                    1
                } else {
                    0
                },
                position_stamp,
                if position_stamp > 0 { 1 } else { 0 }
            ],
        )?;

        // UPSERT attachments (crucial for new stashes where save_asset might have failed FK)
        for att in &stash.attachments {
            tx.execute(
                // Never blank an existing local path: the server has no concept of a
                    // local file_path and always sends it empty, so an incoming empty
                    // value means "unknown", not "cleared".
                    "INSERT INTO attachments (id, stash_id, file_path, file_name, file_size, mime_type, syntax, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(id) DO UPDATE SET stash_id=excluded.stash_id, file_path=CASE WHEN TRIM(excluded.file_path)='' THEN attachments.file_path ELSE excluded.file_path END, file_name=excluded.file_name, file_size=excluded.file_size, mime_type=excluded.mime_type, syntax=excluded.syntax",
                params![
                    att.id,
                    stash.id,
                    att.file_path,
                    att.file_name,
                    att.file_size,
                    att.mime_type,
                    att.syntax,
                    canonical(&att.created_at)
                ]
            )?;
        }

        tx.commit()
    }

    /// Delete stashes. The rows stay, so that other devices hear about it.
    ///
    /// Their attachments stop naming a file, because the caller removes the files next. Left
    /// as they were, the upload retried a file that was gone on every sync.
    pub fn delete_stashes(&mut self, ids: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute(
                &format!(
                    "UPDATE stashes SET deleted = 1, updated_at = {}, pending_sync = 1 \
                     WHERE id = :id AND deleted = 0",
                    NEXT_VERSION
                ),
                rusqlite::named_params! { ":id": id, ":now": now_ts() },
            )?;
            tx.execute(
                "UPDATE attachments SET file_path = '' WHERE stash_id = ?1",
                params![id],
            )?;
        }
        tx.commit()
    }

    /// Persist a new ordering: `ids`, first to last.
    ///
    /// Deliberately leaves `updated_at` and `pending_sync` alone. Stamping them made a
    /// reorder look like a content edit: the whole record went to the server, and because
    /// Last-Write-Wins resolves per record, a reorder carrying stale text could win
    /// against - and destroy - an edit made on another device. Order now travels on
    /// `position_updated_at` / `pending_position`, where it cannot touch content.
    ///
    /// Only rows whose position actually changes are stamped, so re-persisting an
    /// unchanged list is free and does not queue a pointless push.
    pub fn update_stash_positions(&mut self, ids: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        let now = now_ts();
        for (i, id) in ids.iter().enumerate() {
            let pos = i as f64;
            tx.execute(
                "UPDATE stashes SET position = ?2, pending_position = 1, \
                  position_updated_at = MAX(?3, COALESCE(position_updated_at, 0) + 1) \
                  WHERE id = ?1 AND position IS NOT ?2",
                params![id, pos, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Mark everything still open in a context as completed. Returns how many there were.
    pub fn complete_open_stashes(&mut self, context_id: &str) -> Result<usize> {
        self.conn.execute(
            &format!(
                "UPDATE stashes SET completed = 1, completed_at = :at, updated_at = {}, \
                 pending_sync = 1 WHERE completed = 0 AND deleted = 0 AND context_id = :context",
                NEXT_VERSION
            ),
            rusqlite::named_params! {
                ":context": context_id,
                ":at": crate::time::now_iso(),
                ":now": now_ts(),
            },
        )
    }
}

/// Whether the row already here must not be replaced by a version from the server.
///
/// The sync compares versions too, but against what it read before the request went out. The
/// user can edit a record while that request is running, and the reply would then overwrite
/// the edit and mark it as synced, so it was gone here and never sent anywhere. Only this
/// check, inside the transaction that writes, sees the row as it is now.
///
/// Within one second the timestamps cannot tell the two apart, and then a row with changes
/// still to push is the one that would be lost.
fn local_copy_wins(
    conn: &Connection,
    table: &str,
    id: &str,
    incoming: Option<u64>,
) -> Result<bool> {
    let Some(incoming) = incoming else {
        return Ok(false);
    };
    let local: Option<(u64, i64)> = conn
        .query_row(
            &format!(
                "SELECT COALESCE(updated_at, 0), COALESCE(pending_sync, 0) FROM {} WHERE id = ?1",
                table
            ),
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(local.is_some_and(|(updated_at, pending)| {
        updated_at > incoming || (updated_at == incoming && pending > 0)
    }))
}

/// The ordering currently stored for a stash, or `None` when the row is new.
///
/// Read as an `Option` on purpose: the column is nullable, and rows written before
/// ordering existed carry a NULL there.
fn read_position(conn: &Connection, id: &str) -> Result<Option<f64>> {
    Ok(conn
        .query_row(
            "SELECT position FROM stashes WHERE id = ?1",
            params![id],
            |row| row.get::<_, Option<f64>>(0),
        )
        .optional()?
        .flatten())
}

/// The ordering that puts a new row after everything still in the queue.
pub(crate) fn next_position_at_end(conn: &Connection) -> Result<f64> {
    // MAX() over no matching rows yields one NULL row rather than no rows, so the column
    // has to be read as an Option - reading it as an f64 made creating a stash fail
    // outright once every existing one had been deleted.
    let max_pos: Option<f64> = conn.query_row(
        "SELECT MAX(position) FROM stashes WHERE deleted = 0",
        [],
        |row| row.get(0),
    )?;
    Ok(max_pos.unwrap_or(0.0) + 1.0)
}

/// The `position_updated_at` to write for a stash landing at `final_pos`.
///
/// Zero means "this write did not decide the ordering", which leaves both the stored
/// position state and its pending flag alone. Data arriving from the server never claims
/// a placement: its ordering travels on the position channel, and echoing it back would
/// have this device overwrite the sender's own arrangement.
fn placement_stamp(origin: WriteOrigin, existing_pos: Option<f64>, final_pos: f64) -> u64 {
    if origin == WriteOrigin::LocalEdit && existing_pos != Some(final_pos) {
        now_ts()
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// For orderings whose time is not what the test is about.
    const ANY_TIME: u64 = i64::MAX as u64;
    use rusqlite::Connection;

    /// Helper to create an in-memory test database
    fn create_test_db() -> DbManager {
        let conn = Connection::open_in_memory().expect("Failed to create in-memory database");
        let manager = DbManager { conn };
        manager.init_tables().expect("Failed to initialize tables");
        manager
    }

    #[test]
    fn timestamps_written_before_temporal_are_rewritten_once() {
        let db = create_test_db();
        // As the old writers left them: chrono from the backend, Date from the frontend.
        db.conn
            .execute_batch(
                "PRAGMA user_version = 0;
                 INSERT INTO contexts (id, name, rules, last_used, updated_at)
                     VALUES ('c1', 'Work', '[]', '2026-08-22T10:00:00.5+00:00', 1);
                 INSERT INTO stashes (id, context_id, content, files, created_at, completed, completed_at)
                     VALUES ('s1', 'c1', 'x', '[]', '2026-08-22T10:00:00.123Z', 1, 'not a date');
                 INSERT INTO attachments (id, stash_id, file_path, file_name, file_size, created_at)
                     VALUES ('a1', 's1', '', 'f.txt', 1, '2026-08-22 10:00:00');",
            )
            .unwrap();

        db.canonicalize_timestamps().unwrap();

        let read = |sql: &str| -> String { db.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(
            read("SELECT last_used FROM contexts WHERE id = 'c1'"),
            "2026-08-22T10:00:00.500000000Z"
        );
        assert_eq!(
            read("SELECT created_at FROM stashes WHERE id = 's1'"),
            "2026-08-22T10:00:00.123000000Z"
        );
        assert_eq!(
            read("SELECT created_at FROM attachments WHERE id = 'a1'"),
            "2026-08-22T10:00:00.000000000Z"
        );
        // Unreadable is kept, not replaced with a made-up time.
        assert_eq!(
            read("SELECT completed_at FROM stashes WHERE id = 's1'"),
            "not a date"
        );

        // And it does not run a second time.
        db.conn
            .execute(
                "UPDATE contexts SET last_used = '2026-08-22T10:00:00Z' WHERE id = 'c1'",
                [],
            )
            .unwrap();
        db.canonicalize_timestamps().unwrap();
        assert_eq!(
            read("SELECT last_used FROM contexts WHERE id = 'c1'"),
            "2026-08-22T10:00:00Z"
        );
    }

    #[test]
    fn writers_store_the_canonical_format_whatever_they_are_handed() {
        let mut db = create_test_db();
        let mut ctx = Context {
            id: "c-fmt".to_string(),
            name: "Fmt".to_string(),
            rules: vec![],
            last_used: Some("2026-08-22T12:00:00+02:00".to_string()),
            updated_at: None,
            description: None,
            deleted: false,
        };
        db.save_context(&ctx, WriteOrigin::LocalEdit).unwrap();
        let stored: String = db
            .conn
            .query_row(
                "SELECT last_used FROM contexts WHERE id = 'c-fmt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, "2026-08-22T10:00:00.000000000Z");

        ctx.last_used = None;
        db.save_context(&ctx, WriteOrigin::LocalEdit).unwrap();
    }

    /// Two attachments sharing one file, as the name-collision bug left them: one
    /// uploaded row whose size matches the surviving file, and one that does not.
    fn seed_shared_path(db: &DbManager, path: &str, sizes: &[(&str, i64, Option<i64>)]) {
        db.conn
            .execute(
                "INSERT INTO stashes (id, context_id, content, files, created_at, completed) \
                 VALUES ('s-dup', 'default', 'dup', '[]', '2026-08-29T00:00:00Z', 0)",
                [],
            )
            .unwrap();

        for (id, size, uploaded) in sizes {
            db.conn
                .execute(
                    "INSERT INTO attachments (id, stash_id, file_path, file_name, file_size, created_at, uploaded_at) \
                     VALUES (?1, 's-dup', ?2, 'image.png', ?3, '2026-08-29T00:00:00Z', ?4)",
                    params![id, path, size, uploaded],
                )
                .unwrap();
        }
    }

    fn recorded_size(db: &DbManager, id: &str) -> i64 {
        db.conn
            .query_row(
                "SELECT file_size FROM attachments WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn a_row_sharing_a_file_is_corrected_to_the_size_on_disk() {
        // The clobbered row declared 171375 bytes while the file it pointed at held
        // 441450, and that declaration is what the cloud rejected on every retry.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("image.png");
        std::fs::write(&file, vec![0u8; 441450]).unwrap();
        let path = file.to_string_lossy().into_owned();

        let db = create_test_db();
        seed_shared_path(
            &db,
            &path,
            &[("att-stale", 171375, None), ("att-live", 441450, Some(123))],
        );

        db.reconcile_colliding_attachment_sizes();

        assert_eq!(
            recorded_size(&db, "att-stale"),
            441450,
            "the row must describe the file it actually resolves to"
        );
    }

    #[test]
    fn an_already_uploaded_row_is_left_alone() {
        // Its bytes are published and the cloud copy is authoritative, so rewriting the
        // size here would only push a figure that disagrees with the stored object.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("image.png");
        std::fs::write(&file, vec![0u8; 500]).unwrap();
        let path = file.to_string_lossy().into_owned();

        let db = create_test_db();
        seed_shared_path(
            &db,
            &path,
            &[("att-pending", 10, None), ("att-uploaded", 20, Some(123))],
        );

        db.reconcile_colliding_attachment_sizes();

        assert_eq!(recorded_size(&db, "att-pending"), 500);
        assert_eq!(recorded_size(&db, "att-uploaded"), 20);
    }

    #[test]
    fn a_path_used_by_only_one_row_is_never_touched() {
        // The repair exists for collisions. A single row whose size drifted for some other
        // reason is the upload path's business, not something to rewrite at startup.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("solo.png");
        std::fs::write(&file, vec![0u8; 999]).unwrap();
        let path = file.to_string_lossy().into_owned();

        let db = create_test_db();
        seed_shared_path(&db, &path, &[("att-solo", 1, None)]);

        db.reconcile_colliding_attachment_sizes();

        assert_eq!(recorded_size(&db, "att-solo"), 1);
    }

    #[test]
    fn a_missing_file_is_skipped_rather_than_zeroed() {
        // Deleting a stash removes its cache folder and leaves the rows behind. Recording
        // those as 0 bytes would be a lie the upload path then has to undo.
        let db = create_test_db();
        seed_shared_path(
            &db,
            "/nowhere/at/all/image.png",
            &[("att-a", 111, None), ("att-b", 222, None)],
        );

        db.reconcile_colliding_attachment_sizes();

        assert_eq!(recorded_size(&db, "att-a"), 111);
        assert_eq!(recorded_size(&db, "att-b"), 222);
    }

    #[test]
    fn test_default_context_creation() {
        let db = create_test_db();

        // Default context should be created automatically
        let contexts = db.get_contexts().expect("Failed to get contexts");
        assert!(!contexts.is_empty(), "Should have at least default context");

        let default_ctx = contexts.iter().find(|c| c.id == "default");
        assert!(default_ctx.is_some(), "Default context should exist");
        assert_eq!(default_ctx.unwrap().name, "Default");
    }

    fn plain_context(id: &str, deleted: bool) -> Context {
        Context {
            id: id.to_string(),
            name: id.to_string(),
            description: None,
            rules: vec![],
            last_used: None,
            updated_at: Some(1),
            deleted,
        }
    }

    fn insert_raw_stash(db: &DbManager, id: &str, context_id: Option<&str>) {
        db.conn
            .execute(
                "INSERT INTO stashes (id, context_id, content, files, created_at, completed, deleted) \
                 VALUES (?1, ?2, 'x', '[]', '2026-09-27T00:00:00Z', 0, 0)",
                params![id, context_id],
            )
            .unwrap();
    }

    /// (context_id, deleted) as stored.
    fn stored(db: &DbManager, id: &str) -> (String, bool) {
        db.conn
            .query_row(
                "SELECT context_id, deleted FROM stashes WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get::<_, i32>(1)? != 0)),
            )
            .unwrap()
    }

    #[test]
    fn a_stash_without_a_known_context_lands_in_the_default_one() {
        let db = create_test_db();
        // Planted the way older builds wrote them, with the guard lifted.
        db.conn
            .execute_batch(
                "DROP TRIGGER stashes_context_required_on_insert; \
                 DROP TRIGGER stashes_context_required_on_update;",
            )
            .unwrap();
        insert_raw_stash(&db, "s-null", None);
        insert_raw_stash(&db, "s-empty", Some(""));
        insert_raw_stash(&db, "s-unknown", Some("never-synced"));

        let deleted = db.enforce_context_rules().unwrap();

        assert!(deleted.is_empty(), "nothing here is in a deleted context");
        for id in ["s-null", "s-empty", "s-unknown"] {
            assert_eq!(stored(&db, id), ("default".to_string(), false), "{}", id);
        }
    }

    #[test]
    fn deleting_a_context_deletes_its_stashes() {
        let mut db = create_test_db();
        db.save_context(
            &plain_context("00000000-0000-4000-8000-00000000c0de", false),
            WriteOrigin::LocalEdit,
        )
        .unwrap();
        insert_raw_stash(
            &db,
            "00000000-0000-4000-8000-0000000000a1",
            Some("00000000-0000-4000-8000-00000000c0de"),
        );
        insert_raw_stash(&db, "s-default", Some("default"));

        let deleted = db
            .delete_context("00000000-0000-4000-8000-00000000c0de")
            .unwrap();

        assert_eq!(
            deleted,
            vec!["00000000-0000-4000-8000-0000000000a1".to_string()]
        );
        assert_eq!(
            stored(&db, "00000000-0000-4000-8000-0000000000a1"),
            ("00000000-0000-4000-8000-00000000c0de".to_string(), true)
        );
        assert_eq!(stored(&db, "s-default"), ("default".to_string(), false));
        let pending: i32 = db
            .conn
            .query_row(
                "SELECT pending_sync FROM stashes WHERE id = '00000000-0000-4000-8000-0000000000a1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1, "the deletion has to reach the cloud");
    }

    #[test]
    fn a_context_deleted_on_another_device_takes_its_stashes_here_too() {
        let mut db = create_test_db();
        db.import_contexts(&[plain_context("00000000-0000-4000-8000-00000000c0de", false)])
            .unwrap();
        insert_raw_stash(
            &db,
            "00000000-0000-4000-8000-0000000000a1",
            Some("00000000-0000-4000-8000-00000000c0de"),
        );

        let deleted = db
            .import_contexts(&[plain_context("00000000-0000-4000-8000-00000000c0de", true)])
            .unwrap();

        assert_eq!(deleted.len(), 1);
        assert!(
            stored(&db, "00000000-0000-4000-8000-0000000000a1").1,
            "a stash in a deleted context is deleted"
        );
    }

    #[test]
    fn the_default_context_survives_a_tombstone_from_the_server() {
        let mut db = create_test_db();
        insert_raw_stash(&db, "s-default", Some("default"));

        db.import_contexts(&[plain_context("default", true)])
            .unwrap();

        assert!(db
            .get_contexts()
            .unwrap()
            .iter()
            .any(|c| c.id == "default" && !c.deleted));
        assert!(!stored(&db, "s-default").1);
    }

    #[test]
    fn the_database_refuses_a_stash_without_a_context() {
        let db = create_test_db();
        let insert = db.conn.execute(
            "INSERT INTO stashes (id, context_id, content, files, created_at) \
             VALUES ('s-raw', NULL, 'x', '[]', '2026-09-27T00:00:00Z')",
            [],
        );
        assert!(insert.is_err());

        insert_raw_stash(&db, "s-raw", Some("default"));
        let update = db.conn.execute(
            "UPDATE stashes SET context_id = NULL WHERE id = 's-raw'",
            [],
        );
        assert!(update.is_err());
    }

    #[test]
    fn a_stash_from_ipc_without_a_context_reads_as_the_default_one() {
        for payload in [
            r#"{"id":"a","content":"x","createdAt":"t"}"#,
            r#"{"id":"a","content":"x","createdAt":"t","contextId":null}"#,
            r#"{"id":"a","content":"x","createdAt":"t","contextId":""}"#,
        ] {
            let stash: StashItem = serde_json::from_str(payload).unwrap();
            assert_eq!(stash.context_id, "default", "{}", payload);
        }
    }

    #[test]
    fn test_save_and_get_context() {
        let mut db = create_test_db();

        let test_context = Context {
            id: "test-project".to_string(),
            name: "Test Project".to_string(),
            rules: vec![ContextRule {
                rule_type: "process".to_string(),
                value: "code".to_string(),
                match_type: "exact".to_string(),
                match_case: false,
                use_regex: false,
            }],
            last_used: Some(crate::time::now_iso()),
            description: Some("Test description".to_string()),
            updated_at: None,
            deleted: false,
        };

        db.save_context(&test_context, WriteOrigin::LocalEdit)
            .expect("Failed to save context");

        let contexts = db.get_contexts().expect("Failed to get contexts");
        let saved = contexts.iter().find(|c| c.id == "test-project");

        assert!(saved.is_some(), "Context should be saved");
        assert_eq!(saved.unwrap().name, "Test Project");
        assert_eq!(
            saved.unwrap().description,
            Some("Test description".to_string())
        );
    }

    #[test]
    fn test_default_context_protection() {
        let mut db = create_test_db();

        // Try to rename default context
        let modified_default = Context {
            id: "default".to_string(),
            name: "Modified Name".to_string(), // Should be ignored
            rules: vec![],
            last_used: None,
            description: None,
            updated_at: None,
            deleted: false,
        };

        db.save_context(&modified_default, WriteOrigin::LocalEdit)
            .expect("Save should succeed");

        let contexts = db.get_contexts().expect("Failed to get contexts");
        let default = contexts.iter().find(|c| c.id == "default").unwrap();

        // Name should still be "Default", protected from modification
        assert_eq!(
            default.name, "Default",
            "Default context name should be protected"
        );
    }

    /// The attachment queries are joined against the stash set now, rather than reading
    /// the whole table. `claim_pending_stashes` reuses that join with a
    /// `WHERE pending_sync = 2` fragment, so this also guards against the column name
    /// becoming ambiguous if `pending_sync` is ever added to `attachments`.
    #[test]
    fn a_sync_payload_carries_only_its_own_attachments() {
        let mut db = create_test_db();

        let with_file = StashItem {
            id: "s-with".to_string(),
            context_id: "default".to_string(),
            content: "has an attachment".to_string(),
            enhanced_content: None,
            files: vec![],
            attachments: vec![Attachment {
                id: "att-1".to_string(),
                stash_id: "s-with".to_string(),
                file_path: "/cache/default/s-with/shot.png".to_string(),
                file_name: "shot.png".to_string(),
                file_size: 10,
                mime_type: Some("image/png".to_string()),
                syntax: None,
                created_at: crate::time::now_iso(),
            }],
            created_at: crate::time::now_iso(),
            completed: false,
            completed_at: None,
            updated_at: None,
            deleted: false,
        };

        let without_file = StashItem {
            id: "s-without".to_string(),
            content: "no attachment".to_string(),
            attachments: vec![],
            ..with_file.clone()
        };

        db.save_stash(&with_file, None, WriteOrigin::LocalEdit)
            .expect("Failed to save stash with attachment");
        db.save_stash(&without_file, None, WriteOrigin::LocalEdit)
            .expect("Failed to save stash without attachment");

        // The queue view assigns the attachment to its own stash and nobody else's.
        let stashes = db.get_stashes().expect("Failed to get stashes");
        let with = stashes
            .iter()
            .find(|s| s.id == "s-with")
            .expect("missing s-with");
        let without = stashes
            .iter()
            .find(|s| s.id == "s-without")
            .expect("missing s-without");
        assert_eq!(with.attachments.len(), 1);
        assert_eq!(with.attachments[0].id, "att-1");
        assert!(without.attachments.is_empty());

        // The incremental push path runs the same join with a filter fragment. It must
        // execute (no ambiguous column) and still carry the attachment.
        let pending = db
            .claim_pending_stashes()
            .expect("claim_pending_stashes failed");
        let claimed = pending
            .iter()
            .find(|s| s.id == "s-with")
            .expect("s-with should be pending");
        assert_eq!(claimed.attachments.len(), 1);

        // And the full sync payload agrees.
        let all = db
            .get_stashes_for_sync()
            .expect("get_stashes_for_sync failed");
        let synced = all
            .iter()
            .find(|s| s.id == "s-with")
            .expect("missing s-with");
        assert_eq!(synced.attachments.len(), 1);
    }

    #[test]
    fn test_save_and_get_stash() {
        let mut db = create_test_db();

        let stash = StashItem {
            id: "test-stash-1".to_string(),
            context_id: "default".to_string(),
            content: "Test stash content".to_string(),
            enhanced_content: None,
            files: vec![],
            attachments: vec![],
            created_at: crate::time::now_iso(),
            completed: false,
            completed_at: None,
            updated_at: None,
            deleted: false,
        };

        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("Failed to save stash");

        let stashes = db.get_stashes().expect("Failed to get stashes");
        let saved = stashes.iter().find(|s| s.id == "test-stash-1");

        assert!(saved.is_some(), "Stash should be saved");
        assert_eq!(saved.unwrap().content, "Test stash content");
        assert!(!saved.unwrap().completed);
    }

    #[test]
    fn test_delete_stash() {
        let mut db = create_test_db();

        let stash = StashItem {
            id: "stash-to-delete".to_string(),
            context_id: "default".to_string(),
            content: "Will be deleted".to_string(),
            enhanced_content: None,
            files: vec![],
            attachments: vec![],
            created_at: crate::time::now_iso(),
            completed: false,
            completed_at: None,
            updated_at: None,
            deleted: false,
        };

        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("Failed to save stash");
        db.delete_stashes(&["stash-to-delete".to_string()])
            .expect("Failed to delete stash");

        let stashes = db.get_stashes().expect("Failed to get stashes");
        let deleted = stashes.iter().find(|s| s.id == "stash-to-delete");

        assert!(deleted.is_none(), "Stash should be soft-deleted");
    }

    #[test]
    fn test_stash_positioning() {
        let mut db = create_test_db();

        let stash1 = StashItem {
            id: "pos-1".to_string(),
            context_id: "default".to_string(),
            content: "First".to_string(),
            enhanced_content: None,
            files: vec![],
            attachments: vec![],
            created_at: crate::time::now_iso(),
            completed: false,
            completed_at: None,
            updated_at: None,
            deleted: false,
        };

        let stash2 = StashItem {
            id: "pos-2".to_string(),
            context_id: "default".to_string(),
            content: "Second".to_string(),
            enhanced_content: None,
            files: vec![],
            attachments: vec![],
            created_at: crate::time::now_iso(),
            completed: false,
            completed_at: None,
            updated_at: None,
            deleted: false,
        };

        // Save without explicit position (should append)
        db.save_stash(&stash1, None, WriteOrigin::LocalEdit)
            .expect("Failed to save stash1");
        db.save_stash(&stash2, None, WriteOrigin::LocalEdit)
            .expect("Failed to save stash2");

        let stashes = db.get_stashes().expect("Failed to get stashes");

        // Should be ordered by position
        let pos1_idx = stashes.iter().position(|s| s.id == "pos-1");
        let pos2_idx = stashes.iter().position(|s| s.id == "pos-2");

        assert!(
            pos1_idx.is_some() && pos2_idx.is_some(),
            "Both stashes should exist"
        );
        assert!(
            pos1_idx.unwrap() < pos2_idx.unwrap(),
            "Stashes should be in insertion order"
        );
    }

    #[test]
    fn test_migrate_v1_files_to_attachments() {
        let db = create_test_db();

        // Create a temporary file to test migration
        let temp_dir = tempfile::tempdir().expect("Failed to create temp dir");
        let file_path = temp_dir.path().join("test_file.txt");
        std::fs::write(&file_path, "test file content").expect("Failed to write test file");

        // Manually insert a stash with "v1" style files
        let stash_id = "v1-stash".to_string();
        let files_json = format!(
            "[\"{}\"]",
            file_path.to_string_lossy().replace("\\", "\\\\")
        );
        let now = crate::time::now_iso();

        db.conn.execute(
            "INSERT INTO stashes (id, context_id, content, files, created_at, completed, position, updated_at) VALUES (?1, 'default', 'v1 content', ?2, ?3, 0, 1.0, ?4)",
            params![stash_id, files_json, now, now_ts()],
        ).expect("Failed to insert v1 stash");

        // Verify it was inserted
        let files_check: String = db
            .conn
            .query_row(
                "SELECT files FROM stashes WHERE id = 'v1-stash'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(files_check, files_json);

        // Run migration
        db.migrate_v1_files_to_attachments()
            .expect("Migration failed");

        // Check if files column is cleared
        let files_after: String = db
            .conn
            .query_row(
                "SELECT files FROM stashes WHERE id = 'v1-stash'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(files_after, "[]");

        // Check if attachments were created
        let count: i32 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM attachments WHERE stash_id = 'v1-stash'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "Should have 1 attachment after migration");
    }

    /// Build a stash carrying an explicit `updated_at`, as the UI does when it spreads
    /// a loaded stash back into the object it saves.
    #[test]
    fn reordering_does_not_touch_the_record_or_its_timestamp() {
        // The regression guard for a data-loss path. Reordering used to stamp updated_at
        // and pending_sync, which made a cosmetic move indistinguishable from a content
        // edit: the whole record was pushed, and per-record Last-Write-Wins let a reorder
        // carrying stale text beat - and destroy - an edit made on another device.
        let mut db = create_test_db();

        let stash = stash_with_updated_at("s-move", "important text", Some(1_000));
        db.save_stash(&stash, Some(0.0), WriteOrigin::SyncImport)
            .expect("save should succeed");

        let before: (u64, i64) = db
            .conn
            .query_row(
                "SELECT updated_at, pending_sync FROM stashes WHERE id = 's-move'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("row should exist");

        let reordered = ["other".to_string(), "s-move".to_string()];
        db.update_stash_positions(&reordered)
            .expect("reorder should succeed");

        let after: (u64, i64, f64, i64) = db
            .conn
            .query_row(
                "SELECT updated_at, pending_sync, position, pending_position \
                 FROM stashes WHERE id = 's-move'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("row should exist");

        assert_eq!(
            after.0, before.0,
            "a reorder must not restamp updated_at - that is what let it win against a real edit"
        );
        assert_eq!(
            after.1, before.1,
            "a reorder must not queue the record itself for a push"
        );
        assert_eq!(after.2, 1.0, "the new position must be stored");
        assert_eq!(after.3, 1, "the ordering must be queued on its own channel");
    }

    #[test]
    fn a_new_stash_pushes_the_place_it_was_put() {
        // The regression guard for the bug that made ordering look like it never synced at
        // all: a stash created at the top of one device's queue was pushed as a record but
        // its position never was, so every other device appended it to the bottom.
        let mut db = create_test_db();

        db.save_stash(
            &stash_with_updated_at("s-anchor", "already here", Some(1_000)),
            Some(0.0),
            WriteOrigin::SyncImport,
        )
        .expect("save should succeed");

        // What "New stash position: top" resolves to: one step above the current minimum.
        db.save_stash(
            &stash_with_updated_at("s-top", "newest", None),
            Some(-1.0),
            WriteOrigin::LocalEdit,
        )
        .expect("save should succeed");

        let claimed = db.claim_pending_positions().expect("claim should succeed");

        assert_eq!(
            claimed.len(),
            1,
            "only the stash this device placed should be queued"
        );
        assert_eq!(claimed[0].id, "s-top");
        assert_eq!(
            claimed[0].position, -1.0,
            "the top placement must be the one pushed"
        );
        assert!(
            claimed[0].position_updated_at > 0,
            "the placement needs a clock or the server's last-write-wins check drops it"
        );
    }

    #[test]
    fn a_new_stash_appended_to_the_end_also_pushes_its_place() {
        // "New stash position: bottom" passes no explicit position; the row still lands
        // somewhere the other devices cannot work out for themselves.
        let mut db = create_test_db();

        db.save_stash(
            &stash_with_updated_at("s-new", "content", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save should succeed");

        let claimed = db.claim_pending_positions().expect("claim should succeed");
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, "s-new");
    }

    #[test]
    fn editing_a_stash_does_not_requeue_its_place() {
        // Only a move belongs on the position channel. Re-pushing an unchanged ordering on
        // every edit would let a stale arrangement beat a reorder made elsewhere.
        let mut db = create_test_db();

        db.save_stash(
            &stash_with_updated_at("s-edit", "first draft", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save should succeed");
        db.claim_pending_positions().expect("claim should succeed");
        db.mark_positions_synced(&["s-edit".to_string()], ANY_TIME)
            .expect("acknowledge should succeed");

        db.save_stash(
            &stash_with_updated_at("s-edit", "second draft", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save should succeed");

        let claimed = db.claim_pending_positions().expect("claim should succeed");
        assert!(
            claimed.is_empty(),
            "an edit that left the row where it was must not queue an ordering"
        );
    }

    #[test]
    fn a_stash_from_the_server_never_claims_a_place() {
        // The sending device owns the ordering. Appending an incoming stash locally is a
        // fallback until its real position arrives - pushing that fallback back up would
        // overwrite the arrangement the sender actually made.
        let mut db = create_test_db();

        db.import_stashes(&vec![stash_with_updated_at(
            "00000000-0000-4000-8000-0000000000a2",
            "from elsewhere",
            Some(1_000),
        )])
        .expect("import should succeed");

        let claimed = db.claim_pending_positions().expect("claim should succeed");
        assert!(
            claimed.is_empty(),
            "an imported stash must not push an ordering"
        );

        // And the placeholder ordering must not block the real one from being applied.
        let applied = db
            .import_positions(
                &[StashPosition {
                    id: "00000000-0000-4000-8000-0000000000a2".to_string(),
                    position: -5.0,
                    position_updated_at: 1_500,
                }],
                ANY_TIME,
            )
            .expect("import should succeed");

        assert_eq!(applied, 1);
        let position: f64 = db
            .conn
            .query_row(
                "SELECT position FROM stashes WHERE id = '00000000-0000-4000-8000-0000000000a2'",
                [],
                |r| r.get(0),
            )
            .expect("row should exist");
        assert_eq!(
            position, -5.0,
            "the sender's placement must win over the local append"
        );
    }

    #[test]
    fn a_first_stash_can_be_created_with_the_queue_empty() {
        // MAX(position) over no rows is a NULL, not an empty result. Reading it as an f64
        // made the very first stash after emptying the queue fail to save at all.
        let mut db = create_test_db();

        db.conn
            .execute("DELETE FROM stashes", [])
            .expect("clearing should succeed");

        db.save_stash(
            &stash_with_updated_at("s-first", "content", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("saving the first stash should succeed");

        let position: f64 = db
            .conn
            .query_row(
                "SELECT position FROM stashes WHERE id = 's-first'",
                [],
                |r| r.get(0),
            )
            .expect("row should exist");
        assert_eq!(position, 1.0);
    }

    #[test]
    fn an_unchanged_order_queues_nothing() {
        let mut db = create_test_db();
        let stash = stash_with_updated_at("s-still", "content", Some(1_000));
        db.save_stash(&stash, Some(0.0), WriteOrigin::SyncImport)
            .expect("save should succeed");

        db.update_stash_positions(&["s-still".to_string()])
            .expect("reorder should succeed");

        let pending: i64 = db
            .conn
            .query_row(
                "SELECT pending_position FROM stashes WHERE id = 's-still'",
                [],
                |r| r.get(0),
            )
            .expect("row should exist");

        assert_eq!(
            pending, 0,
            "re-persisting the same order must not push anything"
        );
    }

    #[test]
    fn a_reorder_during_a_push_stays_queued() {
        // Same guarantee the record channel already makes: the acknowledgement clears only
        // what was actually sent, so a move made mid-flight is not silently dropped.
        let mut db = create_test_db();
        db.save_stash(
            &stash_with_updated_at("s-race", "content", Some(1_000)),
            Some(0.0),
            WriteOrigin::SyncImport,
        )
        .expect("save should succeed");

        db.update_stash_positions(&["filler".to_string(), "s-race".to_string()])
            .expect("reorder should succeed");

        let claimed = db.claim_pending_positions().expect("claim should succeed");
        assert_eq!(claimed.len(), 1);

        // The user moves it again while the push is in flight.
        db.update_stash_positions(&["s-race".to_string()])
            .expect("second reorder should succeed");

        db.mark_positions_synced(&["s-race".to_string()], ANY_TIME)
            .expect("ack should succeed");

        let pending: i64 = db
            .conn
            .query_row(
                "SELECT pending_position FROM stashes WHERE id = 's-race'",
                [],
                |r| r.get(0),
            )
            .expect("row should exist");

        assert_eq!(
            pending, 1,
            "the move made during the push must still be waiting to go out"
        );
    }

    fn file_of(db: &DbManager, id: &str) -> String {
        let sql = "SELECT file_path FROM attachments WHERE id = ?1";
        db.conn.query_row(sql, params![id], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_stash_deleted_elsewhere_gives_up_its_files() {
        const NOTE: &str = "00000000-0000-4000-8000-0000000000d1";
        const FILE: &str = "00000000-0000-4000-8000-0000000000d2";
        let mut db = create_test_db();
        let mut stash = stash_with_updated_at(NOTE, "confidential", Some(1_000));
        stash.attachments = vec![Attachment {
            id: FILE.into(),
            stash_id: NOTE.into(),
            file_path: "/cache/default/note/secret.pdf".into(),
            file_name: "secret.pdf".into(),
            file_size: 1,
            mime_type: None,
            syntax: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        }];
        db.save_stash(&stash, None, WriteOrigin::LocalEdit).unwrap();

        stash.deleted = true;
        stash.attachments.clear();
        stash.updated_at = Some(crate::time::now_ts() + 10);
        assert_eq!(db.import_stashes(&vec![stash]).unwrap(), [NOTE]);
        assert_eq!(file_of(&db, FILE), "");
        assert!(db.release_deleted_files().unwrap().is_empty(), "only once");
    }

    #[test]
    fn files_are_found_again_in_a_folder_that_moved() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(cache.join("default/s1")).unwrap();
        std::fs::write(cache.join("default/s1/here.png"), b"x").unwrap();
        let ours = cache.join("default").join("s1").join("ours.png");
        std::fs::write(&ours, b"x").unwrap();

        let db = create_test_db();
        let add = |id: &str, path: &str, uploaded: Option<u64>| {
            db.conn
                .execute(
                    "INSERT INTO attachments \
                     (id, stash_id, file_path, file_name, file_size, created_at, uploaded_at) \
                     VALUES (?1, 's1', ?2, 'x', 1, '2026-01-01T00:00:00Z', ?3)",
                    params![id, path, uploaded],
                )
                .unwrap();
        };
        db.conn
            .execute(
                "INSERT INTO stashes (id, context_id, content, files, created_at) \
                 VALUES ('s1', 'default', '', '[]', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        add("ours", &ours.to_string_lossy(), None);
        add(
            "moved",
            r"C:\Users\before\.stashpad\cache\default\s1\here.png",
            None,
        );
        add(
            "in-the-cloud",
            "/home/before/.stashpad/cache/default/s1/gone.png",
            Some(1),
        );
        add(
            "lost",
            "/home/before/.stashpad/cache/default/s1/lost.png",
            None,
        );
        add("escaping", "/x/../../here.png", None);

        db.adopt_cache(&cache).unwrap();
        assert_eq!(file_of(&db, "ours"), ours.to_string_lossy());
        assert!(Path::new(&file_of(&db, "moved")).starts_with(&cache));
        assert_eq!(file_of(&db, "in-the-cloud"), "", "so that it is fetched");
        assert!(file_of(&db, "lost").ends_with("lost.png"));
        assert_eq!(file_of(&db, "escaping"), "/x/../../here.png");
    }

    #[test]
    fn a_clock_that_is_ahead_does_not_settle_the_order_for_good() {
        const NOW: u64 = 1_800_000_000;
        let latest = NOW + 300;
        let mut db = create_test_db();
        let ids = ["s-ahead".to_string()];
        let stash = stash_with_updated_at(&ids[0], "", Some(1_000));
        db.save_stash(&stash, Some(5.0), WriteOrigin::SyncImport)
            .unwrap();
        let next_year = NOW + 31_536_000;
        let stamp = |db: &DbManager, pending: i64| {
            let sql = "UPDATE stashes SET position_updated_at = ?1, pending_position = ?2";
            db.conn.execute(sql, params![next_year, pending]).unwrap();
        };
        let theirs = |at| {
            [StashPosition {
                id: ids[0].clone(),
                position: 2.0,
                position_updated_at: at,
            }]
        };

        // One that is left from before.
        stamp(&db, 0);
        assert_eq!(db.import_positions(&theirs(NOW), latest).unwrap(), 1);

        // One that is sent now holds for as long as it does on the server.
        stamp(&db, 2);
        db.mark_positions_synced(&ids, latest).unwrap();
        assert_eq!(db.import_positions(&theirs(NOW), latest).unwrap(), 0);
        let later = theirs(latest + 60);
        assert_eq!(db.import_positions(&later, latest + 360).unwrap(), 1);
    }

    #[test]
    fn an_older_incoming_order_is_ignored() {
        let mut db = create_test_db();
        db.save_stash(
            &stash_with_updated_at("s-lww", "content", Some(1_000)),
            Some(5.0),
            WriteOrigin::SyncImport,
        )
        .expect("save should succeed");

        db.conn
            .execute(
                "UPDATE stashes SET position = 5.0, position_updated_at = 2000 WHERE id = 's-lww'",
                [],
            )
            .expect("setup should succeed");

        let applied = db
            .import_positions(
                &[StashPosition {
                    id: "s-lww".to_string(),
                    position: 99.0,
                    position_updated_at: 1_500,
                }],
                ANY_TIME,
            )
            .expect("import should succeed");

        let position: f64 = db
            .conn
            .query_row("SELECT position FROM stashes WHERE id = 's-lww'", [], |r| {
                r.get(0)
            })
            .expect("row should exist");

        assert_eq!(applied, 0, "an older ordering must not be applied");
        assert_eq!(position, 5.0, "the more recent local order must survive");
    }

    #[test]
    fn a_newer_incoming_order_moves_the_row_and_nothing_else() {
        let mut db = create_test_db();
        db.save_stash(
            &stash_with_updated_at("s-in", "local text", Some(1_000)),
            Some(5.0),
            WriteOrigin::SyncImport,
        )
        .expect("save should succeed");

        let applied = db
            .import_positions(
                &[StashPosition {
                    id: "s-in".to_string(),
                    position: 2.0,
                    position_updated_at: 9_000,
                }],
                ANY_TIME,
            )
            .expect("import should succeed");

        let row: (f64, String, u64, i64) = db
            .conn
            .query_row(
                "SELECT position, content, updated_at, pending_sync FROM stashes WHERE id = 's-in'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("row should exist");

        assert_eq!(applied, 1);
        assert_eq!(row.0, 2.0, "the incoming order must be applied");
        assert_eq!(
            row.1, "local text",
            "an incoming order must never rewrite content"
        );
        assert_eq!(
            row.2, 1_000,
            "an incoming order must not restamp the record"
        );
        assert_eq!(row.3, 0, "and must not queue the record for a push");
    }

    #[test]
    fn a_synced_attachment_never_brings_a_local_path() {
        // The upload pass reads `file_path` and sends the bytes to the server, so a path
        // accepted from sync would let the server ask for any file on the machine.
        let mut db = create_test_db();
        let id = "00000000-0000-4000-8000-0000000000d1";
        let mut stash = stash_with_updated_at(id, "x", Some(1_000));
        stash.attachments.push(Attachment {
            id: "00000000-0000-4000-8000-0000000000d2".to_string(),
            stash_id: id.to_string(),
            file_path: "/home/user/.ssh/id_ed25519".to_string(),
            file_name: "id_ed25519".to_string(),
            file_size: 1,
            mime_type: None,
            syntax: None,
            created_at: crate::time::now_iso(),
        });
        // The list from before attachments had rows of their own names files as well.
        stash.files = vec!["/home/user/.ssh/id_ed25519".to_string()];
        db.import_stashes(&vec![stash]).unwrap();
        assert!(db.get_stash(id).unwrap().unwrap().files.is_empty());

        let path: String = db
            .conn
            .query_row(
                "SELECT file_path FROM attachments WHERE id = '00000000-0000-4000-8000-0000000000d2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(path, "");
    }

    #[test]
    fn synced_records_with_path_shaped_ids_are_refused() {
        // A stash id became a cache directory name, so one pushed as `..\..\Startup` put
        // its attachment in the Startup folder of every device that downloaded it.
        let mut db = create_test_db();
        let good = "00000000-0000-4000-8000-0000000000b1";
        let mut traversal = stash_with_updated_at("..\\..\\..\\Startup", "x", Some(1_000));
        traversal.attachments.push(Attachment {
            id: "00000000-0000-4000-8000-0000000000b2".to_string(),
            stash_id: traversal.id.clone(),
            file_path: String::new(),
            file_name: "x.bat".to_string(),
            file_size: 1,
            mime_type: None,
            syntax: None,
            created_at: crate::time::now_iso(),
        });
        let mut bad_context = stash_with_updated_at(good, "y", Some(1_000));
        bad_context.context_id = "../../.config/autostart".to_string();
        let mut bad_attachment = stash_with_updated_at(good, "z", Some(1_000));
        bad_attachment.attachments.push(Attachment {
            id: "../escape".to_string(),
            stash_id: good.to_string(),
            file_path: String::new(),
            file_name: "x".to_string(),
            file_size: 1,
            mime_type: None,
            syntax: None,
            created_at: crate::time::now_iso(),
        });

        db.import_stashes(&vec![traversal, bad_context]).unwrap();
        db.import_contexts(&[plain_context("..", false)]).unwrap();
        db.import_stashes(&vec![bad_attachment]).unwrap();

        let stashes: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM stashes WHERE id LIKE '%..%' OR context_id LIKE '%..%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let attachments: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM attachments", [], |r| r.get(0))
            .unwrap();
        let contexts: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM contexts WHERE id = '..'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(stashes, 0, "no path-shaped id is written");
        assert_eq!(attachments, 0, "an attachment with a bad id is dropped");
        assert_eq!(contexts, 0);
    }

    fn stash_with_updated_at(id: &str, content: &str, updated_at: Option<u64>) -> StashItem {
        StashItem {
            id: id.to_string(),
            context_id: "default".to_string(),
            content: content.to_string(),
            enhanced_content: None,
            files: vec![],
            attachments: vec![],
            created_at: crate::time::now_iso(),
            completed: false,
            completed_at: None,
            updated_at,
            deleted: false,
        }
    }

    fn stored_updated_at(db: &DbManager, id: &str) -> u64 {
        db.conn
            .query_row(
                "SELECT updated_at FROM stashes WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .expect("stash should exist")
    }

    #[test]
    fn local_edit_advances_updated_at_even_when_the_caller_supplies_one() {
        // The regression that broke cross-device sync: the UI spreads the loaded stash
        // back into what it saves, so `updated_at` echoed the value the server already
        // had. The server's LWW check is `client > server`, so `X > X` was false and
        // every edit was silently discarded. A local edit must always win.
        let mut db = create_test_db();

        let stale = 1_000_000_u64;
        let stash = stash_with_updated_at("edit-me", "original", Some(stale));
        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save should succeed");

        assert!(
            stored_updated_at(&db, "edit-me") > stale,
            "a local edit must stamp the current time, not echo the supplied value"
        );

        // Simulate the UI round-trip: read it back, change a field, save again.
        let loaded = db
            .get_stashes()
            .expect("load should succeed")
            .into_iter()
            .find(|s| s.id == "edit-me")
            .expect("stash should be present");
        let before = loaded.updated_at.expect("updated_at should be set");

        let mut edited = loaded;
        edited.content = "changed".to_string();
        db.save_stash(&edited, None, WriteOrigin::LocalEdit)
            .expect("second save should succeed");

        assert!(
            stored_updated_at(&db, "edit-me") >= before,
            "editing must never move updated_at backwards"
        );
    }

    #[test]
    fn sync_import_preserves_the_server_timestamp() {
        // The mirror of the rule above: data coming back from the server must keep its
        // timestamp verbatim, or every pulled record would look locally modified and be
        // pushed straight back on the next sync.
        let mut db = create_test_db();

        let server_ts = 1_700_000_000_u64;
        let stash = stash_with_updated_at(
            "00000000-0000-4000-8000-0000000000a3",
            "remote content",
            Some(server_ts),
        );
        db.import_stashes(&vec![stash])
            .expect("import should succeed");

        assert_eq!(
            stored_updated_at(&db, "00000000-0000-4000-8000-0000000000a3"),
            server_ts,
            "sync import must not restamp the server's timestamp"
        );
    }

    #[test]
    fn context_import_preserves_timestamp_and_description() {
        // `save_context` is the local-edit path; imports need their own so pulled
        // contexts keep the server clock. The description must survive too - it was
        // absent from the sync payload entirely, so every pull blanked it.
        let mut db = create_test_db();

        let server_ts = 1_700_000_000_u64;
        let ctx = Context {
            id: "00000000-0000-4000-8000-0000000000c3".to_string(),
            name: "Remote".to_string(),
            description: Some("Rust + Svelte".to_string()),
            rules: vec![],
            last_used: None,
            updated_at: Some(server_ts),
            deleted: false,
        };

        db.import_contexts(&[ctx]).expect("import should succeed");

        let stored = db.get_contexts().expect("load should succeed");
        let found = stored
            .iter()
            .find(|c| c.id == "00000000-0000-4000-8000-0000000000c3")
            .expect("context should be present");

        assert_eq!(found.updated_at, Some(server_ts));
        assert_eq!(found.description.as_deref(), Some("Rust + Svelte"));
    }

    #[test]
    fn local_context_edit_advances_updated_at() {
        let mut db = create_test_db();

        let stale = 1_000_000_u64;
        let ctx = Context {
            id: "ctx-local".to_string(),
            name: "Local".to_string(),
            description: None,
            rules: vec![],
            last_used: None,
            updated_at: Some(stale),
            deleted: false,
        };

        db.save_context(&ctx, WriteOrigin::LocalEdit)
            .expect("save should succeed");

        let stored = db.get_contexts().expect("load should succeed");
        let found = stored
            .iter()
            .find(|c| c.id == "ctx-local")
            .expect("context should be present");

        assert!(
            found.updated_at.unwrap() > stale,
            "a local context edit must stamp the current time"
        );
    }

    #[test]
    fn importing_a_stash_never_destroys_its_attachments() {
        // The data-loss regression: the server withholds attachments whose bytes are not
        // confirmed uploaded, so a sync moments after adding one returns that stash with
        // an empty attachment list. Combined with INSERT OR REPLACE - which deletes the
        // row, cascading to attachments - the file the user just attached was wiped
        // before it could ever be uploaded.
        let mut db = create_test_db();
        db.conn
            .execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");

        let id = "00000000-0000-4000-8000-0000000000e1";
        let mut stash = stash_with_updated_at(id, "has a file", Some(1_700_000_000));
        stash.attachments = vec![Attachment {
            id: "00000000-0000-4000-8000-0000000000e2".to_string(),
            stash_id: id.to_string(),
            file_path: "/cache/ctx/s-att/shot.png".to_string(),
            file_name: "shot.png".to_string(),
            file_size: 123,
            mime_type: Some("image/png".to_string()),
            syntax: None,
            created_at: "2026-08-19T10:00:00Z".to_string(),
        }];

        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save should succeed");

        let count = |db: &DbManager| -> i64 {
            let sql = "SELECT COUNT(*) FROM attachments WHERE stash_id = ?1";
            db.conn.query_row(sql, [id], |r| r.get(0)).unwrap()
        };
        assert_eq!(
            count(&db),
            1,
            "attachment should exist after the local save"
        );

        // Now the server echoes the stash back with no attachments, as it does until the
        // upload is confirmed.
        let mut from_server = stash.clone();
        from_server.attachments = vec![];
        from_server.content = "changed elsewhere".to_string();
        from_server.updated_at = Some(crate::time::now_ts() + 60);
        db.import_stashes(&vec![from_server])
            .expect("import should succeed");
        let stored = db.get_stash(id).unwrap().unwrap();
        assert_eq!(stored.content, "changed elsewhere", "it was imported");

        let count = |db: &DbManager| -> i64 {
            let sql = "SELECT COUNT(*) FROM attachments WHERE stash_id = ?1";
            db.conn.query_row(sql, [id], |r| r.get(0)).unwrap()
        };
        assert_eq!(
            count(&db),
            1,
            "importing a stash whose server copy lists no attachments must not delete them"
        );
    }

    #[test]
    fn import_preserves_a_local_file_path_against_an_empty_one() {
        // The server never sends file_path, so it deserializes to "". Writing that over a
        // real path would strand a file the device already holds on disk.
        let mut db = create_test_db();

        let id = "00000000-0000-4000-8000-0000000000e3";
        let mut stash = stash_with_updated_at(id, "content", Some(1_700_000_000));
        stash.attachments = vec![Attachment {
            id: "00000000-0000-4000-8000-0000000000e4".to_string(),
            stash_id: id.to_string(),
            file_path: "/cache/ctx/s-path/real.png".to_string(),
            file_name: "real.png".to_string(),
            file_size: 10,
            mime_type: None,
            syntax: None,
            created_at: "2026-08-19T10:00:00Z".to_string(),
        }];
        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save should succeed");

        // Same attachment arriving from the server, with no path.
        let mut from_server = stash.clone();
        from_server.attachments[0].file_path = String::new();
        from_server.content = "changed elsewhere".to_string();
        from_server.updated_at = Some(crate::time::now_ts() + 60);
        db.import_stashes(&vec![from_server])
            .expect("import should succeed");
        let stored = db.get_stash(id).unwrap().unwrap();
        assert_eq!(stored.content, "changed elsewhere", "it was imported");

        let path: String = db
            .conn
            .query_row(
                "SELECT file_path FROM attachments WHERE stash_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            path, "/cache/ctx/s-path/real.png",
            "an empty incoming path means unknown, not cleared"
        );
    }

    fn pending_flag(db: &DbManager, table: &str, id: &str) -> i64 {
        db.conn
            .query_row(
                &format!("SELECT pending_sync FROM {} WHERE id = ?1", table),
                params![id],
                |r| r.get(0),
            )
            .expect("row should exist")
    }

    #[test]
    fn a_local_edit_marks_the_record_as_needing_a_push() {
        let mut db = create_test_db();
        let stash = stash_with_updated_at("s-dirty", "typed something", None);

        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save should succeed");

        assert_eq!(pending_flag(&db, "stashes", "s-dirty"), 1);
        assert!(
            db.claim_pending_stashes()
                .expect("claim should succeed")
                .iter()
                .any(|s| s.id == "s-dirty"),
            "a locally edited stash must be queued for the next push"
        );
        assert_eq!(
            pending_flag(&db, "stashes", "s-dirty"),
            2,
            "claiming marks the record as in flight"
        );
    }

    #[test]
    fn conversion_progress_counts_a_claimed_record_as_still_outstanding() {
        // A record in flight has been claimed by a sync the server has not acknowledged,
        // and a failure puts it back to pending - so counting it as done would let the
        // progress bar run ahead of the truth and then walk backwards.
        let mut db = create_test_db();
        let stash = stash_with_updated_at("s-inflight", "not yet acknowledged", None);
        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save should succeed");

        let (before, total) = db.conversion_progress().expect("progress should read");
        assert!(total > 0, "a seeded database has records to convert");

        db.claim_pending_stashes().expect("claim should succeed");

        let (after, total_after) = db.conversion_progress().expect("progress should read");
        assert_eq!(
            before, after,
            "claiming moves a record to in flight, which is not the same as converted"
        );
        assert_eq!(
            total, total_after,
            "claiming does not change the corpus size"
        );
    }

    #[test]
    fn conversion_progress_reaches_zero_once_the_server_has_everything() {
        let db = create_test_db();
        // Whatever the starter stashes left pending, acknowledge all of it.
        db.conn
            .execute("UPDATE stashes SET pending_sync = 0", [])
            .expect("clear stashes");
        db.conn
            .execute("UPDATE contexts SET pending_sync = 0", [])
            .expect("clear contexts");

        let (remaining, total) = db.conversion_progress().expect("progress should read");
        assert_eq!(remaining, 0, "nothing is outstanding");
        assert!(
            total > 0,
            "total counts every live record, not what is left - otherwise the bar would \
             have no denominator after a restart"
        );
    }

    #[test]
    fn data_arriving_from_the_server_is_not_queued_for_a_push() {
        // Otherwise every pulled record would bounce straight back, and the incremental
        // push would never shrink.
        let mut db = create_test_db();
        let stash = stash_with_updated_at(
            "00000000-0000-4000-8000-0000000000a2",
            "from another device",
            Some(1_700_000_000),
        );

        db.import_stashes(&vec![stash])
            .expect("import should succeed");

        assert_eq!(
            pending_flag(&db, "stashes", "00000000-0000-4000-8000-0000000000a2"),
            0
        );
        // Scoped to this record: a fresh database also seeds starter stashes, which are
        // local creations and legitimately do need pushing.
        assert!(
            !db.claim_pending_stashes()
                .expect("claim")
                .iter()
                .any(|s| s.id == "00000000-0000-4000-8000-0000000000a2"),
            "imported records are already in sync by definition"
        );
    }

    #[test]
    fn acknowledging_a_push_clears_only_what_was_sent() {
        let mut db = create_test_db();
        db.save_stash(
            &stash_with_updated_at("s-a", "one", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save");
        db.save_stash(
            &stash_with_updated_at("s-b", "two", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save");

        db.claim_pending_stashes().expect("claim");

        // Only s-a was accepted; s-b was rejected, so it is not acknowledged.
        db.mark_synced("stashes", &["s-a".to_string()])
            .expect("ack should succeed");

        assert_eq!(pending_flag(&db, "stashes", "s-a"), 0);
        assert_ne!(
            pending_flag(&db, "stashes", "s-b"),
            0,
            "a record the server did not accept must stay queued"
        );
        assert!(
            db.claim_pending_stashes()
                .expect("claim")
                .iter()
                .any(|s| s.id == "s-b"),
            "and must be picked up by the next push"
        );
    }

    #[test]
    fn an_edit_during_a_push_stays_queued() {
        // The race that would otherwise lose data silently: the user edits a stash while
        // the request carrying its previous version is still in flight. Acknowledging by
        // id alone would clear the flag and the newer edit would never be sent.
        let mut db = create_test_db();
        let stash = stash_with_updated_at("s-race", "original", None);
        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save");

        // The push starts: the record is claimed and sent.
        db.claim_pending_stashes().expect("claim");
        assert_eq!(pending_flag(&db, "stashes", "s-race"), 2);

        // The user edits it again before the response arrives. Note this happens within
        // the same second, so `updated_at` may not have moved at all - which is exactly
        // why acknowledgement keys off the in-flight marker instead.
        let mut edited = stash.clone();
        edited.content = "edited mid-flight".to_string();
        db.save_stash(&edited, None, WriteOrigin::LocalEdit)
            .expect("save");

        // The response arrives and acknowledges what was sent.
        db.mark_synced("stashes", &["s-race".to_string()])
            .expect("ack");

        assert_eq!(
            pending_flag(&db, "stashes", "s-race"),
            1,
            "the newer edit must still be queued for the next push"
        );
        assert!(
            db.claim_pending_stashes()
                .expect("claim")
                .iter()
                .any(|s| s.id == "s-race"),
            "and must actually be included next time"
        );
    }

    #[test]
    fn completing_everything_stays_in_its_context_and_syncs() {
        let mut db = create_test_db();
        db.save_context(&plain_context("work", false), WriteOrigin::LocalEdit)
            .unwrap();
        for (id, context) in [("s-1", "work"), ("s-2", "work"), ("s-other", "default")] {
            let mut stash = stash_with_updated_at(id, id, None);
            stash.context_id = context.to_string();
            db.save_stash(&stash, None, WriteOrigin::LocalEdit).unwrap();
        }
        let sent = ["s-1", "s-2", "s-other"].map(str::to_string);
        db.claim_pending_stashes().unwrap();
        db.mark_synced("stashes", &sent).unwrap();

        assert_eq!(db.complete_open_stashes("work").unwrap(), 2);

        let stashes = db.get_stashes().unwrap();
        let completed = |id: &str| stashes.iter().find(|s| s.id == id).unwrap().completed;
        assert!(completed("s-1") && completed("s-2"));
        assert!(!completed("s-other"));
        assert_eq!(pending_flag(&db, "stashes", "s-1"), 1);
        assert_eq!(pending_flag(&db, "stashes", "s-other"), 0);
        assert_eq!(db.complete_open_stashes("work").unwrap(), 0);
    }

    #[test]
    fn an_edit_made_while_the_reply_was_on_its_way_is_not_overwritten() {
        // Another device's version comes back from the request. It was newer than what this
        // device had when the sync began, but the user has typed since.
        let mut db = create_test_db();
        let id = "00000000-0000-4000-8000-0000000000b1";
        db.save_stash(
            &stash_with_updated_at(id, "typed just now", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save");

        let from_server = stash_with_updated_at(id, "older, from elsewhere", Some(1_700_000_000));
        db.import_stashes(&vec![from_server]).expect("import");

        let kept = db.get_stashes_for_sync().unwrap();
        let kept = kept.iter().find(|s| s.id == id).unwrap();
        assert_eq!(kept.content, "typed just now");
        assert_eq!(
            pending_flag(&db, "stashes", id),
            1,
            "and it still has to be sent"
        );
    }

    /// The other device's clock may be ahead, or its edit from this very second.
    #[test]
    fn a_change_is_always_newer_than_the_version_it_was_made_to() {
        const C1: &str = "00000000-0000-4000-8000-0000000000c1";
        const ID: &str = "00000000-0000-4000-8000-0000000000e1";
        let mut db = create_test_db();
        let ahead = now_ts() + 500;
        db.import_stashes(&vec![stash_with_updated_at(ID, "theirs", Some(ahead))])
            .unwrap();

        let edited = stash_with_updated_at(ID, "mine", None);
        db.save_stash(&edited, None, WriteOrigin::LocalEdit)
            .unwrap();
        assert_eq!(stored_updated_at(&db, ID), ahead + 1);
        db.complete_open_stashes("default").unwrap();
        assert_eq!(stored_updated_at(&db, ID), ahead + 2);
        db.delete_stashes(&[ID.to_string()]).unwrap();
        assert_eq!(stored_updated_at(&db, ID), ahead + 3);

        let mut context = plain_context(C1, false);
        context.updated_at = Some(ahead);
        db.import_contexts(&[context.clone()]).unwrap();
        db.save_context(&context, WriteOrigin::LocalEdit).unwrap();
        db.delete_context(C1).unwrap();
        let stamp: u64 = db
            .conn
            .query_row(
                "SELECT updated_at FROM contexts WHERE id = '00000000-0000-4000-8000-0000000000c1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stamp, ahead + 2);
    }

    #[test]
    fn everything_is_queued_except_the_untouched_notes() {
        const ID: &str = "00000000-0000-4000-8000-0000000000e2";
        let mut db = create_test_db();
        db.save_stash(
            &stash_with_updated_at(ID, "mine", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .unwrap();
        db.conn
            .execute(
                "UPDATE stashes SET pending_sync = 0, pending_position = 0",
                [],
            )
            .unwrap();

        db.queue_everything(false).unwrap();
        let queued = |db: &mut DbManager| db.claim_pending_stashes().unwrap().len();
        assert_eq!(queued(&mut db), 1);
        assert_eq!(db.claim_pending_positions().unwrap().len(), 1);

        // One that was edited is the user's own.
        db.conn
            .execute(
                "UPDATE stashes SET updated_at = updated_at + 60 WHERE content LIKE 'Create a%'",
                [],
            )
            .unwrap();
        db.queue_everything(false).unwrap();
        assert_eq!(queued(&mut db), 2);
        db.queue_everything(true).unwrap();
        assert_eq!(queued(&mut db), 3);
    }

    #[test]
    fn what_vanished_goes_unless_it_still_has_to_be_sent() {
        const C1: &str = "00000000-0000-4000-8000-0000000000c1";
        const C2: &str = "00000000-0000-4000-8000-0000000000c2";
        let ids = [
            "00000000-0000-4000-8000-0000000000f1",
            "00000000-0000-4000-8000-0000000000f2",
            "00000000-0000-4000-8000-0000000000f3",
        ];
        let mut db = create_test_db();
        db.import_contexts(&[plain_context(C1, false), plain_context(C2, false)])
            .unwrap();
        let mut stashes: Vec<StashItem> = ids
            .iter()
            .map(|id| stash_with_updated_at(id, "text", Some(5)))
            .collect();
        stashes[0].context_id = C1.into();
        stashes[2].context_id = C2.into();
        db.import_stashes(&stashes).unwrap();
        db.conn
            .execute(
                "UPDATE stashes SET pending_sync = 1 WHERE id = ?1",
                params![ids[2]],
            )
            .unwrap();

        let all: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        let contexts = [C1, C2, "default"].map(String::from);
        let gone = db.delete_vanished(&all, &contexts).unwrap();
        assert_eq!(gone, all[..2]);
        assert!(db.get_stash(ids[2]).unwrap().is_some());
        let mut left: Vec<String> = db
            .get_contexts()
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        left.sort();
        assert_eq!(left, [C2, "default"]);
    }

    #[test]
    fn an_attachment_from_elsewhere_arrives_without_the_older_text() {
        let mut db = create_test_db();
        let id = "00000000-0000-4000-8000-0000000000b2";
        db.save_stash(
            &stash_with_updated_at(id, "newer text", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save");

        let mut from_server = stash_with_updated_at(id, "older text", Some(1_700_000_000));
        from_server.attachments.push(Attachment {
            id: "00000000-0000-4000-8000-0000000000b3".into(),
            stash_id: id.into(),
            file_path: String::new(),
            file_name: "shot.png".into(),
            file_size: 10,
            mime_type: None,
            syntax: None,
            created_at: "2026-08-18T10:00:00Z".into(),
        });
        db.import_stashes(&vec![from_server]).expect("import");

        let kept = db.get_stashes_for_sync().unwrap();
        let kept = kept.iter().find(|s| s.id == id).unwrap();
        assert_eq!(kept.content, "newer text");
        assert_eq!(kept.attachments.len(), 1);
    }

    #[test]
    fn a_context_edited_during_a_sync_is_not_overwritten() {
        let mut db = create_test_db();
        let id = "00000000-0000-4000-8000-0000000000b4";
        let mut mine = plain_context(id, false);
        mine.name = "Renamed here".into();
        db.save_context(&mine, WriteOrigin::LocalEdit).unwrap();

        let mut theirs = plain_context(id, false);
        theirs.updated_at = Some(1_700_000_000);
        db.import_contexts(&[theirs]).unwrap();

        let contexts = db.get_contexts_for_sync().unwrap();
        let kept = contexts.iter().find(|c| c.id == id).unwrap();
        assert_eq!(kept.name, "Renamed here");
    }

    #[test]
    fn a_failed_push_leaves_everything_queued() {
        // Nothing is acknowledged when the request errors, so the in-flight rows stay
        // pending and are re-claimed rather than silently dropped.
        let mut db = create_test_db();
        db.save_stash(
            &stash_with_updated_at("s-lost", "important", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save");

        db.claim_pending_stashes().expect("claim");
        // ...request fails, so no mark_synced call happens at all.

        assert!(
            db.claim_pending_stashes()
                .expect("claim")
                .iter()
                .any(|s| s.id == "s-lost"),
            "a failed push must not lose the record"
        );
    }

    #[test]
    fn contexts_track_pending_state_the_same_way() {
        let mut db = create_test_db();
        let ctx = Context {
            id: "c-dirty".to_string(),
            name: "Project".to_string(),
            description: None,
            rules: vec![],
            last_used: None,
            updated_at: None,
            deleted: false,
        };

        db.save_context(&ctx, WriteOrigin::LocalEdit).expect("save");
        assert_eq!(pending_flag(&db, "contexts", "c-dirty"), 1);

        db.claim_pending_contexts().expect("claim");
        db.mark_synced("contexts", &["c-dirty".to_string()])
            .expect("ack");
        assert_eq!(pending_flag(&db, "contexts", "c-dirty"), 0);

        // And a pulled context is not queued.
        let mut remote = ctx.clone();
        remote.id = "00000000-0000-4000-8000-0000000000c2".to_string();
        remote.updated_at = Some(1_700_000_000);
        db.import_contexts(&[remote]).expect("import");
        assert_eq!(
            pending_flag(&db, "contexts", "00000000-0000-4000-8000-0000000000c2"),
            0
        );
    }

    #[test]
    fn deleting_a_stash_queues_the_tombstone_for_the_push() {
        // A deletion only reaches other devices if it is actually pushed.
        let mut db = create_test_db();
        db.save_stash(
            &stash_with_updated_at("s-gone", "bye", None),
            None,
            WriteOrigin::LocalEdit,
        )
        .expect("save");
        db.claim_pending_stashes().expect("claim");
        db.mark_synced("stashes", &["s-gone".to_string()])
            .expect("ack");
        assert_eq!(pending_flag(&db, "stashes", "s-gone"), 0);

        db.delete_stashes(&["s-gone".to_string()]).expect("delete");

        assert_eq!(
            pending_flag(&db, "stashes", "s-gone"),
            1,
            "the tombstone must be queued so other devices learn about the deletion"
        );
    }

    #[test]
    fn one_stash_is_read_with_its_own_attachments_only() {
        let mut db = create_test_db();
        for id in ["s-one", "s-two"] {
            let mut stash = stash_with_updated_at(id, id, None);
            stash.attachments = vec![Attachment {
                id: format!("att-{}", id),
                stash_id: id.to_string(),
                file_path: String::new(),
                file_name: "a.png".to_string(),
                file_size: 1,
                mime_type: None,
                syntax: None,
                created_at: "2026-01-01T00:00:00Z".to_string(),
            }];
            db.save_stash(&stash, None, WriteOrigin::LocalEdit)
                .expect("save should succeed");
        }

        let found = db
            .get_stash("S-ONE")
            .unwrap()
            .expect("found, whatever its case");
        assert_eq!(found.content, "s-one");
        assert_eq!(found.attachments.len(), 1);
        assert_eq!(found.attachments[0].id, "att-s-one");
        assert!(db.get_stash("s-three").unwrap().is_none());
    }

    #[test]
    fn deleting_a_stash_clears_paths_of_attachments_whose_files_are_gone() {
        // Deleting a stash removes its cache folder but keeps the attachment rows. Left
        // pointing at the removed files, the upload path retried reading a missing file
        // on every sync forever - which is exactly the state three attachments were in.
        let mut db = create_test_db();

        let mut stash = stash_with_updated_at("s-purge", "has a file", None);
        stash.attachments = vec![Attachment {
            id: "att-purge".to_string(),
            stash_id: "s-purge".to_string(),
            file_path: "/cache/ctx/s-purge/shot.png".to_string(),
            file_name: "shot.png".to_string(),
            file_size: 10,
            mime_type: None,
            syntax: None,
            created_at: "2026-08-20T10:00:00Z".to_string(),
        }];
        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save should succeed");

        db.delete_stashes(&["s-purge".to_string()])
            .expect("delete should succeed");

        let path: String = db
            .conn
            .query_row(
                "SELECT file_path FROM attachments WHERE id = 'att-purge'",
                [],
                |r| r.get(0),
            )
            .expect("the row itself must survive as a tombstone carrier");

        assert_eq!(
            path, "",
            "a row must not keep claiming a file that was deleted with its stash"
        );
    }

    #[test]
    fn deleted_stashes_are_returned_to_sync_as_tombstones() {
        // Other devices only learn about a deletion if the tombstone is sent, so
        // get_stashes_for_sync must include deleted rows even though get_stashes hides
        // them from the UI.
        let mut db = create_test_db();

        let stash = stash_with_updated_at("doomed", "bye", None);
        db.save_stash(&stash, None, WriteOrigin::LocalEdit)
            .expect("save should succeed");
        db.delete_stashes(&["doomed".to_string()])
            .expect("delete should succeed");

        let visible = db.get_stashes().expect("load should succeed");
        assert!(
            !visible.iter().any(|s| s.id == "doomed"),
            "deleted stash must be hidden from the UI"
        );

        let for_sync = db.get_stashes_for_sync().expect("sync load should succeed");
        let tombstone = for_sync
            .iter()
            .find(|s| s.id == "doomed")
            .expect("tombstone must be sent to the server");
        assert!(tombstone.deleted, "tombstone must be flagged as deleted");
    }
    #[test]
    fn a_folder_link_survives_saves_and_sync_pulls_of_its_context() {
        // Every context write is INSERT OR REPLACE. A link stored on the row - or one
        // hanging off it by a cascading foreign key - would be gone after either of these.
        let mut db = create_test_db();
        db.conn
            .execute_batch("PRAGMA foreign_keys = ON;")
            .expect("enable foreign keys");
        let id = "00000000-0000-4000-8000-00000000f01d";
        db.save_context(&plain_context(id, false), WriteOrigin::LocalEdit)
            .unwrap();
        db.set_context_folder(id, "/home/me/project").unwrap();

        let mut renamed = plain_context(id, false);
        renamed.name = "Renamed".to_string();
        db.save_context(&renamed, WriteOrigin::LocalEdit).unwrap();
        renamed.updated_at = Some(now_ts() + 1_000);
        db.import_contexts(&[renamed]).unwrap();

        assert_eq!(
            db.get_context_folder(id).unwrap().as_deref(),
            Some("/home/me/project")
        );
    }

    #[test]
    fn a_folder_link_never_reaches_the_sync_payload() {
        let mut db = create_test_db();
        let id = "00000000-0000-4000-8000-00000000f01e";
        db.save_context(&plain_context(id, false), WriteOrigin::LocalEdit)
            .unwrap();
        db.set_context_folder(id, "/home/me/secret-project")
            .unwrap();

        let payload = serde_json::to_string(&db.get_contexts_for_sync().unwrap()).unwrap();
        assert!(!payload.contains("secret-project"));
    }

    #[test]
    fn relinking_replaces_the_folder_and_clearing_removes_every_link() {
        let db = create_test_db();
        db.set_context_folder("a", "/one").unwrap();
        db.set_context_folder("a", "/two").unwrap();
        db.set_context_folder("b", "/three").unwrap();
        assert_eq!(db.get_context_folder("a").unwrap().as_deref(), Some("/two"));

        db.remove_context_folder("b").unwrap();
        assert_eq!(db.get_context_folders().unwrap().len(), 1);

        db.clear_context_folders().unwrap();
        assert!(db.get_context_folders().unwrap().is_empty());
    }
}
