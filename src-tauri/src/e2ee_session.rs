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

//! This installation's key material, and sealing at the sync boundary.
//!
//! Two jobs. It keeps the device key pair and, once unwrapped, the content key. And it
//! seals and opens records as they cross [`crate::sync`] - which is the seam the whole
//! design hangs on.
//!
//! **Why here and not in the webview.** Sealing on the way out and opening on the way in
//! means the TypeScript above the adapter keeps handling plaintext: the merge logic, the
//! last-write-wins comparison, the pending flags and the ordering channel are all unchanged
//! and unaware. There is no crypto in Svelte, no key crossing the IPC boundary, and one
//! place to audit.
//!
//! The safety rule the whole client obeys, stated once here because breaking it destroys
//! data rather than merely failing:
//!
//! > **A value this installation cannot open must never be written into a local row, and
//! > must never enter the push queue.**
//!
//! `db.rs` has two write origins. `SyncImport` stores without flagging; `LocalEdit` stamps
//! the row pending so it is pushed back up. A value that cannot be opened, stored as a
//! placeholder and then edited, is pushed as if it were the record - which is how a stash
//! is lost for good rather than temporarily. So an unopenable record is dropped from the
//! merge and reported, never substituted.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::e2ee::{self, ContentKey, DeviceKeypair};
use crate::envelope::{self, Binding, Field, Kind};
use crate::state::lock_or_recover;
use crate::uierror::UiError;
use crate::utils::{get_app_dir, write_private};

/// A content key, and what it is the key to.
///
/// The account belongs to the key because a sync may still be running when the user signs
/// out and links another one. Sealing the second account's stashes with the first one's key
/// stores them where nobody can ever open them, so every use says whose data it is about.
struct HeldKey {
    key: ContentKey,
    /// Which generation of content key this is.
    epoch: u32,
    user_id: String,
}

/// The content key, once something has unwrapped it.
static HELD: Mutex<Option<HeldKey>> = Mutex::new(None);

/// What this installation has seen of an account's encryption, kept across restarts.
///
/// The first two only ever become true. Encryption cannot be switched off again, so a server
/// that says otherwise is not to be believed: it would be asking for everything in the clear.
/// Nothing in here is secret, and it has to be readable while the credential store is not, so
/// the file is an ordinary one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct AccountMark {
    /// The account has a content key, whether or not this installation has it too. From then
    /// on nothing leaves here unsealed.
    encrypted: bool,
    /// The account has finished converting. Until then plaintext and sealed records
    /// legitimately coexist, so a plaintext field is left as it is. Afterwards one that
    /// arrives is either a bug or a server injecting content it was never able to seal, and
    /// accepting it would let the server write into an encrypted account at will.
    sealed: bool,
    /// Records of the cloud that did not open here.
    unreadable: BTreeSet<String>,
    /// The key they did not open with, by its fingerprint.
    unreadable_with: Option<String>,
    /// The key, by its fingerprint, that every attachment is sealed with. With it nothing is
    /// left to convert, whatever the server says. It could otherwise go on asking for files of
    /// its own to be sealed as the user's.
    attachments_sealed_with: Option<String>,
}

/// The marks by user id. `None` until they are read.
static MARKS: Mutex<Option<HashMap<String, AccountMark>>> = Mutex::new(None);

fn marks_path() -> PathBuf {
    get_app_dir().join("account_marks.json")
}

/// Run `body` on an account's mark, and write the marks down if it changed anything.
fn with_mark<T>(user_id: &str, body: impl FnOnce(&mut AccountMark) -> T) -> T {
    let mut marks = lock_or_recover(&MARKS);
    let marks = marks.get_or_insert_with(|| {
        let stored = if cfg!(test) {
            None
        } else {
            fs::read(marks_path()).ok()
        };
        stored
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    });
    let mut mark = marks.get(user_id).cloned().unwrap_or_default();
    let result = body(&mut mark);
    if marks.get(user_id).unwrap_or(&AccountMark::default()) != &mark {
        marks.insert(user_id.to_string(), mark);
        if !cfg!(test) {
            let saved = serde_json::to_vec(marks)
                .map_err(|e| e.to_string())
                .and_then(|text| write_private(&marks_path(), &text).map_err(|e| e.to_string()));
            if let Err(e) = saved {
                log::warn!("Could not remember the account's encryption state: {}", e);
            }
        }
    }
    result
}

/// Record that this account is encrypted.
pub fn mark_encrypted(user_id: &str) {
    with_mark(user_id, |mark| mark.encrypted = true);
}

/// Record that this account is fully sealed.
pub fn mark_sealed(user_id: &str) {
    with_mark(user_id, |mark| {
        mark.encrypted = true;
        mark.sealed = true;
    });
}

fn is_sealed(user_id: &str) -> bool {
    with_mark(user_id, |mark| mark.sealed)
}

/// Whether this account is known to be encrypted, even if this installation is locked.
pub fn is_encrypted(user_id: &str) -> bool {
    with_mark(user_id, |mark| mark.encrypted) || known_key(user_id).is_some()
}

/// The fingerprint of the key held for this account.
fn held_fingerprint(user_id: &str) -> Option<String> {
    let held = lock_or_recover(&HELD);
    held.as_ref()
        .filter(|held| held.user_id == user_id)
        .map(|held| KnownKey::of(&held.key, held.epoch).fingerprint)
}

/// Keep track of which records of the cloud do not open here, and return how many there are.
///
/// The server sends a record once. Without this, one that did not open was only ever noticed
/// by the sync it arrived with, and every later one reported a success. `everything` says
/// that these are all the account's records rather than some that changed.
pub fn note_records(
    user_id: &str,
    unreadable: &[String],
    readable: &[String],
    everything: bool,
) -> usize {
    let key = held_fingerprint(user_id);
    with_mark(user_id, |mark| {
        if everything {
            mark.unreadable.clear();
        }
        for id in readable {
            mark.unreadable.remove(id);
        }
        mark.unreadable.extend(unreadable.iter().cloned());
        if mark.unreadable.is_empty() {
            mark.unreadable_with = None;
        } else if everything || !unreadable.is_empty() {
            mark.unreadable_with = key;
        }
        mark.unreadable.len()
    })
}

/// Record that every attachment of the account is sealed with the key held now.
pub fn mark_attachments_sealed(user_id: &str) {
    let key = held_fingerprint(user_id);
    with_mark(user_id, |mark| mark.attachments_sealed_with = key);
}

/// Whether [`mark_attachments_sealed`] was recorded for the key held now.
pub fn attachments_are_sealed(user_id: &str) -> bool {
    let key = held_fingerprint(user_id);
    key.is_some() && with_mark(user_id, |mark| mark.attachments_sealed_with == key)
}

/// Whether there is another key now than the one some records did not open with.
pub fn may_open_more(user_id: &str) -> bool {
    let key = held_fingerprint(user_id);
    with_mark(user_id, |mark| {
        !mark.unreadable.is_empty() && key.is_some() && mark.unreadable_with != key
    })
}

