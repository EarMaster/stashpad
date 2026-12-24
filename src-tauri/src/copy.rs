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

//! Puts a stash on the clipboard, the way an AI tool can use it.
//!
//! What it links to travels along, one level deep and limited in size, and what is attached
//! is listed by path so a tool on this machine can open it. The sections are in English on
//! purpose: they are read by the tool, not by the user.

use std::collections::HashMap;
use std::fs;
use std::sync::Arc;

use tauri::State;

use crate::content::{label, ref_ids, ref_pattern, strip_tags};
use crate::models::StashItem;
use crate::state::{DbState, SettingsState};
use crate::uierror::UiError;

/// A referenced stash up to this many characters goes in whole.
const REF_EACH: usize = 2000;
/// All of them together.
const REF_TOTAL: usize = 8000;
/// What goes in of one that did not fit; the rest goes to a file.
const REF_PREVIEW: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefState {
    Open,
    Completed,
    OtherContext,
    /// Deleted, or never reached this device. There is nothing to tell the two apart.
    Gone,
}

#[derive(Debug)]
struct Reference {
    id: String,
    label: String,
    state: RefState,
    /// What goes in: the whole stash, or its opening.
    inline: String,
    /// The whole stash, only when `inline` is not.
    full: Option<String>,
}

/// Turn each link into `[label] (ref N)` and collect what it points at.
///
/// Links inside a referenced stash are reduced to their label and not followed, so stashes
/// that link to each other do not go round in circles.
fn collect_references(
    content: &str,
    context_id: &str,
    strip: bool,
    find: impl Fn(&str) -> Option<StashItem>,
) -> (String, Vec<Reference>) {
    let mut used = 0;
    let mut references = Vec::new();

    for id in ref_ids(content) {
        let target = find(&id).filter(|stash| !stash.deleted);
        let mut reference = Reference {
            // All that is left to name a deleted stash is the text of the link itself.
            label: target
                .as_ref()
                .map(|t| label(&t.content))
                .unwrap_or_default(),
            state: match &target {
                None => RefState::Gone,
                Some(t) if t.context_id != context_id => RefState::OtherContext,
                Some(t) if t.completed => RefState::Completed,
                Some(_) => RefState::Open,
            },
            inline: String::new(),
            full: None,
            id,
        };
        if reference.label.is_empty() {
            let link = ref_pattern()
                .captures_iter(content)
                .find(|link| link[2].eq_ignore_ascii_case(&reference.id));
            reference.label = link.map(|link| link[1].to_string()).unwrap_or_default();
        }

        if let (Some(target), RefState::Open | RefState::Completed) = (target, reference.state) {
            let text = ref_pattern().replace_all(&target.content, "[$1]");
            let text = match strip {
                true => strip_tags(&text),
                false => text.trim().to_string(),
            };
            let length = text.chars().count();
            if length <= REF_EACH && used + length <= REF_TOTAL {
                reference.inline = text;
            } else {
                let opening: String = text.chars().take(REF_PREVIEW).collect();
                reference.inline = opening.trim_end().to_string();
                reference.full = Some(text);
            }
            used += reference.inline.chars().count();
        }
        references.push(reference);
    }

    let body = ref_pattern().replace_all(content, |link: &regex::Captures| {
        let number = references
            .iter()
            .position(|r| link[2].eq_ignore_ascii_case(&r.id));
        match number {
            Some(at) => format!("[{}] (ref {})", &link[1], at + 1),
            // A link inside code, quoted rather than meant.
            None => link[0].to_string(),
        }
    });
    (body.into_owned(), references)
}

/// `files` maps the id of each shortened reference to where its full text is.
fn references_section(references: &[Reference], files: &HashMap<String, String>) -> String {
    let parts = references.iter().enumerate().map(|(at, reference)| {
        let name = match reference.label.as_str() {
            "" => &reference.id,
            label => label,
        };
        let text = match reference.state {
            RefState::Gone => "(This stash was deleted or is no longer available.)".to_string(),
            RefState::OtherContext => {
                "(This stash was moved to another context and is not included.)".to_string()
            }
            state => {
                let status = match state {
                    RefState::Completed => "(completed)\n\n",
                    _ => "",
                };
                let rest = match (&reference.full, files.get(&reference.id)) {
                    (None, _) => String::new(),
                    (Some(_), Some(file)) => format!("\n\n[Truncated. Full text: {}]", file),
                    (Some(_), None) => "\n\n[Truncated.]".to_string(),
                };
                format!("{}{}{}", status, reference.inline, rest)
            }
        };
        format!("## Ref {}: {}\n{}", at + 1, name, text)
    });
    let parts: Vec<String> = parts.collect();
    format!("# REFERENCED STASHES\n\n{}", parts.join("\n\n"))
}

