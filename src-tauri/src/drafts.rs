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

//! What is in the editors but not in a stash yet, kept on this device.
//!
//! The text being typed lived in the window only. A crash, a reload of the window or the
//! restart after an update therefore threw it away without a word. The interface hands it
//! over shortly after every change and gets it back when it starts.
//!
//! It never leaves this device: it is not a stash, so sync knows nothing about it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::models::Attachment;
use crate::state::lock_or_recover;
use crate::uierror::UiError;
use crate::utils::{get_app_dir, write_private};

/// A file added in an edit that has not been saved.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedAsset {
    pub id: String,
    pub file_path: String,
}

/// An edit of a stash that exists. The counterpart of `EditDraft` in `edit-drafts.svelte.ts`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditDraft {
    pub original: String,
    pub content: String,
    pub files: Vec<Attachment>,
    pub added: Vec<AddedAsset>,
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Drafts {
    /// The text of the stash that is being written.
    pub content: String,
    pub files: Vec<Attachment>,
    /// The stashes being edited, by id.
    pub edits: BTreeMap<String, EditDraft>,
}

impl Drafts {
    fn is_empty(&self) -> bool {
        self.content.is_empty() && self.files.is_empty() && self.edits.is_empty()
    }

    /// Leave out files that are gone. Saving the stash would fail over each of them.
    ///
    /// A file that an edit found in its stash stays, because one that is still in the cloud
    /// has no path here.
    fn without_lost_files(mut self) -> Self {
        self.files.retain(|file| exists(&file.file_path));
        for edit in self.edits.values_mut() {
            let lost: Vec<String> = edit
                .added
                .iter()
                .filter(|added| !exists(&added.file_path))
                .map(|added| added.id.clone())
                .collect();
            edit.added.retain(|added| !lost.contains(&added.id));
            edit.files.retain(|file| !lost.contains(&file.id));
        }
        self
    }
}

fn exists(path: &str) -> bool {
    !path.is_empty() && Path::new(path).is_file()
}

fn drafts_path() -> PathBuf {
    get_app_dir().join("drafts.json")
}

/// One write at a time, as they share the temporary file.
static WRITING: Mutex<()> = Mutex::new(());

fn read(path: &Path) -> Drafts {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("Could not read the drafts: {}", e);
            }
            return Drafts::default();
        }
    };
    match serde_json::from_slice::<Drafts>(&text) {
        Ok(drafts) => drafts.without_lost_files(),
        // serde names the position and the type, never the text.
        Err(e) => {
            log::warn!("The drafts are damaged and are ignored: {}", e);
            Drafts::default()
        }
    }
}

fn write(path: &Path, drafts: &Drafts) -> std::io::Result<()> {
    let _one = lock_or_recover(&WRITING);
    if drafts.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    write_private(path, &serde_json::to_vec(drafts)?)
}

#[tauri::command]
pub async fn load_drafts() -> Result<Drafts, UiError> {
    Ok(read(&drafts_path()))
}

#[tauri::command]
pub async fn save_drafts(drafts: Drafts) -> Result<(), UiError> {
    write(&drafts_path(), &drafts).map_err(|e| format!("Could not keep the drafts: {}", e).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attachment(id: &str, path: &str) -> Attachment {
        Attachment {
            id: id.to_string(),
            stash_id: "s".to_string(),
            file_path: path.to_string(),
            file_name: "a.txt".to_string(),
            file_size: 1,
            mime_type: None,
            syntax: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn drafts_come_back_and_an_empty_one_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        assert!(read(&path).is_empty());

        let drafts = Drafts {
            content: "half a thought".to_string(),
            ..Default::default()
        };
        write(&path, &drafts).unwrap();
        assert_eq!(read(&path).content, "half a thought");

        write(&path, &Drafts::default()).unwrap();
        assert!(!path.exists());
        // And again, with nothing there to remove.
        write(&path, &Drafts::default()).unwrap();
    }

    #[test]
    fn a_damaged_file_is_no_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        std::fs::write(&path, b"{\"content\": 3").unwrap();
        assert!(read(&path).is_empty());
    }

    #[test]
    fn only_files_that_are_still_there_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("kept.txt");
        std::fs::write(&kept, b"x").unwrap();
        let kept = kept.to_string_lossy().into_owned();
        let lost = dir.path().join("lost.txt").to_string_lossy().into_owned();

        let edit = EditDraft {
            original: String::new(),
            content: String::new(),
            // The first belongs to the stash and has not been downloaded.
            files: vec![
                attachment("cloud", ""),
                attachment("b", &kept),
                attachment("c", &lost),
            ],
            added: vec![
                AddedAsset {
                    id: "b".to_string(),
                    file_path: kept.clone(),
                },
                AddedAsset {
                    id: "c".to_string(),
                    file_path: lost.clone(),
                },
            ],
            removed: Vec::new(),
        };
        let drafts = Drafts {
            content: "text".to_string(),
            files: vec![attachment("x", &kept), attachment("y", &lost)],
            edits: BTreeMap::from([("s".to_string(), edit)]),
        }
        .without_lost_files();

        let ids = |files: &[Attachment]| files.iter().map(|f| f.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&drafts.files), ["x"]);
        assert_eq!(ids(&drafts.edits["s"].files), ["cloud", "b"]);
        assert_eq!(drafts.edits["s"].added.len(), 1);
    }
}