/// The key to seal this account's data with. `None` for an account without encryption.
fn key_to_seal<'a>(
    held: &'a Option<HeldKey>,
    user_id: &str,
) -> Result<Option<&'a HeldKey>, UiError> {
    match held {
        Some(held) if held.user_id == user_id => Ok(Some(held)),
        Some(_) => Err("The key on this device belongs to another account".into()),
        None if is_encrypted(user_id) => Err(UiError::new(
            "e2ee.locked",
            "This installation cannot read this encrypted account yet",
        )),
        None => Ok(None),
    }
}

/// Where the device key pair lives, sealed by the same protection as every other local
/// secret: the OS credential store, or the device passphrase where there is none.
fn device_key_path() -> PathBuf {
    get_app_dir().join("device_key.enc")
}

/// Load this installation's key pair, creating one the first time.
///
/// The secret is sealed before it touches the disk. On a machine with a working credential
/// store that is a key from the store; on one without, it is the device passphrase - and if
/// the user declined a passphrase there is nowhere safe to keep it, so enrolment is refused
/// rather than the key being written somewhere anyone could read.
pub fn load_or_create_device_keypair() -> Result<DeviceKeypair, UiError> {
    /// So that two callers at the same time do not each make one.
    static LOADING: Mutex<()> = Mutex::new(());
    let _loading = lock_or_recover(&LOADING);

    load_or_create_keypair(
        &device_key_path(),
        crate::localkey::is_unlocked(),
        seal_local,
        open_local,
    )
}

/// [`load_or_create_device_keypair`] for a file and a protection of its own.
///
/// `unlocked` is whether what protects local secrets is there at all. Without it a file that
/// does not open says nothing; with it, the key the file was sealed with is gone - a
/// passphrase was forgotten, a credential store emptied. That used to be the end: the file
/// stayed, every start failed on it, and neither an approval nor the recovery code could let
/// this installation back in. Now it gets a new pair, and has to be approved again. The old
/// file is kept, in case its key turns up after all.
fn load_or_create_keypair(
    path: &Path,
    unlocked: bool,
    seal: impl Fn(&[u8]) -> Option<String>,
    open: impl Fn(&str) -> Option<Vec<u8>>,
) -> Result<DeviceKeypair, UiError> {
    let read = |path: &Path| -> std::io::Result<Option<DeviceKeypair>> {
        let bytes: Option<[u8; 32]> =
            open(fs::read_to_string(path)?.trim()).and_then(|bytes| bytes.try_into().ok());
        Ok(bytes.map(DeviceKeypair::from_secret_bytes))
    };
    let cannot_save = |e: std::io::Error| format!("Could not save the key: {}", e);

    match read(path) {
        Ok(Some(keypair)) => return Ok(keypair),
        Ok(None) if !unlocked => {
            return Err(UiError::new(
                "e2ee.device_key_unopenable",
                "This installation's key could not be opened on this machine",
            ))
        }
        Ok(None) => {
            let earlier = set_aside(path)
                .into_iter()
                .find_map(|file| Some((read(&file).ok()??, file)));
            fs::rename(path, aside_path(path)).map_err(cannot_save)?;
            if let Some((keypair, file)) = earlier {
                log::info!("An earlier key of this installation opens again, using it");
                fs::rename(file, path).map_err(cannot_save)?;
                return Ok(keypair);
            }
            log::warn!("This installation's key does not open any more, making a new one");
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Could not read this installation's key: {}", e).into()),
    }

    let keypair = DeviceKeypair::generate();
    let sealed = seal(keypair.secret_bytes().as_slice()).ok_or_else(|| {
        UiError::new(
            "e2ee.nowhere_safe",
            "There is nowhere safe on this machine to keep an encryption key",
        )
    })?;
    write_private(path, sealed.as_bytes()).map_err(cannot_save)?;
    Ok(keypair)
}

/// Where a key file that does not open goes.
fn aside_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".old-{}", crate::time::now_ms()));
    PathBuf::from(name)
}

/// The key files that did not open once, see [`aside_path`].
fn set_aside(path: &Path) -> Vec<PathBuf> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}.old-", name.to_string_lossy());
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect()
}

/// What this installation remembers of an account's content key, so that no other can take
/// its place.
///
/// A wrapped key does not say who wrapped it, and the check value beside it comes from the
/// same server. One that was taken over could therefore hand out a key of its own at any
/// start, and read everything written from then on. It cannot any more once this installation
/// has held the real one. The first time, it still has to believe the server.
///
/// There is no way to change an account's key yet, so another epoch is refused as well: the
/// epoch too is only what the server says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct KnownKey {
    epoch: u32,
    /// SHA-256 of the key.
    fingerprint: String,
}

impl KnownKey {
    fn of(key: &ContentKey, epoch: u32) -> Self {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use sha2::{Digest, Sha256};
        Self {
            epoch,
            fingerprint: STANDARD.encode(Sha256::digest(key.as_slice())),
        }
    }
}

/// The accounts' keys this installation knows, by user id. `None` until they are read.
static KNOWN: Mutex<Option<HashMap<String, KnownKey>>> = Mutex::new(None);

fn known_keys_path() -> PathBuf {
    get_app_dir().join("account_keys.enc")
}

/// Run `body` on the known keys, reading them first if that has not happened.
fn with_known<T>(body: impl FnOnce(&mut HashMap<String, KnownKey>) -> T) -> T {
    let mut known = lock_or_recover(&KNOWN);
    if known.is_none() {
        let stored = if cfg!(test) { None } else { read_known_keys() };
        // Not remembered as read while there is nothing to open them with yet.
        if stored.is_none() && !cfg!(test) && !crate::localkey::is_unlocked() {
            return body(&mut HashMap::new());
        }
        *known = Some(stored.unwrap_or_default());
    }
    body(known.get_or_insert_with(HashMap::new))
}

fn read_known_keys() -> Option<HashMap<String, KnownKey>> {
    let sealed = fs::read_to_string(known_keys_path()).ok()?;
    let opened = open_local(sealed.trim())?;
    serde_json::from_slice(&opened).ok()
}

fn known_key(user_id: &str) -> Option<KnownKey> {
    with_known(|known| known.get(user_id).cloned())
}

/// Remember an account's key, replacing what was known.
fn remember_key(user_id: &str, key: &ContentKey, epoch: u32) {
    let entry = KnownKey::of(key, epoch);
    let text = with_known(|known| {
        if known.get(user_id) == Some(&entry) {
            return None;
        }
        known.insert(user_id.to_string(), entry);
        serde_json::to_vec(known).ok()
    });
    let Some(text) = text else { return };
    if cfg!(test) {
        return;
    }
    let saved = seal_local(&text)
        .ok_or_else(|| "nothing to seal it with".to_string())
        .and_then(|sealed| {
            write_private(&known_keys_path(), sealed.as_bytes()).map_err(|e| e.to_string())
        });
    if let Err(e) = saved {
        log::warn!("Could not remember the account's key: {}", e);
    }
}