/// The paths of what is attached, and the names of what is not on this device yet.
fn files_section(stash: &StashItem, reference_files: &[String]) -> Option<String> {
    let (here, missing): (Vec<_>, Vec<_>) = stash
        .attachments
        .iter()
        .partition(|a| !a.file_path.trim().is_empty());
    let mut lines: Vec<String> = here.iter().map(|a| a.file_path.clone()).collect();
    lines.extend_from_slice(reference_files);
    lines.extend(missing.iter().map(|a| {
        // Until it is downloaded, a file from an encrypted account has no readable name.
        let name = match crate::envelope::is_envelope(&a.file_name) {
            true => "An attachment",
            false => &a.file_name,
        };
        format!("({} is not on this device yet)", name)
    }));
    (!lines.is_empty()).then(|| format!("# SYSTEM CONTEXT - LOCAL FILES\n{}", lines.join("\n")))
}

/// Copy a stash for pasting into an AI tool.
///
/// `enhanced` takes the AI's version of it, if there is one. `invert` does the opposite of
/// what the settings say about keeping tags.
#[tauri::command]
pub async fn copy_stash(
    state: State<'_, Arc<DbState>>,
    settings_state: State<'_, Arc<SettingsState>>,
    id: String,
    enhanced: bool,
    invert: bool,
) -> Result<(), UiError> {
    let strip = settings_state.lock_settings().strip_tags_on_copy != invert;

    let (stash, body, references) = {
        let db = state.lock_db();
        let stash = db
            .get_stash(&id)
            .map_err(|e| e.to_string())?
            .ok_or("This stash does not exist any more")?;
        let shown = stash
            .enhanced_content
            .as_deref()
            .filter(|text| enhanced && !text.trim().is_empty())
            .unwrap_or(&stash.content);
        let content = match strip {
            true => strip_tags(shown),
            false => shown.to_string(),
        };
        let (body, references) = collect_references(&content, &stash.context_id, strip, |id| {
            db.get_stash(id).unwrap_or_else(|e| {
                log::warn!("Could not read a referenced stash: {}", e);
                None
            })
        });
        (stash, body, references)
    };

    let mut files = HashMap::new();
    let mut paths = Vec::new();
    for reference in &references {
        let Some(full) = reference.full.clone() else {
            continue;
        };
        match write_reference_file(&stash, &reference.id, full).await {
            Ok(path) => {
                files.insert(reference.id.clone(), path.clone());
                paths.push(path);
            }
            Err(e) => log::error!("Failed to write a referenced stash to a file: {}", e),
        }
    }

    let mut sections = vec![body];
    if !references.is_empty() {
        sections.push(references_section(&references, &files));
    }
    sections.extend(files_section(&stash, &paths));
    crate::utils::copy_to_clipboard(sections.join("\n\n---\n")).await
}