/// Seal bytes with whatever protects local secrets on this machine.
fn seal_local(bytes: &[u8]) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    // The device passphrase path takes precedence when one is set; otherwise the OS
    // credential store's key. `localkey` already encodes which applies here.
    crate::localkey::seal_secret(&STANDARD.encode(bytes))
}

fn open_local(sealed: &str) -> Option<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let inner = crate::localkey::open_secret(sealed)?;
    STANDARD.decode(inner).ok()
}

/// Hold an account's content key for this session.
fn set_content_key(key: ContentKey, epoch: u32, user_id: &str) {
    *lock_or_recover(&HELD) = Some(HeldKey {
        key,
        epoch,
        user_id: user_id.to_string(),
    });
}

/// Forget it - on logout, and when another account is linked.
pub fn clear_content_key() {
    *lock_or_recover(&HELD) = None;
}

/// Whether this installation holds the content key of this account.
pub fn is_unlocked(user_id: &str) -> bool {
    lock_or_recover(&HELD)
        .as_ref()
        .is_some_and(|held| held.user_id == user_id)
}

// ---------------------------------------------------------------------------------------
// Sealing at the sync boundary
// ---------------------------------------------------------------------------------------

/// A record that could not be opened, so the merge can drop it rather than store it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadableRecord {
    pub id: String,
    pub reason: String,
}

/// Seal a stash-sync payload on its way out, and stamp the format version.
///
/// A no-op for an account that has not turned encryption on. For one that has, and that this
/// installation holds no key of, it fails, and nothing may be sent.
pub fn seal_stash_payload(payload: &mut serde_json::Value, user_id: &str) -> Result<(), UiError> {
    let guard = lock_or_recover(&HELD);
    let Some(held) = key_to_seal(&guard, user_id)? else {
        return Ok(());
    };

    // The server reads this to decide whether this build may be served at all. Setting it
    // is the client's claim that it understands the format.
    payload["cryptoVersion"] = serde_json::json!(1);

    let Some(stashes) = payload["stashes"].as_array_mut() else {
        return Ok(());
    };

    for stash in stashes.iter_mut() {
        let id = stash["id"].as_str().unwrap_or_default().to_string();

        strip_attachment_details(stash);

        // A tombstone carries no text: the server stores none for one, and sealing an empty
        // string would only add a blob nobody reads. So the text is removed here rather
        // than skipped - the local row keeps it after a delete, and skipping sealing used
        // to send it along in the clear.
        if stash["deleted"].as_bool().unwrap_or(false) {
            stash["content"] = serde_json::json!("");
            stash["enhancedContent"] = serde_json::Value::Null;
            continue;
        }

        seal_field(stash, "content", held, &id, Kind::Stash, Field::Content)?;
        seal_field(
            stash,
            "enhancedContent",
            held,
            &id,
            Kind::Stash,
            Field::EnhancedContent,
        )?;
    }
    Ok(())
}

/// Reduce each attachment in a pushed stash to its id and deleted flag.
///
/// Its name, type and size already travel sealed, in the descriptor `seal_attachment`
/// builds and the upload stores - together with the file's own key. This installation keeps
/// no copy of that descriptor, so it cannot send it again, and sending the local plaintext
/// instead is what went wrong: the server wrote it over the descriptor, the key was lost,
/// and the file name was back on the server in the clear. The id is all a push needs to
/// file an attachment under its stash, and the flag to say it was removed.
fn strip_attachment_details(stash: &mut serde_json::Value) {
    let Some(attachments) = stash["attachments"].as_array_mut() else {
        return;
    };
    for attachment in attachments.iter_mut() {
        if let Some(fields) = attachment.as_object_mut() {
            fields.retain(|name, _| name == "id" || name == "deleted");
        }
    }
}

/// Open a stash-sync response on its way in.
///
/// Records that cannot be opened are removed from `synced` and returned, so the caller can
/// report them. They are never written locally - see the rule in the module notes. That
/// includes every sealed record when there is no key for this account.
pub fn open_stash_response(body: &mut serde_json::Value, user_id: &str) -> Vec<UnreadableRecord> {
    let mut unreadable = Vec::new();

    let guard = lock_or_recover(&HELD);
    let held = guard.as_ref().filter(|held| held.user_id == user_id);

    let Some(stashes) = body["synced"].as_array_mut() else {
        return unreadable;
    };

    stashes.retain_mut(|stash| {
        let id = stash["id"].as_str().unwrap_or_default().to_string();

        for (field, which) in [
            ("content", Field::Content),
            ("enhancedContent", Field::EnhancedContent),
        ] {
            if let Err(reason) = open_field(stash, field, held, user_id, &id, Kind::Stash, which) {
                log::warn!("Dropping stash {} from this sync: {}", id, reason);
                unreadable.push(UnreadableRecord {
                    id: id.clone(),
                    reason: reason.message,
                });
                return false;
            }
        }
        true
    });

    unreadable
}

/// Seal a context-sync payload. Name, description and rules travel together.
pub fn seal_context_payload(payload: &mut serde_json::Value, user_id: &str) -> Result<(), UiError> {
    let guard = lock_or_recover(&HELD);
    let Some(held) = key_to_seal(&guard, user_id)? else {
        return Ok(());
    };

    payload["cryptoVersion"] = serde_json::json!(1);

    let Some(contexts) = payload["contexts"].as_array_mut() else {
        return Ok(());
    };

    for ctx in contexts.iter_mut() {
        let id = ctx["id"].as_str().unwrap_or_default().to_string();
        // As for a stash: a deleted context leaves without its name, description or rules.
        if ctx["deleted"].as_bool().unwrap_or(false) {
            ctx["name"] = serde_json::json!("");
            ctx["description"] = serde_json::Value::Null;
            ctx["rules"] = serde_json::json!([]);
            continue;
        }

        seal_field(ctx, "name", held, &id, Kind::Context, Field::Name)?;
        seal_field(
            ctx,
            "description",
            held,
            &id,
            Kind::Context,
            Field::Description,
        )?;

        // `rules` is an array on the wire, and an envelope is a scalar, so a sealed list
        // travels as a single string element. The server's untagged reader accepts either.
        if let Some(rules) = ctx["rules"].as_array() {
            if !rules.is_empty() {
                let json = serde_json::to_string(rules).unwrap_or_else(|_| "[]".into());
                let sealed = envelope::seal(
                    &held.key,
                    &json,
                    &Binding {
                        user_id,
                        kind: Kind::Context,
                        record_id: &id,
                        field: Field::Rules,
                        epoch: held.epoch,
                    },
                )
                .map_err(|e| format!("{:?}", e))?;
                ctx["rules"] = serde_json::json!([sealed]);
            }
        }
    }
    Ok(())
}

/// Open a context-sync response.
pub fn open_context_response(body: &mut serde_json::Value, user_id: &str) -> Vec<UnreadableRecord> {
    let mut unreadable = Vec::new();

    let guard = lock_or_recover(&HELD);
    let held = guard.as_ref().filter(|held| held.user_id == user_id);

    let Some(contexts) = body["synced"].as_array_mut() else {
        return unreadable;
    };

    contexts.retain_mut(|ctx| {
        let id = ctx["id"].as_str().unwrap_or_default().to_string();

        for (field, which) in [("name", Field::Name), ("description", Field::Description)] {
            if let Err(reason) = open_field(ctx, field, held, user_id, &id, Kind::Context, which) {
                log::warn!("Dropping context {} from this sync: {}", id, reason);
                unreadable.push(UnreadableRecord {
                    id: id.clone(),
                    reason: reason.message,
                });
                return false;
            }
        }

        // The sealed-rules case: a one-element array holding an envelope. A sealed account
        // has no other, apart from an empty one: see `AccountMark::sealed`.
        let sealed_rules = ctx["rules"].as_array().and_then(|r| match r.as_slice() {
            [serde_json::Value::String(s)] if envelope::is_envelope(s) => Some(s.clone()),
            _ => None,
        });

        if let Some(sealed) = sealed_rules {
            match open_value(held, &sealed, &id, Kind::Context, Field::Rules) {
                Ok(json) => {
                    ctx["rules"] =
                        serde_json::from_str(&json).unwrap_or_else(|_| serde_json::json!([]));
                }
                Err(reason) => {
                    log::warn!("Dropping context {} from this sync: {}", id, reason);
                    unreadable.push(UnreadableRecord {
                        id: id.clone(),
                        reason: reason.message,
                    });
                    return false;
                }
            }
        } else if is_sealed(user_id) && ctx["rules"].as_array().is_some_and(|r| !r.is_empty()) {
            log::warn!("Dropping context {} from this sync: readable rules", id);
            unreadable.push(UnreadableRecord {
                id: id.clone(),
                reason: "plaintext on an encrypted account".into(),
            });
            return false;
        }
        true
    });

    unreadable
}

fn seal_field(
    record: &mut serde_json::Value,
    field: &str,
    held: &HeldKey,
    record_id: &str,
    kind: Kind,
    which: Field,
) -> Result<(), UiError> {
    let Some(plaintext) = record[field].as_str() else {
        // Absent or null. A null description means "there is none", which is not the same
        // as an empty one and must not become a blob.
        return Ok(());
    };
    let binding = Binding {
        user_id: &held.user_id,
        kind,
        record_id,
        field: which,
        epoch: held.epoch,
    };
    // Already sealed, and so left alone: only what opens as this field of this record. A note
    // may well begin like an envelope, one pasted from a log for example, and going by how it
    // begins sent such a note out readable.
    if envelope::open(&held.key, held.epoch, plaintext, &binding).is_ok() {
        return Ok(());
    }

    let sealed = envelope::seal(&held.key, plaintext, &binding)
        .map_err(|e| format!("could not encrypt {}: {:?}", field, e))?;

    record[field] = serde_json::Value::String(sealed);
    Ok(())
}

fn open_field(
    record: &mut serde_json::Value,
    field: &str,
    held: Option<&HeldKey>,
    user_id: &str,
    record_id: &str,
    kind: Kind,
    which: Field,
) -> Result<(), UiError> {
    let Some(value) = record[field].as_str() else {
        return Ok(());
    };
    if !envelope::is_envelope(value) {
        if is_sealed(user_id) && !value.is_empty() {
            // See `AccountMark::sealed`: dropped like a record that will not open.
            return Err("plaintext on an encrypted account".into());
        }
        // Plaintext, from an account part-way through converting. Leave it alone.
        return Ok(());
    }
    if held.is_none() && envelope::parse(value).is_err() {
        // An account without encryption may well hold a note that starts like an envelope.
        return Ok(());
    }

    let plaintext = open_value(held, value, record_id, kind, which)?;
    record[field] = serde_json::Value::String(plaintext);
    Ok(())
}

fn open_value(
    held: Option<&HeldKey>,
    value: &str,
    record_id: &str,
    kind: Kind,
    field: Field,
) -> Result<String, UiError> {
    let held = held.ok_or("this installation is locked")?;
    envelope::open(
        &held.key,
        held.epoch,
        value,
        &Binding {
            user_id: &held.user_id,
            kind,
            record_id,
            field,
            epoch: held.epoch,
        },
    )
    .map_err(|e| format!("{:?}", e).into())
}

/// An attachment's bytes, sealed, plus the metadata blob that describes them.
pub struct SealedAttachment {
    /// What goes to the object store. Its length is what the server records as `file_size`.
    pub bytes: Vec<u8>,
    /// Name, MIME type, syntax, the plaintext size and the wrapped per-file key, as one
    /// sealed value that travels in the `file_name` column.
    pub metadata: String,
}

/// Seal an attachment for upload.
///
/// The per-file key exists for two reasons. Devices upload independently and offline, so a
/// per-file key means no nonce is ever reused across files without any coordination. And it
/// is the only shape that lets one file be handed over later - to the MCP proxy, say -
/// without handing over anything that opens the rest of the account.
///
/// Name, MIME type and syntax are sealed together rather than separately: three envelopes
/// would triple the overhead on a row that is mostly metadata, and would make "name from
/// one record, type from another" something the additional data has to defend against. One
/// blob makes that impossible by construction.
pub fn seal_attachment(
    plaintext: &[u8],
    file_name: &str,
    mime_type: Option<&str>,
    syntax: Option<&str>,
    attachment_id: &str,
    user_id: &str,
) -> Result<Option<SealedAttachment>, UiError> {
    use chacha20poly1305::{
        aead::{Aead, KeyInit},
        XChaCha20Poly1305, XNonce,
    };
    use rand::RngCore;

    let guard = lock_or_recover(&HELD);
    let Some(held) = key_to_seal(&guard, user_id)? else {
        return Ok(None);
    };

    let mut file_key = Zeroizing::new([0u8; 32]);
    rand::thread_rng().fill_bytes(file_key.as_mut());
    let nonce: [u8; 24] = rand::random();

    let cipher = XChaCha20Poly1305::new_from_slice(file_key.as_slice())
        .map_err(|_| "bad file key".to_string())?;
    let ciphertext = cipher
        .encrypt(XNonce::from_slice(&nonce), plaintext)
        .map_err(|_| "could not encrypt the attachment".to_string())?;

    let mut bytes = Vec::with_capacity(24 + ciphertext.len());
    bytes.extend_from_slice(&nonce);
    bytes.extend_from_slice(&ciphertext);

    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let descriptor = serde_json::json!({
        "n": file_name,
        "m": mime_type,
        "s": syntax,
        // The plaintext length, for the other devices' interface. What the server records
        // is the stored length, which is this plus the nonce and tag.
        "z": plaintext.len(),
        "k": STANDARD.encode(file_key.as_slice()),
    })
    .to_string();

    let metadata = envelope::seal(
        &held.key,
        &descriptor,
        &Binding {
            user_id,
            kind: Kind::Attachment,
            record_id: attachment_id,
            field: Field::Meta,
            epoch: held.epoch,
        },
    )
    .map_err(|e| format!("could not encrypt the attachment details: {:?}", e))?;

    Ok(Some(SealedAttachment { bytes, metadata }))
}