/// Write the full text of a referenced stash that was too long to go in, and return where.
///
/// The file lives in the referring stash's own cache folder, under `refs/`, so it is removed
/// with that stash like any attachment. It is rewritten on every copy, so it always holds
/// the target as it was when the copy was made.
async fn write_reference_file(
    stash: &StashItem,
    target_id: &str,
    content: String,
) -> Result<String, UiError> {
    let dir = crate::stashes::get_stash_cache_path(&stash.id, Some(&stash.context_id)).join("refs");
    // `target_id` came out of `ref_pattern`, which lets nothing through but a UUID.
    let path = dir.join(format!("{}.md", target_id));
    crate::utils::run_blocking(move || {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        fs::write(&path, content).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const B: &str = "bbbbbbbb-0000-4000-8000-000000000002";
    const C: &str = "cccccccc-0000-4000-8000-000000000003";

    fn stash(id: &str, content: &str) -> StashItem {
        serde_json::from_value(json!({
            "id": id, "content": content, "contextId": "work",
            "createdAt": "2026-09-01T00:00:00Z",
        }))
        .unwrap()
    }

    fn collect(content: &str, strip: bool, stashes: &[StashItem]) -> (String, Vec<Reference>) {
        collect_references(content, "work", strip, |id| {
            stashes.iter().find(|s| s.id == id).cloned()
        })
    }

    fn section(references: &[Reference]) -> String {
        references_section(references, &HashMap::new())
    }

    #[test]
    fn links_are_numbered_and_their_targets_included_one_level_deep() {
        let stashes = [
            stash(B, &format!("Target text linking [c](stash:{C})")),
            stash(C, "never included"),
        ];
        let (body, refs) = collect(&format!("Do it, see [label](stash:{B})."), false, &stashes);
        assert_eq!(body, "Do it, see [label] (ref 1).");
        assert_eq!(refs[0].inline, "Target text linking [c]");
        let section = section(&refs);
        assert!(section
            .starts_with("# REFERENCED STASHES\n\n## Ref 1: Target text linking c\nTarget text"));
        assert!(!section.contains("never included"));
    }

    #[test]
    fn deleted_and_moved_targets_are_named_but_not_included() {
        let mut moved = stash(C, "Title\nsecret elsewhere");
        moved.context_id = "home".into();
        let mut deleted = stash(B, "thrown away");
        deleted.deleted = true;
        let content = format!("[old](stash:{A}) [bin](stash:{B}) [moved](stash:{C})");
        let (_, refs) = collect(&content, false, &[moved, deleted]);
        let section = section(&refs);
        assert!(section.contains("## Ref 1: old\n(This stash was deleted"));
        assert!(section.contains("## Ref 2: bin\n(This stash was deleted"));
        assert!(section.contains("moved to another context"));
        assert!(!section.contains("secret elsewhere") && !section.contains("thrown away"));
    }

    #[test]
    fn a_completed_target_says_so() {
        let mut done = stash(B, "done");
        done.completed = true;
        let (_, refs) = collect(&format!("[t](stash:{B})"), false, &[done]);
        assert!(section(&refs).ends_with("## Ref 1: done\n(completed)\n\ndone"));
    }

    #[test]
    fn a_long_target_is_shortened_and_points_at_its_file() {
        // Characters, not bytes: cutting one in half would panic.
        let long = "ü".repeat(REF_EACH + 1);
        let (_, refs) = collect(&format!("[t](stash:{B})"), false, &[stash(B, &long)]);
        assert_eq!(refs[0].inline.chars().count(), REF_PREVIEW);
        assert_eq!(refs[0].full.as_deref(), Some(long.as_str()));
        let files = HashMap::from([(B.to_string(), "/cache/refs/b.md".to_string())]);
        assert!(
            references_section(&refs, &files).contains("[Truncated. Full text: /cache/refs/b.md]")
        );
    }

    #[test]
    fn everything_together_is_limited_too() {
        let ids = [
            A,
            B,
            C,
            "dddddddd-0000-4000-8000-000000000004",
            "eeeeeeee-0000-4000-8000-000000000005",
        ];
        let stashes = ids.map(|id| stash(id, &"z".repeat(REF_EACH)));
        let content = ids.map(|id| format!("[x](stash:{id})")).join(" ");
        let (_, refs) = collect(&content, false, &stashes);
        assert_eq!(refs.iter().filter(|r| r.full.is_some()).count(), 1);
    }

    #[test]
    fn tags_go_from_what_is_referenced_as_well() {
        let stashes = [stash(B, "fix it #urgent")];
        let (_, refs) = collect(&format!("[t](stash:{B})"), true, &stashes);
        assert_eq!(refs[0].inline, "fix it");
    }

    #[test]
    fn a_file_that_is_not_here_yet_is_said_not_left_blank() {
        let mut stash = stash(A, "");
        stash.attachments = ["/cache/a.png", "", " "]
            .iter()
            .zip(["a.png", "b.png", "SPE1.1.sealed"])
            .map(|(path, name)| {
                serde_json::from_value(json!({
                    "id": name, "fileName": name, "fileSize": 1, "filePath": path,
                    "createdAt": "2026-09-01T00:00:00Z",
                }))
                .unwrap()
            })
            .collect();
        assert_eq!(
            files_section(&stash, &["/cache/refs/x.md".into()]).unwrap(),
            "# SYSTEM CONTEXT - LOCAL FILES\n/cache/a.png\n/cache/refs/x.md\n\
             (b.png is not on this device yet)\n(An attachment is not on this device yet)"
        );
        stash.attachments.clear();
        assert_eq!(files_section(&stash, &[]), None);
    }
}