/// Open an attachment's metadata blob, and with it the key for its bytes.
pub fn open_attachment_metadata(
    sealed: &str,
    attachment_id: &str,
    user_id: &str,
) -> Result<Option<AttachmentDetails>, UiError> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    if !envelope::is_envelope(sealed) {
        if is_sealed(user_id) {
            // See `AccountMark::sealed`.
            return Err("plaintext attachment details on an encrypted account".into());
        }
        // Plaintext, from before this account was converted. Nothing to open.
        return Ok(None);
    }

    let guard = lock_or_recover(&HELD);
    let held = guard.as_ref().filter(|held| held.user_id == user_id);
    let json = open_value(held, sealed, attachment_id, Kind::Attachment, Field::Meta)?;

    let value: serde_json::Value =
        serde_json::from_str(&json).map_err(|e| format!("damaged attachment details: {}", e))?;

    let key_bytes = STANDARD
        .decode(value["k"].as_str().unwrap_or_default())
        .map_err(|_| "damaged attachment key".to_string())?;
    if key_bytes.len() != 32 {
        return Err("attachment key is the wrong size".into());
    }
    let mut file_key = Zeroizing::new([0u8; 32]);
    file_key.copy_from_slice(&key_bytes);

    Ok(Some(AttachmentDetails {
        file_name: value["n"].as_str().unwrap_or_default().to_string(),
        mime_type: value["m"].as_str().map(str::to_string),
        syntax: value["s"].as_str().map(str::to_string),
        plaintext_size: value["z"].as_u64().unwrap_or(0) as i64,
        file_key,
    }))
}

/// What an attachment's sealed metadata describes.
pub struct AttachmentDetails {
    pub file_name: String,
    pub mime_type: Option<String>,
    pub syntax: Option<String>,
    pub plaintext_size: i64,
    file_key: Zeroizing<[u8; 32]>,
}

/// Decrypt downloaded bytes with the key from the metadata blob.
pub fn open_attachment_bytes(
    details: &AttachmentDetails,
    stored: &[u8],
) -> Result<Vec<u8>, UiError> {
    use chacha20poly1305::{
        aead::{Aead, KeyInit},
        XChaCha20Poly1305, XNonce,
    };

    if stored.len() < 24 + 16 {
        return Err(UiError::new(
            "e2ee.attachment_truncated",
            "the stored file is too short to be intact",
        ));
    }
    let cipher = XChaCha20Poly1305::new_from_slice(details.file_key.as_slice())
        .map_err(|_| "bad file key".to_string())?;
    cipher
        .decrypt(XNonce::from_slice(&stored[..24]), &stored[24..])
        .map_err(|_| {
            UiError::new(
                "e2ee.attachment_undecryptable",
                "this file could not be decrypted",
            )
        })
}

/// Unwrap the content key with this installation's key pair.
pub fn unlock_with_device(
    keypair: &DeviceKeypair,
    wrapped: &str,
    user_id: &str,
    epoch: u32,
    verifier: &str,
) -> Result<(), UiError> {
    let key = e2ee::unwrap_with_device(keypair, wrapped, user_id, epoch)?;
    check_verifier(&key, verifier)?;
    if known_key(user_id).is_some_and(|known| known != KnownKey::of(&key, epoch)) {
        log::error!("The server sent another content key than the one this account has");
        return Err(UiError::new(
            "e2ee.key_changed",
            "The server sent another key than the one this account has",
        ));
    }
    hold(key, epoch, user_id);
    Ok(())
}

/// Unwrap it with a recovery code the user typed.
///
/// The server never sees the code, so only somebody who holds the real key can have wrapped
/// it with that. This one is therefore trusted over what is remembered.
pub fn unlock_with_recovery(
    typed: &str,
    salt: &str,
    wrapped: &str,
    user_id: &str,
    epoch: u32,
    verifier: &str,
) -> Result<(), UiError> {
    let key = e2ee::unwrap_with_recovery(typed, salt, wrapped, user_id, epoch)?;
    check_verifier(&key, verifier)?;
    hold(key, epoch, user_id);
    Ok(())
}

/// Check a freshly unwrapped key against the verifier before trusting it.
///
/// Without this, the wrong key surfaces later as a record that will not open, which reads
/// as data loss rather than as "that was the wrong code".
fn check_verifier(key: &ContentKey, verifier: &str) -> Result<(), UiError> {
    // Every encrypted account has one, so a missing one is a failed check.
    if verifier.is_empty() || !e2ee::check_verifier(key, verifier) {
        return Err(UiError::new(
            "e2ee.wrong_account_key",
            "That key does not belong to this account",
        ));
    }
    Ok(())
}

/// Use an account's key from now on, and know it again after a restart.
pub fn hold(key: ContentKey, epoch: u32, user_id: &str) {
    remember_key(user_id, &key, epoch);
    mark_encrypted(user_id);
    set_content_key(key, epoch, user_id);
}

/// A copy of this account's raw key bytes and their epoch, for a caller that has to wrap the
/// key onward.
pub fn content_key(user_id: &str) -> Option<(Zeroizing<[u8; 32]>, u32)> {
    lock_or_recover(&HELD)
        .as_ref()
        .filter(|held| held.user_id == user_id)
        .map(|held| (Zeroizing::new(*held.key), held.epoch))
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "11111111-1111-4111-8111-111111111111";

    /// The content key is process-wide state, and cargo runs tests in parallel, so every
    /// test that touches it takes this first. Without it they clear each other's key
    /// mid-assertion and fail in a way that looks like a crypto bug and is not.
    ///
    /// `lock_or_recover` rather than `.lock().unwrap()`: one failing test would otherwise
    /// poison the mutex and every later test would panic on the lock instead of running.
    pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn with_key<T>(body: impl FnOnce() -> T) -> T {
        let _guard = lock_or_recover(&TEST_LOCK);
        set_content_key(e2ee::new_content_key(), 1, USER);
        let out = body();
        clear_content_key();
        out
    }

    fn stash_payload() -> serde_json::Value {
        serde_json::json!({
            "deviceId": "device-a",
            "stashes": [{
                "id": "22222222-2222-4222-8222-222222222222",
                "content": "the original text",
                "enhancedContent": "the rewritten text",
                "deleted": false
            }]
        })
    }

    #[test]
    fn a_payload_round_trips_through_the_boundary() {
        with_key(|| {
            let mut payload = stash_payload();
            seal_stash_payload(&mut payload, USER).expect("seal");

            let sealed = payload["stashes"][0]["content"].as_str().unwrap();
            assert!(envelope::is_envelope(sealed), "content must be sealed");
            assert!(envelope::is_envelope(
                payload["stashes"][0]["enhancedContent"].as_str().unwrap()
            ));
            assert_eq!(payload["cryptoVersion"], 1);

            // The response shape the server returns.
            let mut body = serde_json::json!({ "synced": payload["stashes"].clone() });
            let unreadable = open_stash_response(&mut body, USER);
            assert!(unreadable.is_empty());
            assert_eq!(body["synced"][0]["content"], "the original text");
            assert_eq!(body["synced"][0]["enhancedContent"], "the rewritten text");
        });
    }

    /// An attachment's plaintext name, type and size must not leave with the push: they
    /// travel sealed in the descriptor, and the server once wrote this copy over it.
    #[test]
    fn a_push_carries_no_attachment_details() {
        with_key(|| {
            let mut payload = stash_payload();
            payload["stashes"][0]["attachments"] = serde_json::json!([{
                "id": "44444444-4444-4444-8444-444444444444",
                "fileName": "Q3-layoffs.xlsx",
                "fileSize": 9001,
                "mimeType": "application/vnd.ms-excel",
                "syntax": null
            }]);
            seal_stash_payload(&mut payload, USER).expect("seal");

            assert_eq!(
                payload["stashes"][0]["attachments"],
                serde_json::json!([{ "id": "44444444-4444-4444-8444-444444444444" }])
            );
            assert!(!payload.to_string().contains("Q3-layoffs"));
        });
    }

    #[test]
    fn without_a_key_attachment_details_are_sent_as_before() {
        let _guard = lock_or_recover(&TEST_LOCK);
        clear_content_key();
        let mut payload = stash_payload();
        payload["stashes"][0]["attachments"] =
            serde_json::json!([{ "id": "a", "fileName": "shot.png", "fileSize": 5 }]);
        seal_stash_payload(&mut payload, USER).expect("seal");
        assert_eq!(
            payload["stashes"][0]["attachments"][0]["fileName"],
            "shot.png"
        );
    }

    #[test]
    fn without_a_key_nothing_is_touched() {
        let _guard = lock_or_recover(&TEST_LOCK);
        clear_content_key();
        let mut payload = stash_payload();
        seal_stash_payload(&mut payload, USER).expect("seal");
        assert_eq!(payload["stashes"][0]["content"], "the original text");
        assert!(payload["cryptoVersion"].is_null());
    }

    /// A tombstone carries no text, and the local row still holds it after a delete - so it
    /// has to be removed on the way out, not merely left unsealed.
    #[test]
    fn a_delete_leaves_without_its_text() {
        with_key(|| {
            let mut payload = stash_payload();
            payload["stashes"][0]["deleted"] = serde_json::json!(true);
            seal_stash_payload(&mut payload, USER).expect("seal");
            assert_eq!(payload["stashes"][0]["content"], "");
            assert!(payload["stashes"][0]["enhancedContent"].is_null());
            assert!(!payload.to_string().contains("the original text"));
        });
    }

    #[test]
    fn a_deleted_context_leaves_without_its_name_or_rules() {
        with_key(|| {
            let mut payload = serde_json::json!({
                "contexts": [{
                    "id": "55555555-5555-4555-8555-555555555555",
                    "name": "Steuer 2026",
                    "description": "Belege",
                    "rules": [{ "ruleType": "process", "value": "excel.exe" }],
                    "deleted": true
                }]
            });
            seal_context_payload(&mut payload, USER).expect("seal");
            let ctx = &payload["contexts"][0];
            assert_eq!(ctx["name"], "");
            assert!(ctx["description"].is_null());
            assert_eq!(ctx["rules"], serde_json::json!([]));
        });
    }

    /// A record pushed back unchanged is already sealed; sealing again would nest one
    /// envelope inside another and the outer one would open to ciphertext.
    #[test]
    fn an_already_sealed_value_is_not_sealed_twice() {
        with_key(|| {
            let mut payload = stash_payload();
            seal_stash_payload(&mut payload, USER).expect("first");
            let once = payload["stashes"][0]["content"]
                .as_str()
                .unwrap()
                .to_string();

            seal_stash_payload(&mut payload, USER).expect("second");
            assert_eq!(payload["stashes"][0]["content"], once);
        });
    }

    /// One pasted from a log, with notes under it: it begins like an envelope and is none.
    #[test]
    fn a_note_that_begins_like_an_envelope_is_sealed() {
        with_key(|| {
            let elsewhere = envelope::seal(
                &[1u8; 32],
                "x",
                &Binding {
                    user_id: USER,
                    kind: Kind::Stash,
                    record_id: "1",
                    field: Field::Content,
                    epoch: 1,
                },
            )
            .unwrap();
            for note in [elsewhere.clone(), format!("{elsewhere}\nwhat is this?")] {
                let mut payload = stash_payload();
                payload["stashes"][0]["content"] = serde_json::json!(note);
                seal_stash_payload(&mut payload, USER).unwrap();
                let sent = payload["stashes"][0]["content"].as_str().unwrap();
                assert!(!sent.contains(&elsewhere), "it left readable");
                let mut body = serde_json::json!({ "synced": payload["stashes"].clone() });
                assert!(open_stash_response(&mut body, USER).is_empty());
                assert_eq!(body["synced"][0]["content"], note);
            }
        });
    }

    /// Plaintext mixed in mid-conversion must survive the trip untouched.
    #[test]
    fn plaintext_in_a_response_is_left_alone() {
        with_key(|| {
            let mut body = serde_json::json!({
                "synced": [{ "id": "33333333-3333-4333-8333-333333333333",
                             "content": "not converted yet" }]
            });
            let unreadable = open_stash_response(&mut body, USER);
            assert!(unreadable.is_empty());
            assert_eq!(body["synced"][0]["content"], "not converted yet");
        });
    }

    /// Once the account is sealed, plaintext can only be content the server made up.
    #[test]
    fn plaintext_on_a_sealed_account_is_dropped() {
        with_key(|| {
            mark_sealed(USER);
            let mut body = serde_json::json!({
                "synced": [
                    { "id": "33333333-3333-4333-8333-333333333333", "content": "injected" },
                    { "id": "44444444-4444-4444-8444-444444444444", "content": "" }
                ]
            });
            let unreadable = open_stash_response(&mut body, USER);
            assert_eq!(unreadable.len(), 1);
            assert_eq!(
                body["synced"].as_array().unwrap().len(),
                1,
                "a tombstone has no text"
            );
            assert!(open_attachment_metadata("plain.txt", "a", USER).is_err());

            let mut contexts = serde_json::json!({ "synced": [
                { "id": "a", "name": "", "rules": [{ "ruleType": "process", "value": "x" }] },
                { "id": "b", "name": "", "rules": [] },
            ] });
            let unreadable = open_context_response(&mut contexts, USER);
            assert_eq!(unreadable.len(), 1, "readable rules are made up as well");
            assert_eq!(contexts["synced"][0]["id"], "b");
            forget_everything();
        });
    }

    const OTHER: &str = "77777777-7777-4777-8777-777777777777";

    /// Signing out and linking another account used to keep the first one's key, and the
    /// second one's stashes were stored sealed with it, where nobody could open them.
    #[test]
    fn a_key_is_never_used_for_another_account() {
        with_key(|| {
            assert!(is_unlocked(USER));
            assert!(!is_unlocked(OTHER));
            assert!(content_key(OTHER).is_none());

            let mut payload = stash_payload();
            assert!(seal_stash_payload(&mut payload, OTHER).is_err());
            let mut contexts = serde_json::json!({ "contexts": [{ "id": "c", "name": "Work" }] });
            assert!(seal_context_payload(&mut contexts, OTHER).is_err());
            assert!(seal_attachment(b"x", "a.txt", None, None, "a", OTHER).is_err());
        });
    }

    /// The key goes when the user signs out, and a sync may still be waiting for its answer.
    #[test]
    fn a_sealed_record_is_never_stored_without_its_key() {
        let mut payload = stash_payload();
        with_key(|| seal_stash_payload(&mut payload, USER).expect("seal"));

        let _guard = lock_or_recover(&TEST_LOCK);
        clear_content_key();
        let mut body = serde_json::json!({ "synced": [
            payload["stashes"][0].clone(),
            { "id": "33333333-3333-4333-8333-333333333333", "content": "SPE1. is a prefix" },
        ] });
        assert_eq!(open_stash_response(&mut body, USER).len(), 1);
        assert_eq!(body["synced"][0]["content"], "SPE1. is a prefix");
    }

    #[test]
    fn a_locked_installation_does_not_send_a_sealed_account_plaintext() {
        let _guard = lock_or_recover(&TEST_LOCK);
        clear_content_key();
        mark_sealed(USER);
        let refused = seal_stash_payload(&mut stash_payload(), USER).unwrap_err();
        let other_account = seal_stash_payload(&mut stash_payload(), OTHER);
        forget_everything();
        assert_eq!(refused.code, "e2ee.locked");
        assert!(other_account.is_ok());
    }

    /// A device that was never approved has not held a key and still must not send anything.
    #[test]
    fn an_encrypted_account_without_a_key_here_sends_nothing() {
        let _guard = lock_or_recover(&TEST_LOCK);
        forget_everything();
        mark_encrypted(USER);
        let refused = [
            seal_stash_payload(&mut stash_payload(), USER).unwrap_err(),
            seal_context_payload(&mut serde_json::json!({ "contexts": [] }), USER).unwrap_err(),
            seal_attachment(b"x", "a.txt", None, None, "a", USER)
                .err()
                .unwrap(),
        ];
        assert!(refused.iter().all(|e| e.code == "e2ee.locked"));

        // Half converted, plaintext from another device is still fine to read.
        let mut body = serde_json::json!({ "synced": [{ "id": "a", "content": "old" }] });
        assert!(open_stash_response(&mut body, USER).is_empty());
        forget_everything();
    }

    #[test]
    fn records_that_do_not_open_are_remembered_until_they_do() {
        let _guard = lock_or_recover(&TEST_LOCK);
        forget_everything();
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        set_content_key(e2ee::new_content_key(), 1, USER);
        assert_eq!(note_records(USER, &ids(&["a", "b"]), &[], false), 2);
        assert_eq!(note_records(USER, &[], &ids(&["c"]), false), 2);
        assert_eq!(note_records(USER, &[], &ids(&["a"]), false), 1);
        assert!(!may_open_more(USER), "it is still the same key");

        set_content_key(e2ee::new_content_key(), 1, USER);
        assert!(may_open_more(USER));
        assert_eq!(note_records(USER, &[], &ids(&["c"]), true), 0);
        assert!(!may_open_more(USER));
        forget_everything();
    }

    /// The rule that matters most: a record this installation cannot open is dropped from
    /// the merge, never written locally with a placeholder.
    #[test]
    fn an_unopenable_record_is_dropped_rather_than_stored() {
        with_key(|| {
            let mut payload = stash_payload();
            seal_stash_payload(&mut payload, USER).expect("seal");

            // Same ciphertext, different record id: the additional data no longer matches.
            let mut moved = payload["stashes"][0].clone();
            moved["id"] = serde_json::json!("99999999-9999-4999-8999-999999999999");
            let mut body = serde_json::json!({ "synced": [moved] });

            let unreadable = open_stash_response(&mut body, USER);
            assert_eq!(unreadable.len(), 1);
            assert_eq!(
                body["synced"].as_array().unwrap().len(),
                0,
                "it must not reach the merge at all"
            );
        });
    }

    #[test]
    fn a_context_round_trips_including_its_rules() {
        with_key(|| {
            let mut payload = serde_json::json!({
                "deviceId": "device-a",
                "contexts": [{
                    "id": "44444444-4444-4444-8444-444444444444",
                    "name": "Client project",
                    "description": "the tech stack",
                    "rules": [{"ruleType": "title", "value": "acme", "matchType": "contains"}],
                    "deleted": false
                }]
            });

            seal_context_payload(&mut payload, USER).expect("seal");
            assert!(envelope::is_envelope(
                payload["contexts"][0]["name"].as_str().unwrap()
            ));
            let rules = payload["contexts"][0]["rules"].as_array().unwrap();
            assert_eq!(rules.len(), 1, "sealed rules travel as one element");
            assert!(envelope::is_envelope(rules[0].as_str().unwrap()));

            let mut body = serde_json::json!({ "synced": payload["contexts"].clone() });
            let unreadable = open_context_response(&mut body, USER);
            assert!(unreadable.is_empty());
            assert_eq!(body["synced"][0]["name"], "Client project");
            assert_eq!(body["synced"][0]["description"], "the tech stack");
            assert_eq!(body["synced"][0]["rules"][0]["value"], "acme");
        });
    }

    /// A null description means "there is none", which is not an empty one.
    #[test]
    fn a_null_description_stays_null() {
        with_key(|| {
            let mut payload = serde_json::json!({
                "contexts": [{
                    "id": "44444444-4444-4444-8444-444444444444",
                    "name": "Client project",
                    "description": null,
                    "rules": [],
                    "deleted": false
                }]
            });
            seal_context_payload(&mut payload, USER).expect("seal");
            assert!(payload["contexts"][0]["description"].is_null());
            assert_eq!(payload["contexts"][0]["rules"].as_array().unwrap().len(), 0);
        });
    }

    #[test]
    fn the_wrong_key_is_refused_against_the_verifier() {
        let _guard = lock_or_recover(&TEST_LOCK);
        clear_content_key();
        let key = e2ee::new_content_key();
        let verifier = e2ee::make_verifier(&key).expect("verifier");
        let keypair = DeviceKeypair::generate();
        let wrap = |key: &ContentKey| {
            e2ee::wrap_to_device(&keypair.public_bytes(), key, USER, 1).expect("wrap")
        };

        let other = wrap(&e2ee::new_content_key());
        assert!(unlock_with_device(&keypair, &other, USER, 1, &verifier).is_err());
        assert!(unlock_with_device(&keypair, &wrap(&key), USER, 1, "").is_err());
        assert!(!is_unlocked(USER), "a refused key must not be held");

        assert!(unlock_with_device(&keypair, &wrap(&key), USER, 1, &verifier).is_ok());
        assert!(is_unlocked(USER));
        forget_everything();
    }

    /// Everything the server sends here is genuine except who made the key.
    #[test]
    fn a_key_the_server_made_up_is_refused_once_the_real_one_is_known() {
        let _guard = lock_or_recover(&TEST_LOCK);
        let keypair = DeviceKeypair::generate();
        let unlock = |key: &ContentKey, epoch| {
            let wrapped =
                e2ee::wrap_to_device(&keypair.public_bytes(), key, USER, epoch).expect("wrap");
            let verifier = e2ee::make_verifier(key).expect("verifier");
            unlock_with_device(&keypair, &wrapped, USER, epoch, &verifier)
        };
        let real = e2ee::new_content_key();
        unlock(&real, 1).expect("the first one is believed");
        clear_content_key();

        let made_up = e2ee::new_content_key();
        assert_eq!(unlock(&made_up, 1).unwrap_err().code, "e2ee.key_changed");
        assert_eq!(unlock(&made_up, 2).unwrap_err().code, "e2ee.key_changed");
        assert!(!is_unlocked(USER));

        // Nor does it get plaintext by calling the account unencrypted.
        let refused = seal_stash_payload(&mut stash_payload(), USER).unwrap_err();
        assert_eq!(refused.code, "e2ee.locked");

        unlock(&real, 1).expect("the real one still opens");
        forget_everything();
    }

    /// What a test leaves behind would decide the next one.
    fn forget_everything() {
        clear_content_key();
        *lock_or_recover(&KNOWN) = None;
        *lock_or_recover(&MARKS) = None;
    }

    /// Protection that opens only what it sealed itself.
    fn protection(name: &'static str) -> impl Fn(&[u8]) -> Option<String> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        move |bytes| Some(format!("{}:{}", name, STANDARD.encode(bytes)))
    }

    fn opener(name: &'static str) -> impl Fn(&str) -> Option<Vec<u8>> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        move |sealed| {
            let value = sealed.strip_prefix(name)?.strip_prefix(':')?;
            STANDARD.decode(value).ok()
        }
    }

    #[test]
    fn an_installation_whose_protection_is_gone_gets_a_new_key_pair() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("device_key.enc");
        let load = |name: &'static str, unlocked| {
            load_or_create_keypair(&path, unlocked, protection(name), opener(name))
                .map(|pair| pair.public_bytes())
        };
        let first = load("a", true).unwrap();
        assert_eq!(load("a", true).unwrap(), first);

        // Nothing to open it with yet says nothing about the file.
        let locked = load_or_create_keypair(&path, false, |_| None, |_| None);
        assert_eq!(locked.err().unwrap().code, "e2ee.device_key_unopenable");
        assert_eq!(load("a", true).unwrap(), first);

        let second = load("b", true).unwrap();
        assert_ne!(second, first);
        assert_eq!(load("b", true).unwrap(), second);
        assert_eq!(load("a", true).unwrap(), first, "the old one was kept");
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    const USER: &str = "11111111-1111-4111-8111-111111111111";
    const ATT: &str = "55555555-5555-4555-8555-555555555555";

    fn held<T>(body: impl FnOnce() -> T) -> T {
        let _guard = lock_or_recover(&tests::TEST_LOCK);
        set_content_key(e2ee::new_content_key(), 1, USER);
        let out = body();
        clear_content_key();
        out
    }

    #[test]
    fn an_attachment_round_trips() {
        held(|| {
            let plaintext = b"the bytes of a screenshot";
            let sealed = seal_attachment(
                plaintext,
                "Q3-layoffs.xlsx",
                Some("application/vnd.ms-excel"),
                None,
                ATT,
                USER,
            )
            .expect("seal")
            .expect("a key is held");

            // The stored length is what the server records, and it is not the plaintext
            // length - the nonce and tag are part of what the bucket holds.
            assert_eq!(sealed.bytes.len(), plaintext.len() + 24 + 16);
            assert!(envelope::is_envelope(&sealed.metadata));
            assert!(
                !sealed.metadata.contains("layoffs"),
                "the file name must not be legible in the metadata blob"
            );

            let details = open_attachment_metadata(&sealed.metadata, ATT, USER)
                .expect("open")
                .expect("sealed");
            assert_eq!(details.file_name, "Q3-layoffs.xlsx");
            assert_eq!(
                details.mime_type.as_deref(),
                Some("application/vnd.ms-excel")
            );
            assert_eq!(details.syntax, None);
            assert_eq!(details.plaintext_size, plaintext.len() as i64);

            let opened = open_attachment_bytes(&details, &sealed.bytes).expect("decrypt");
            assert_eq!(opened, plaintext);
        });
    }

    /// Every file gets its own key, so one handed over later does not open the rest.
    #[test]
    fn two_attachments_do_not_share_a_key() {
        held(|| {
            let a = seal_attachment(b"one", "a.txt", None, None, ATT, USER)
                .unwrap()
                .unwrap();
            let b = seal_attachment(
                b"two",
                "b.txt",
                None,
                None,
                "66666666-6666-4666-8666-666666666666",
                USER,
            )
            .unwrap()
            .unwrap();

            let details_a = open_attachment_metadata(&a.metadata, ATT, USER)
                .unwrap()
                .unwrap();
            assert!(
                open_attachment_bytes(&details_a, &b.bytes).is_err(),
                "one file's key must not open another's bytes"
            );
        });
    }

    /// The metadata blob is bound to its attachment, like every other sealed field.
    #[test]
    fn metadata_does_not_open_for_another_attachment() {
        held(|| {
            let sealed = seal_attachment(b"x", "a.txt", None, None, ATT, USER)
                .unwrap()
                .unwrap();
            assert!(open_attachment_metadata(&sealed.metadata, "another-id", USER).is_err());
            assert!(open_attachment_metadata(&sealed.metadata, ATT, "another-user").is_err());
        });
    }

    #[test]
    fn without_a_key_an_attachment_is_left_alone() {
        let _guard = lock_or_recover(&tests::TEST_LOCK);
        clear_content_key();
        assert!(seal_attachment(b"x", "a.txt", None, None, ATT, USER)
            .unwrap()
            .is_none());
    }

    /// A plaintext name from before conversion is not an envelope, so there is nothing to
    /// open and the caller keeps using the column.
    #[test]
    fn a_plaintext_name_reports_nothing_to_open() {
        held(|| {
            assert!(open_attachment_metadata("screenshot.png", ATT, USER)
                .unwrap()
                .is_none());
        });
    }

    #[test]
    fn truncated_bytes_do_not_open() {
        held(|| {
            let sealed = seal_attachment(b"the bytes", "a.txt", None, None, ATT, USER)
                .unwrap()
                .unwrap();
            let details = open_attachment_metadata(&sealed.metadata, ATT, USER)
                .unwrap()
                .unwrap();
            assert!(open_attachment_bytes(&details, &sealed.bytes[..20]).is_err());
        });
    }
}
