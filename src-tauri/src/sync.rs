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

use crate::models::{Attachment, CloudConfig};
use crate::net;
use crate::settings::persist_settings_off_thread;
use crate::state::{lock_or_recover, DbState, SettingsState, WsState};
use crate::sync_engine::RemoteListener;
use crate::uierror::UiError;
use crate::utils::get_app_dir;
use rusqlite::params;
use rusqlite::OptionalExtension;
use std::fs;
use std::sync::Arc;
use std::time::Duration;
use tauri::State;

/// How long a JSON API call may take before it is abandoned.
///
/// Every HTTP client here used to be a bare `reqwest::Client::new()`, which has no
/// timeout at all. Combined with the engine's guard against a second sync, a single
/// stalled socket wedged *all* syncing - stashes and contexts included - until the OS
/// gave up on the connection, which reads to the user as the app hanging.
const API_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a download may stand still before it is abandoned. For the whole of a transfer see
/// [`net::transfer_timeout`].
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Connect phase is bounded separately - an unreachable host should fail fast even when
/// the overall budget is generous.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How much of a failed response body to quote back in the error message.
const ERROR_SNIPPET_CHARS: usize = 100;

/// A refusal the interface handles on its own rather than printing.
///
/// The cloud answers `/sync/*` and `/attachments/*` with a coded 403 when the account has
/// no cloud storage (`subscription_required`) or is out of it (`storage_full`). Passed on
/// as a code, the interface can switch to its upgrade state instead of showing a sync error
/// it would then retry on every cycle.
fn coded_refusal(status: reqwest::StatusCode, body: &str) -> Option<UiError> {
    if status != reqwest::StatusCode::FORBIDDEN && status != reqwest::StatusCode::GONE {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    match json["code"].as_str()? {
        // Taken out on another device while this one still had it. The engine drops it here.
        "attachment_removed" => Some(UiError::new(
            "cloud.attachment_removed",
            "This attachment was removed on another device.",
        )),
        "subscription_required" => Some(UiError::new(
            "cloud.subscription_required",
            "Cloud sync needs a subscription.",
        )),
        "storage_full" => Some(UiError::new(
            "cloud.storage_full",
            "Your cloud storage is full.",
        )),
        _ => None,
    }
}

/// What the cloud says about a request it refused, with the code to translate it by if it sent
/// one.
fn refusal_text(status: reqwest::StatusCode, body: &str) -> UiError {
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    match (json["error"].as_str(), json["code"].as_str()) {
        (Some(message), Some(code)) => UiError::new(code, message),
        (Some(message), None) => format!("{} ({})", message, status).into(),
        _ => format!("{} ({})", error_snippet(body), status).into(),
    }
}

/// Quote the start of an error body, counting characters rather than bytes.
///
/// This used to be `&body[..100]`, which panics with "byte index 100 is not a char
/// boundary" whenever byte 100 lands inside a multi-byte character - an umlaut in a
/// German proxy page, an emoji echoed back from stash content, a typographic
/// apostrophe in an HTML 500. Tauri does not `catch_unwind` command bodies, so that
/// panic dropped the IPC responder without answering, and the webview went on waiting
/// for good. Sync, which was driven from there, then refused every later attempt for the
/// rest of the session: it died silently until a restart.
fn error_snippet(body: &str) -> String {
    let snippet: String = body.chars().take(ERROR_SNIPPET_CHARS).collect();
    if body.chars().nth(ERROR_SNIPPET_CHARS).is_some() {
        format!("{}…", snippet)
    } else {
        snippet
    }
}

/// Client for JSON API calls.
fn api_client() -> Result<reqwest::Client, UiError> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(API_TIMEOUT)
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))
        .map_err(UiError::from)
}

/// Client for uploading and downloading attachment bytes. Every request gives its own limit,
/// from the size of the file.
fn transfer_client() -> Result<reqwest::Client, UiError> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(STALL_TIMEOUT)
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))
        .map_err(UiError::from)
}

/// Where a request goes and who it is from.
///
/// Taken once per request, because the user may sign out, and into another account, before the
/// answer is there.
struct Access {
    endpoint: String,
    token: String,
    user_id: String,
}

impl Access {
    fn of(settings_state: &Arc<SettingsState>) -> Result<Self, UiError> {
        let settings = settings_state.lock_settings();
        let config = settings
            .cloud_config
            .as_ref()
            .ok_or("Cloud config missing")?;
        Ok(Self {
            endpoint: config.endpoint.trim_end_matches('/').to_string(),
            token: config.access_token.clone().ok_or("Not authenticated")?,
            user_id: config.user_id.clone().unwrap_or_default(),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.endpoint, path)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

/// The code of a request that got no answer at all.
const UNREACHABLE: &str = "cloud.unreachable";

fn unreachable_cloud(error: reqwest::Error) -> UiError {
    let message = format!("Could not reach Stashpad Cloud: {}", net::describe(error));
    UiError::new(UNREACHABLE, message)
}

/// Header the server uses to hand back a replacement session token.
const REFRESHED_TOKEN_HEADER: &str = "x-stashpad-token";

/// Adopt a replacement session token when the server sends one.
///
/// A desktop session is only as long-lived as the JWT behind it, and there is no login
/// form to fall back on when that runs out - an expired token means sync stops and the
/// whole link-code dance starts over. So the server rolls the token forward on ordinary
/// authenticated traffic once it is past half its life, and the client's only job is to
/// notice and store what came back. The token it replaces stays valid until its own
/// expiry, so dropping one of these on the floor costs nothing but another few weeks.
///
/// Never fails the call it rides on. `sent_with` is the token that call was made with.
async fn absorb_refreshed_token(
    settings_state: &Arc<SettingsState>,
    sent_with: &str,
    headers: &reqwest::header::HeaderMap,
) {
    let Some(new_token) = headers
        .get(REFRESHED_TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
    else {
        return;
    };

    // Same shape as everywhere else in this file: mutate under the lock, then drop it
    // before the credential store and the settings file are touched.
    {
        let mut settings = settings_state.lock_settings();
        let Some(ref mut config) = settings.cloud_config else {
            return;
        };
        if !replace_token(config, sent_with, new_token) {
            return;
        }
    }

    persist_settings_off_thread(settings_state).await;
}

/// Put a new token in the place of the one it was given for. Whether anything changed.
///
/// The answer can come after signing out, or after another account was linked. Stored then, it
/// signed the installation back in, or gave one account the session of the other.
fn replace_token(config: &mut CloudConfig, sent_with: &str, new_token: String) -> bool {
    if config.access_token.as_deref() != Some(sent_with) || new_token == sent_with {
        return false;
    }
    config.access_token = Some(new_token);
    true
}

#[tauri::command]
pub async fn fetch_cloud_account(
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<CloudConfig, UiError> {
    refresh_cloud_account(&settings_state).await
}

/// Fetch account info from cloud service and update local subscription status
pub async fn refresh_cloud_account(
    settings_state: &Arc<SettingsState>,
) -> Result<CloudConfig, UiError> {
    let access = Access::of(settings_state)?;

    let client = api_client()?;
    let response = client
        .get(access.url("/account"))
        .header("Authorization", access.bearer())
        .send()
        .await
        .map_err(|e| format!("Failed to fetch account: {}", e))?;

    if response.status() == 401 {
        return Err(session_ended(settings_state, &access));
    }

    if !response.status().is_success() {
        return Err(format!("Failed to fetch account: {}", response.status()).into());
    }

    absorb_refreshed_token(settings_state, &access.token, response.headers()).await;

    let account: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse account: {}", e))?;

    // Update local config with subscription info. The lock is dropped before the write:
    // holding it across the credential store and the settings file blocked every other
    // command that reads settings, each one parking its own Tokio worker.
    let updated_config = {
        let mut settings = settings_state.lock_settings();
        let Some(ref mut config) = settings.cloud_config else {
            return Err("Cloud config not found".into());
        };
        // The answer is about the account that asked.
        let asked_for = config.user_id.as_deref().unwrap_or_default() == access.user_id;
        if config.access_token.is_none() || !asked_for {
            return Err("The account was unlinked in the meantime".into());
        }
        config.subscription_tier = account["subscriptionTier"].as_str().map(|s| s.to_string());
        if let Some(email) = account["email"].as_str() {
            config.email = Some(email.to_string());
        }
        config.subscription_status = account["subscriptionStatus"]
            .as_str()
            .map(|s| s.to_string());
        config.subscription_period_end = account["subscriptionPeriodEnd"]
            .as_str()
            .map(|s| s.to_string());
        config.enterprise_owner_id = account["enterpriseOwnerId"].as_str().map(|s| s.to_string());
        config.has_cloud_storage = account["hasCloudStorage"].as_bool();

        config.clone()
    };

    persist_settings_off_thread(settings_state).await;

    let mut return_config = updated_config;
    return_config.access_token = None;
    Ok(return_config)
}

#[tauri::command]
pub async fn exchange_link_code_api(
    settings_state: State<'_, Arc<SettingsState>>,
    token: String,
    device_id: Option<String>,
) -> Result<CloudConfig, UiError> {
    let endpoint = {
        let settings = settings_state.lock_settings();
        let config = settings
            .cloud_config
            .as_ref()
            .ok_or("Cloud config missing")?;
        config.endpoint.clone()
    };

    let client = api_client()?;
    let response = client
        .post(format!(
            "{}/auth/exchange-token",
            endpoint.trim_end_matches('/')
        ))
        .header("Content-Type", "application/json")
        // The device id ties the issued token to this installation, so the account page
        // can revoke this instance on its own instead of every session at once.
        .json(&serde_json::json!({ "token": token, "device_id": device_id }))
        .send()
        .await
        .map_err(|e| format!("Failed to reach server: {}", e))?;

    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();

        let message = if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
            json["error"]
                .as_str()
                .or_else(|| json["message"].as_str())
                .unwrap_or("Unknown server error")
                .to_string()
        } else if body.trim_start().starts_with('<') || body.is_empty() {
            format!("Server returned an error (HTTP {})", status)
        } else {
            body
        };

        return Err(message.into());
    }

    let data: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let access_token_val = data["token"]
        .as_str()
        .ok_or("Missing token in response")?
        .to_string();

    let user_id_val = data["user_id"].as_str().map(|s| s.to_string());

    // Same as above: mutate under the lock, then release it before the blocking write.
    let config = {
        let mut settings = settings_state.lock_settings();
        let mut config = settings.cloud_config.clone().unwrap_or_default();

        // Linking a different account without signing out of the last one first, which is
        // what an expired session leads to. What is cached describes that other account: its
        // sync cursor above all, with which this one would only ever be sent what changes
        // from now on, and never the stashes already here.
        if config.user_id != user_id_val {
            crate::e2ee_session::clear_content_key();
            config.forget_account();
        }

        config.access_token = Some(access_token_val);
        config.user_id = user_id_val;
        // Shown in the settings, where it tells you when this is not the account you meant.
        // Servers before December 2026 do not send it, and it then comes with the plan.
        if let Some(email) = data["email"].as_str() {
            config.email = Some(email.to_string());
        }
        config.enabled = true;

        settings.cloud_config = Some(config.clone());
        config
    };

    persist_settings_off_thread(&settings_state).await;

    let mut return_config = config;
    return_config.access_token = None;
    Ok(return_config)
}

/// End this installation's session on the server, before the token is forgotten here.
///
/// Every token this installation was given, not only the current one. Linking it again later
/// brings it back. Does not hold up signing out for long when the server cannot be reached.
pub(crate) async fn revoke_this_installation(
    settings_state: &Arc<SettingsState>,
) -> Result<(), UiError> {
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(4);
    let (endpoint, token) = {
        let settings = settings_state.lock_settings();
        let Some(config) = settings.cloud_config.as_ref() else {
            return Ok(());
        };
        let Some(token) = config.access_token.clone() else {
            return Ok(());
        };
        (config.endpoint.clone(), token)
    };
    let device_id = crate::utils::get_device_id(None).await?;
    let response = api_client()?
        .delete(format!(
            "{}/account/devices/{}?signOut=true",
            endpoint.trim_end_matches('/'),
            device_id
        ))
        .header("Authorization", format!("Bearer {}", token))
        .timeout(PATIENCE)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("the server answered {}", response.status()).into());
    }
    Ok(())
}

/// What a request reports that the server refused for its session.
///
/// The installation may have been removed from the account, so the content key goes as well,
/// and the copy of the device passphrase that opens it without asking. If only the session ran
/// out, linking again brings the key back, and the passphrase can be entered.
///
/// Not when the session is another one by now: that one's key has nothing to do with it.
fn session_ended(settings_state: &Arc<SettingsState>, access: &Access) -> UiError {
    let is_current = {
        let settings = settings_state.lock_settings();
        let config = settings.cloud_config.as_ref();
        config.is_some_and(|c| c.access_token.as_deref() == Some(&access.token))
    };
    if is_current {
        crate::e2ee_session::clear_content_key();
        crate::localkey::forget_remembered();
    }
    "Authentication expired. Please log in again.".into()
}

/// The id of the linked account, or nothing.
pub(crate) fn account_id(settings_state: &Arc<SettingsState>) -> String {
    settings_state
        .lock_settings()
        .cloud_config
        .as_ref()
        .and_then(|config| config.user_id.clone())
        .unwrap_or_default()
}

/// Fails when the key went away while a sync was waiting for its answer, which is what signing
/// out does. Whatever could not be opened for that reason is not to be reported as received.
fn still_unlocked(had_key: bool, user_id: &str) -> Result<(), UiError> {
    if had_key && !crate::e2ee_session::is_unlocked(user_id) {
        return Err("The account was unlinked during this sync".into());
    }
    Ok(())
}

/// Push local stashes and receive what other devices changed, sealing and opening them on the
/// way so that everything above this handles plaintext.
pub async fn push_stashes(
    settings_state: &Arc<SettingsState>,
    mut payload: serde_json::Value,
) -> Result<serde_json::Value, UiError> {
    let access = Access::of(settings_state)?;
    let user_id = access.user_id.clone();

    // Last line of defence against syncing while locked.
    //
    // Startup opens the content key, and a reconnect retries it, but neither covers a
    // network where the websocket is blocked and HTTP is not. Without this, such a machine
    // sends every record unsealed, the server refuses the whole request with "Update
    // Stashpad: this account is now encrypted and this version cannot read it", and sync
    // stays broken with nothing on screen to explain it.
    //
    // Free once unlocked - the call returns without touching the network - so this costs
    // nothing on the ordinary path. A failure is left to `seal_*` below, which is where
    // being locked is already handled.
    if !crate::e2ee_session::is_unlocked(&user_id) {
        if let Err(e) = crate::e2ee_enrol::unlock_this_installation(settings_state).await {
            log::warn!("Could not open the content key before syncing: {}", e);
        }
    }

    crate::e2ee_session::seal_stash_payload(&mut payload, &user_id)?;
    let had_key = crate::e2ee_session::is_unlocked(&user_id);

    let client = api_client()?;
    let response = client
        .post(access.url("/sync/stashes"))
        .header("Authorization", access.bearer())
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Failed to sync stashes: {}", e))?;

    // Match the wording push_contexts uses so the engine can detect an expired
    // session from either call and surface the "log in again" path.
    if response.status() == 401 {
        return Err(session_ended(settings_state, &access));
    }

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if let Some(refusal) = coded_refusal(status, &body) {
            return Err(refusal);
        }
        let snippet = error_snippet(&body);
        return Err(format!("Stash sync failed ({}): {}", status, snippet).into());
    }

    absorb_refreshed_token(settings_state, &access.token, response.headers()).await;

    let mut body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse sync response: {}", e))?;

    // Records this installation cannot open are removed here, before anything above sees
    // them. They must never reach a local row: stored as a placeholder and later edited,
    // an unopenable value is pushed back up as though it were the record.
    let unreadable = crate::e2ee_session::open_stash_response(&mut body, &user_id);
    still_unlocked(had_key, &user_id)?;
    if !unreadable.is_empty() {
        log::warn!(
            "{} stash(es) in this sync could not be decrypted and were skipped",
            unreadable.len()
        );
        body["unreadable"] = serde_json::to_value(&unreadable).unwrap_or_default();
    }

    Ok(body)
}

/// GET a JSON endpoint on the cloud API, with this account's session.
///
/// Used by the enrolment routes. Kept beside the sync calls because it shares their
/// authentication and their habit of returning the server's own sentence on failure -
/// which for these is the only thing the user will have to go on.
pub async fn e2ee_get(
    settings_state: &Arc<SettingsState>,
    path: &str,
) -> Result<serde_json::Value, UiError> {
    let access = Access::of(settings_state)?;

    let response = api_client()?
        .get(access.url(path))
        .header("Authorization", access.bearer())
        .send()
        .await
        .map_err(unreachable_cloud)?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(refusal_text(status, &body));
    }

    response
        .json()
        .await
        .map_err(|e| format!("Could not read the response: {}", e))
        .map_err(UiError::from)
}

/// POST JSON to the cloud API, with this account's session.
pub async fn e2ee_post(
    settings_state: &Arc<SettingsState>,
    path: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value, UiError> {
    let access = Access::of(settings_state)?;

    let response = api_client()?
        .post(access.url(path))
        .header("Authorization", access.bearer())
        .json(&body)
        .send()
        .await
        .map_err(unreachable_cloud)?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(refusal_text(status, &text));
    }

    response
        .json()
        .await
        .map_err(|e| format!("Could not read the response: {}", e))
        .map_err(UiError::from)
}

/// Push an attachment's bytes to the cloud.
///
/// Returns `true` only when bytes were actually uploaded. Confirming the upload is also what
/// tells the other devices, so nothing has to be synced afterwards.
pub async fn upload_attachment_to_cloud(
    state: &Arc<DbState>,
    settings_state: &Arc<SettingsState>,
    attachment_id: String,
) -> Result<bool, UiError> {
    let access = Access::of(settings_state)?;

    let (mut attachment, already_uploaded) = {
        let db = state.lock_db();
        let mut stmt = db.conn.prepare("SELECT id, stash_id, file_path, file_name, file_size, mime_type, syntax, created_at, uploaded_at FROM attachments WHERE id = ?")
            .map_err(|e| e.to_string())?;
        stmt.query_row(params![attachment_id], |row| {
            let uploaded_at: Option<u64> = row.get(8)?;
            Ok((
                Attachment {
                    id: row.get(0)?,
                    stash_id: row.get(1)?,
                    file_path: row.get(2)?,
                    file_name: row.get(3)?,
                    file_size: row.get(4)?,
                    mime_type: row.get(5)?,
                    syntax: row.get(6)?,
                    created_at: row.get(7)?,
                },
                uploaded_at.is_some(),
            ))
        })
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Attachment not found".to_string())?
    };

    // Idempotency: without this every sync re-PUT the full body of every attachment
    // that had ever been created.
    if already_uploaded {
        return Ok(false);
    }

    // Attachments pulled from another device arrive as metadata only until their bytes
    // are downloaded, so there is nothing local to push yet.
    if attachment.file_path.trim().is_empty() {
        return Ok(false);
    }

    // The file is recorded but gone from disk - deleting a stash removes its cache
    // folder while leaving the attachment rows behind. Clear the stale path instead of
    // failing: it stops this row claiming to hold bytes it does not have, and stops the
    // upload being retried on every single sync forever.
    if !std::path::Path::new(&attachment.file_path).exists() {
        log::warn!(
            "[Attachment] The file of {} no longer exists",
            attachment.id
        );
        let db = state.lock_db();
        db.conn
            .execute(
                "UPDATE attachments SET file_path = '' WHERE id = ?1",
                params![attachment.id],
            )
            .map_err(|e| e.to_string())?;
        return Ok(false);
    }

    // Only a file in the attachment cache is ever uploaded. A recorded path elsewhere did
    // not come from this device, and a server that wanted `~/.ssh/id_ed25519` could
    // otherwise name it and receive the bytes at a URL of its choosing.
    if !crate::utils::is_inside_cache(std::path::Path::new(&attachment.file_path)) {
        log::warn!(
            "[Attachment] {} points outside the attachment cache; not uploading it",
            attachment.id
        );
        return Err("Attachment is not in the attachment cache".into());
    }

    // The row and the file can disagree about how big the file is. Two attachments with
    // the same name used to be written to the same path, so the loser's row went on
    // recording the size of bytes that had since been overwritten - and the cloud confirms
    // an upload by comparing what storage actually holds against the size declared at
    // presign time. A row in that state was rejected with a 400 on every retry, for the
    // life of the row, with nothing to break the cycle. Trust the file, and write the
    // correction back so nothing downstream keeps arguing for the stale figure.
    //
    // Deliberately a second stat rather than reusing the `exists()` check above: folding
    // them together would send a permissions error into the branch that blanks
    // `file_path`, throwing away a local file that is perfectly fine.
    let disk_size = fs::metadata(&attachment.file_path)
        .map(|m| m.len() as i64)
        .map_err(|e| {
            let msg = format!(
                "Failed to read the size of the file of attachment {}: {}",
                attachment.id, e
            );
            log::error!("[Attachment] {}", msg);
            msg
        })?;

    if disk_size != attachment.file_size {
        log::warn!(
            "[Attachment] {} is {} bytes on disk but the database recorded {}; using the file",
            attachment.id,
            disk_size,
            attachment.file_size
        );
        {
            let db = state.lock_db();
            db.conn
                .execute(
                    "UPDATE attachments SET file_size = ?2 WHERE id = ?1",
                    params![attachment.id, disk_size],
                )
                .map_err(|e| e.to_string())?;
        }
        attachment.file_size = disk_size;
    }

    // One from before there was a limit. Reading and sealing it only to be refused again would
    // go on for as long as it exists.
    net::check_attachment_size(&attachment.file_name, attachment.file_size.max(0) as u64)?;

    // 1. Read the file, and seal it when this account is encrypted.
    //
    // This has to happen before presigning. `file_size` is what `confirm_upload` compares
    // against what the object store actually holds, so it must be the *stored* length -
    // which is only known once the bytes are encrypted. Deriving it from a formula instead
    // would hard-code the cipher's framing into the client and the server at once.
    let file_to_read = attachment.file_path.clone();
    let plaintext = tauri::async_runtime::spawn_blocking(move || fs::read(&file_to_read))
        .await
        .map_err(|e| format!("Attachment read task failed: {}", e))?
        .map_err(|e| {
            let msg = format!(
                "Failed to read the file of attachment {}: {}",
                attachment.id, e
            );
            log::error!("[Attachment] {}", msg);
            msg
        })?;

    let sealed = crate::e2ee_session::seal_attachment(
        &plaintext,
        &attachment.file_name,
        attachment.mime_type.as_deref(),
        attachment.syntax.as_deref(),
        &attachment.id,
        &access.user_id,
    )?;

    let is_sealed = sealed.is_some();

    // For an encrypted account the name, type and syntax travel inside the sealed blob, so
    // the columns that used to hold them carry nothing.
    let (file_content, declared_name, declared_size, declared_mime, declared_syntax) = match sealed
    {
        Some(sealed) => {
            let size = sealed.bytes.len() as i64;
            (sealed.bytes, sealed.metadata, size, None, None)
        }
        None => (
            plaintext,
            attachment.file_name.clone(),
            attachment.file_size,
            attachment.mime_type.clone(),
            attachment.syntax.clone(),
        ),
    };

    // 2. Get presigned upload URL from cloud
    let upload_req = serde_json::json!({
        "id": attachment.id,
        "stashId": attachment.stash_id,
        "fileName": declared_name,
        "fileSize": declared_size,
        "mimeType": declared_mime,
        "syntax": declared_syntax,
    });

    let client = api_client()?;
    let upload_url_resp = client
        .post(access.url("/attachments/upload"))
        .header("Authorization", access.bearer())
        .json(&upload_req)
        .send()
        .await
        .map_err(|e| format!("Failed to get upload URL: {}", e))?;

    let status = upload_url_resp.status();
    let resp_text = upload_url_resp
        .text()
        .await
        .map_err(|e| format!("Failed to read upload URL response: {}", e))?;

    if !status.is_success() {
        if let Some(refusal) = coded_refusal(status, &resp_text) {
            return Err(refusal);
        }
        let msg = format!(
            "Cloud rejected upload request for {}: {} - {}",
            attachment.id,
            status,
            error_snippet(&resp_text)
        );
        log::error!("[Attachment] {}", msg);
        return Err(msg.into());
    }

    let upload_data: serde_json::Value = serde_json::from_str(&resp_text)
        .map_err(|e| format!("Failed to parse upload URL response: {}", e))?;

    let upload_url = upload_data["uploadUrl"]
        .as_str()
        .ok_or_else(|| "No upload URL in response".to_string())?;

    // The bytes were read and sealed above, before presigning, because the size
    // declared there has to be the stored size.

    // 3. PUT file to R2
    let put_resp = transfer_client()?
        .put(upload_url)
        .timeout(net::transfer_timeout(file_content.len() as u64))
        .header(
            "Content-Type",
            upload_content_type(is_sealed, attachment.mime_type.as_deref()),
        )
        .body(file_content)
        .send()
        .await
        .map_err(|e| format!("Failed to upload file to storage: {}", net::describe(e)))?;

    if !put_resp.status().is_success() {
        let msg = format!(
            "Storage rejected the file for {}: {}",
            attachment.id,
            put_resp.status()
        );
        log::error!("[Attachment] {}", msg);
        return Err(msg.into());
    }

    // 4. Confirm the upload. Until this lands the server keeps the row invisible to
    // sync, so no other device is shown a file whose bytes are not in storage yet.
    let confirm_resp = client
        .post(access.url(&format!("/attachments/{}/confirm", attachment.id)))
        .header("Authorization", access.bearer())
        .send()
        .await
        .map_err(|e| format!("Failed to confirm upload: {}", e))?;

    if !confirm_resp.status().is_success() {
        let status = confirm_resp.status();
        let body = confirm_resp.text().await.unwrap_or_default();
        if let Some(refusal) = coded_refusal(status, &body) {
            return Err(refusal);
        }
        let msg = format!(
            "Cloud rejected upload confirmation for {}: {} - {}",
            attachment.id,
            status,
            error_snippet(&body)
        );
        log::error!("[Attachment] {}", msg);
        return Err(msg.into());
    }

    log::info!("[Attachment] Uploaded {}", attachment.id);

    // 5. Record locally so we never re-upload these bytes.
    {
        let db = state.lock_db();
        db.conn
            .execute(
                "UPDATE attachments SET uploaded_at = ?2 WHERE id = ?1",
                params![attachment.id, crate::time::now_ts()],
            )
            .map_err(|e| e.to_string())?;
    }

    Ok(true)
}

/// Where the key of a file that is about to be downloaded is: in the descriptor the server
/// keeps, or in the one a sync left in the row.
///
/// The row loses its descriptor to the real name with the first download, and a device that
/// uploaded the file never had it there. So the server's comes first. One that sends none, on
/// an encrypted account, leaves no way to tell what the file is. Saved as it is, the encrypted
/// bytes would pass for the picture.
fn file_descriptor<'a>(
    from_server: Option<&'a str>,
    in_row: &'a str,
    encrypted: bool,
) -> Result<&'a str, UiError> {
    match from_server {
        Some(name) => Ok(name),
        None if encrypted && !crate::envelope::is_envelope(in_row) => Err(UiError::new(
            "e2ee.attachment_undecryptable",
            "The server did not say how this file is encrypted",
        )),
        None => Ok(in_row),
    }
}

/// Fetch a file from the object store. `size` is what is known of its length.
async fn fetch_file(url: &str, size: i64) -> Result<Vec<u8>, UiError> {
    let size = (size.max(0) as u64).min(net::MAX_ATTACHMENT_BYTES);
    let response = transfer_client()?
        .get(url)
        .timeout(net::transfer_timeout(size))
        .send()
        .await
        .map_err(|e| {
            let message = format!("Failed to download attachment: {}", net::describe(e));
            UiError::new(UNREACHABLE, message)
        })?;
    if !response.status().is_success() {
        return Err(format!("Attachment download failed: {}", response.status()).into());
    }
    net::read_body(response, size + net::SEAL_OVERHEAD)
        .await
        .map_err(|e| format!("Failed to read attachment body: {}", e).into())
}

/// Download an attachment's bytes from the cloud into the local cache.
///
/// Sync previously only ever uploaded. A device receiving a stash got attachment
/// metadata with an empty `file_path`, so the UI showed a file that could never be
/// opened - and then tried to re-upload it, failing on `fs::read("")` every cycle.
pub async fn download_attachment_from_cloud(
    state: &Arc<DbState>,
    settings_state: &Arc<SettingsState>,
    attachment_id: String,
) -> Result<String, UiError> {
    let access = Access::of(settings_state)?;

    // Resolve where this file belongs: cache/<context_id>/<stash_id>/<file_name>
    let (file_name, stash_id, context_id, existing_path, file_size) = {
        let db = state.lock_db();
        let mut stmt = db
            .conn
            .prepare(
                "SELECT a.file_name, a.stash_id, s.context_id, a.file_path, a.file_size \
                 FROM attachments a LEFT JOIN stashes s ON s.id = a.stash_id \
                 WHERE a.id = ?",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_row(params![attachment_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Attachment not found".to_string())?
    };

    // Already present locally - nothing to fetch.
    if !existing_path.trim().is_empty() && std::path::Path::new(&existing_path).exists() {
        return Ok(existing_path);
    }

    let meta_resp = api_client()?
        .get(access.url(&format!("/attachments/{}", attachment_id)))
        .header("Authorization", access.bearer())
        .send()
        .await
        .map_err(|e| format!("Failed to request download URL: {}", e))?;

    let status = meta_resp.status();
    let body = meta_resp
        .text()
        .await
        .map_err(|e| format!("Failed to read download URL response: {}", e))?;

    if !status.is_success() {
        return Err(format!(
            "Cloud rejected download request: {} - {}",
            status,
            error_snippet(&body)
        )
        .into());
    }

    let data: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| format!("Failed to parse download response: {}", e))?;
    let download_url = data["downloadUrl"]
        .as_str()
        .ok_or_else(|| "No download URL in response".to_string())?;
    let descriptor = file_descriptor(
        data["fileName"].as_str(),
        &file_name,
        crate::e2ee_session::is_encrypted(&access.user_id),
    )?
    .to_string();

    // The server knows best how much it stores; the row may be from before the file was sealed.
    let size = data["fileSize"]
        .as_i64()
        .unwrap_or(file_size)
        .max(file_size);
    let bytes = fetch_file(download_url, size).await?;

    // Decrypt, when this row's details arrived sealed. `file_name` holds the whole
    // descriptor in that case - name, type, syntax and the key for these bytes - so the
    // real name comes out of it rather than out of the column.
    //
    // A file that will not open is an error rather than something written to the cache:
    // half a picture on disk looks like a complete download forever, because every later
    // check only tests whether the path exists.
    let details = crate::e2ee_session::open_attachment_metadata(
        &descriptor,
        &attachment_id,
        &access.user_id,
    )?;

    let (bytes, file_name) = match &details {
        Some(details) => (
            crate::e2ee_session::open_attachment_bytes(details, &bytes)?,
            details.file_name.clone(),
        ),
        None => (bytes, file_name),
    };

    // Mirror the layout save_asset uses so cleanup on delete keeps working.
    //
    // Every one of these ids came from sync, and each becomes part of a path: a stash id of
    // `..\..\Startup` used to put the download in the Startup folder of every linked
    // device. They are checked here as well as on import, because a row written before
    // that check existed would otherwise still reach this join.
    if !crate::ids::is_record_id(&stash_id)
        || !crate::ids::is_record_id(&attachment_id)
        || !context_id
            .as_deref()
            .map_or(true, crate::ids::is_context_id)
    {
        return Err("Attachment has a malformed id".into());
    }
    let cache_root = get_app_dir().join("cache");
    let mut dir = cache_root.clone();
    if let Some(cid) = context_id.as_deref() {
        dir = dir.join(cid);
    }
    dir = dir.join(&stash_id);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create cache dir: {}", e))?;
    // Belt and braces: whatever the ids were, the directory must still be inside the cache.
    let inside_cache = match (dir.canonicalize(), cache_root.canonicalize()) {
        (Ok(d), Ok(root)) => d.starts_with(root),
        _ => false,
    };
    if !inside_cache {
        return Err("Attachment would be written outside the cache".into());
    }

    // Write to a temporary file and rename into place. A direct write that is
    // interrupted - crash, power loss, full disk - leaves a truncated file at the real
    // path, and every later check only tests whether the path exists, so the corruption
    // would look like a complete download forever. Rename within a directory is atomic.
    // Off the async worker: this writes the whole file to disk.
    let temp = dir.join(format!(".{}.part", attachment_id));
    let write_temp = temp.clone();
    let write_dir = dir.clone();
    let desired_name = file_name.clone();
    let target =
        tauri::async_runtime::spawn_blocking(move || -> Result<std::path::PathBuf, UiError> {
            fs::write(&write_temp, &bytes)
                .map_err(|e| format!("Failed to write attachment: {}", e))?;

            // Reserved only now that the bytes are on disk. The reservation is an empty
            // file, and one sitting at the final name for the length of a download would
            // look like a finished attachment to every `exists()` check in the codebase.
            // Downloading straight onto `dir.join(&file_name)` was the other way two
            // attachments of one name came to share a single file.
            let target =
                crate::utils::reserve_unique_path(&write_dir, &desired_name).map_err(|e| {
                    let _ = fs::remove_file(&write_temp);
                    format!("Failed to reserve attachment path: {}", e)
                })?;

            if let Err(e) = fs::rename(&write_temp, &target) {
                let _ = fs::remove_file(&write_temp);
                let _ = fs::remove_file(&target);
                return Err(format!("Failed to finalise attachment: {}", e).into());
            }
            Ok(target)
        })
        .await
        .map_err(|e| format!("Attachment write task failed: {}", e))??;

    let path_str = target.to_string_lossy().to_string();

    {
        let db = state.lock_db();
        // The row still carries the sealed descriptor in its name column, so put the real
        // values there. Only now that the file is in place: the descriptor holds the key, and
        // overwritten any earlier, a download that failed on a full disk could not be tried
        // again.
        if let Some(details) = &details {
            db.conn
                .execute(
                    "UPDATE attachments SET file_name = ?1, mime_type = ?2, syntax = ?3, \
                     file_size = ?4 WHERE id = ?5",
                    params![
                        details.file_name,
                        details.mime_type,
                        details.syntax,
                        details.plaintext_size,
                        attachment_id
                    ],
                )
                .map_err(|e| e.to_string())?;
        }
        // uploaded_at is set too: the bytes demonstrably already exist in the cloud, so
        // this device must not push them back up.
        db.conn
            .execute(
                "UPDATE attachments SET file_path = ?2, uploaded_at = ?3 WHERE id = ?1",
                params![attachment_id, path_str, crate::time::now_ts()],
            )
            .map_err(|e| e.to_string())?;
    }

    Ok(path_str)
}

/// Push local contexts and receive what other devices changed, sealing and opening them on the
/// way so that everything above this handles plaintext.
pub async fn push_contexts(
    settings_state: &Arc<SettingsState>,
    mut payload: serde_json::Value,
) -> Result<serde_json::Value, UiError> {
    let access = Access::of(settings_state)?;
    let user_id = access.user_id.clone();

    // Last line of defence against syncing while locked.
    //
    // Startup opens the content key, and a reconnect retries it, but neither covers a
    // network where the websocket is blocked and HTTP is not. Without this, such a machine
    // sends every record unsealed, the server refuses the whole request with "Update
    // Stashpad: this account is now encrypted and this version cannot read it", and sync
    // stays broken with nothing on screen to explain it.
    //
    // Free once unlocked - the call returns without touching the network - so this costs
    // nothing on the ordinary path. A failure is left to `seal_*` below, which is where
    // being locked is already handled.
    if !crate::e2ee_session::is_unlocked(&user_id) {
        if let Err(e) = crate::e2ee_enrol::unlock_this_installation(settings_state).await {
            log::warn!("Could not open the content key before syncing: {}", e);
        }
    }

    crate::e2ee_session::seal_context_payload(&mut payload, &user_id)?;
    let had_key = crate::e2ee_session::is_unlocked(&user_id);

    let client = api_client()?;
    let response = client
        .post(access.url("/sync/contexts"))
        .header("Authorization", access.bearer())
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Failed to sync contexts: {}", e))?;

    if response.status() == 401 {
        return Err(session_ended(settings_state, &access));
    }

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if let Some(refusal) = coded_refusal(status, &body) {
            return Err(refusal);
        }
        let snippet = error_snippet(&body);
        return Err(format!("Context sync failed ({}): {}", status, snippet).into());
    }

    absorb_refreshed_token(settings_state, &access.token, response.headers()).await;

    let mut body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse sync response: {}", e))?;

    let unreadable = crate::e2ee_session::open_context_response(&mut body, &user_id);
    still_unlocked(had_key, &user_id)?;
    if !unreadable.is_empty() {
        log::warn!(
            "{} context(s) in this sync could not be decrypted and were skipped",
            unreadable.len()
        );
        body["unreadable"] = serde_json::to_value(&unreadable).unwrap_or_default();
    }

    Ok(body)
}

// --- WebSocket ---

/// Listen for changes made on other devices, reconnecting for as long as it takes.
///
/// `on_remote_change` is called with the id of the device that caused each one.
pub fn connect_websocket(
    settings_state: &Arc<SettingsState>,
    ws_state: &Arc<WsState>,
    on_remote_change: RemoteListener,
) -> Result<(), UiError> {
    // End any existing connection
    disconnect_websocket(ws_state);

    let endpoint = {
        let settings = settings_state.lock_settings();
        let config = settings
            .cloud_config
            .as_ref()
            .ok_or("Cloud config missing")?;
        if !config.enabled || config.access_token.is_none() {
            return Ok(()); // Nothing to do if disabled or not logged in
        }
        config.endpoint.clone()
    };

    // Convert http(s):// to ws(s)://
    let ws_endpoint = endpoint
        .replace("http://", "ws://")
        .replace("https://", "wss://");

    // The token travels in the upgrade request's Authorization header. It used to be in
    // the query string, where every proxy and CDN on the way could write it to a log.
    let ws_url = format!("{}/ws", ws_endpoint.trim_end_matches('/'));

    // Spawn a persistent task for the WebSocket connection with reconnect logic
    // The socket coming up is the app's own definition of "the network is back", so it is
    // also the moment to retry anything that needed the network at startup and did not get
    // it - see the unlock below.
    let task_settings = settings_state.clone();
    let handle = tauri::async_runtime::spawn(async move {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::connect_async;

        // How often to ping the server. Idle WebSockets through a NAT or proxy are
        // dropped silently; without traffic the client believes it is still connected
        // and simply stops receiving sync notifications.
        const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
        // Ceiling on the handshake itself, so an unreachable or silently dropping host
        // fails fast into the backoff instead of parking the task forever.
        const WS_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
        // A connection that survived this long counts as healthy, so the next drop
        // starts backing off from scratch rather than from wherever it left off.
        const HEALTHY_CONNECTION: std::time::Duration = std::time::Duration::from_secs(60);

        let mut retry_backoff = 1;
        // Whether there was a time without a connection. Nobody is told afterwards what was
        // announced during it, so it has to be asked for.
        let mut was_disconnected = false;

        loop {
            // Every time anew. The other requests renew the token, and with the one from the
            // start the server refused every reconnect once that had run out.
            let Ok(access) = Access::of(&task_settings) else {
                log::info!("[WebSocket] No account is linked any more");
                return;
            };
            log::info!("[WebSocket] Attempting to connect to {}", ws_endpoint);

            // Bounded, unlike the bare `connect_async` this replaces. A black-holed
            // TCP or TLS handshake never returns on its own, so the reconnect loop
            // stopped looping: the app kept believing a connection was pending and
            // fell back to the 15-minute poll, which reads as sync being broken.
            let connected: Result<_, String> = async {
                use tokio_tungstenite::tungstenite::client::IntoClientRequest;
                let mut request = ws_url
                    .as_str()
                    .into_client_request()
                    .map_err(|e| e.to_string())?;
                let value = access
                    .bearer()
                    .parse()
                    .map_err(|_| "the token is not a valid header value".to_string())?;
                request.headers_mut().insert("Authorization", value);
                match tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_async(request)).await {
                    Ok(result) => result.map_err(|e| e.to_string()),
                    Err(_elapsed) => Err("WebSocket handshake timed out".to_string()),
                }
            }
            .await;
            match connected {
                Ok((ws_stream, response)) => {
                    log::info!("[WebSocket] Connected successfully");
                    absorb_refreshed_token(&task_settings, &access.token, response.headers()).await;

                    // Open the content key now if startup could not.
                    //
                    // The startup attempt needs the network, so a machine that was offline
                    // when it launched - or was simply quicker to start than its wifi - came
                    // up locked and stayed that way until Settings was opened. This socket
                    // coming up is the first reliable sign the server is reachable again.
                    //
                    // A no-op once unlocked: the call returns immediately without touching
                    // the network, so the ordinary reconnect costs nothing. Spawned so a slow
                    // response cannot hold up the read loop below.
                    if !crate::e2ee_session::is_unlocked(&account_id(&task_settings)) {
                        let unlock_settings = task_settings.clone();
                        tauri::async_runtime::spawn(async move {
                            match crate::e2ee_enrol::unlock_this_installation(&unlock_settings)
                                .await
                            {
                                Ok(true) => {
                                    log::info!("Content key opened after the connection came back")
                                }
                                Ok(false) => {}
                                Err(e) => log::warn!(
                                    "Could not open the content key after reconnecting: {}",
                                    e
                                ),
                            }
                        });
                    }
                    if was_disconnected {
                        on_remote_change(None);
                    }
                    let connected_at = std::time::Instant::now();

                    // Split so the ping timer can write while the reader is parked on
                    // the next frame - a select! over the unsplit stream would need two
                    // simultaneous mutable borrows.
                    let (mut ws_write, mut ws_read) = ws_stream.split();
                    let mut ping_timer = tokio::time::interval(PING_INTERVAL);
                    ping_timer.tick().await; // the first tick completes immediately

                    loop {
                        tokio::select! {
                            frame = ws_read.next() => {
                                let Some(msg) = frame else {
                                    log::info!("[WebSocket] Stream ended");
                                    break;
                                };
                                match msg {
                                    Ok(tokio_tungstenite::tungstenite::Message::Text(text)) => {
                                        if let Ok(json) = serde_json::from_str::<serde_json::Value>(text.as_str()) {
                                            if let Some(msg_type) = json.get("type").and_then(|v| v.as_str()) {
                                                if msg_type == "sync_available" {
                                                    log::debug!("[WebSocket] Received sync notification: {:?}", json);
                                                    let source = json["source_device"].as_str();
                                                    on_remote_change(source.map(str::to_string));
                                                }
                                            }
                                        }
                                    }
                                    Ok(tokio_tungstenite::tungstenite::Message::Close(_)) => {
                                        log::info!("[WebSocket] Server closed connection");
                                        break;
                                    }
                                    Err(e) => {
                                        log::error!("[WebSocket] Error reading frame: {}", e);
                                        break;
                                    }
                                    _ => {} // Ignore pong/binary/ping
                                }
                            }
                            _ = ping_timer.tick() => {
                                if let Err(e) = ws_write
                                    .send(tokio_tungstenite::tungstenite::Message::Ping(Default::default()))
                                    .await
                                {
                                    log::warn!("[WebSocket] Keepalive ping failed: {}", e);
                                    break;
                                }
                            }
                        }
                    }

                    if connected_at.elapsed() >= HEALTHY_CONNECTION {
                        retry_backoff = 1;
                    }
                }
                Err(e) => {
                    log::error!("[WebSocket] Connection failed: {}", e);
                }
            }

            was_disconnected = true;
            // Exponential backoff, max 60 seconds
            log::info!("[WebSocket] Reconnecting in {} seconds...", retry_backoff);
            tokio::time::sleep(std::time::Duration::from_secs(retry_backoff)).await;
            retry_backoff = std::cmp::min(retry_backoff * 2, 60);
        }
    });

    *lock_or_recover(&ws_state.task_handle) = Some(handle);
    Ok(())
}

pub fn disconnect_websocket(ws_state: &Arc<WsState>) {
    if let Some(handle) = lock_or_recover(&ws_state.task_handle).take() {
        log::info!("[WebSocket] Disconnecting client...");
        handle.abort();
    }
}

/// What this account is storing in the cloud.
///
/// Mirrors the server's `AccountUsage`. Kept as a plain struct rather than reusing the
/// settings types because none of it is persisted: it is fetched on demand when the user
/// opens Settings, and is stale the moment anything syncs.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CloudUsage {
    pub stashes: i64,
    pub contexts: i64,
    pub attachments: i64,
    pub attachment_bytes: i64,
    pub quota_bytes: i64,
    pub over_quota: bool,
}

#[tauri::command]
pub async fn fetch_cloud_usage(
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<CloudUsage, UiError> {
    let settings_state = settings_state.inner();
    let access = Access::of(settings_state)?;

    let client = api_client()?;
    let response = client
        .get(access.url("/account/usage"))
        .header("Authorization", access.bearer())
        .send()
        .await
        .map_err(|e| format!("Failed to fetch usage: {}", e))?;

    if response.status() == 401 {
        return Err(session_ended(settings_state, &access));
    }

    if !response.status().is_success() {
        return Err(format!("Failed to fetch usage: {}", response.status()).into());
    }

    absorb_refreshed_token(settings_state, &access.token, response.headers()).await;

    response
        .json()
        .await
        .map_err(|e| format!("Failed to parse usage: {}", e))
        .map_err(UiError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_token_does_not_sign_anybody_in() {
        let linked = |token: Option<&str>| CloudConfig {
            access_token: token.map(str::to_string),
            ..CloudConfig::default()
        };
        let mut same = linked(Some("old"));
        assert!(replace_token(&mut same, "old", "new".into()));
        assert_eq!(same.access_token.as_deref(), Some("new"));

        let mut signed_out = linked(None);
        assert!(!replace_token(&mut signed_out, "old", "new".into()));
        assert_eq!(signed_out.access_token, None);

        let mut other = linked(Some("of another account"));
        assert!(!replace_token(&mut other, "old", "new".into()));
        assert_eq!(other.access_token.as_deref(), Some("of another account"));
    }

    /// Regression test for the panic that used to kill sync outright.
    ///
    /// `&body[..100]` panics when byte 100 lands inside a multi-byte character. Because
    /// Tauri does not catch panics in commands, the IPC responder was dropped without
    /// answering, so the sync service never cleared its guard and refused every later
    /// sync for the rest of the session.
    #[test]
    fn an_error_body_is_truncated_on_a_character_boundary() {
        // One ASCII byte followed by two-byte characters puts byte 100 *inside* a
        // character, which is exactly what `&body[..100]` used to panic on. Assert that
        // precondition too, so this test still proves something if the body changes.
        let body = format!("a{}", "ä".repeat(200));
        assert!(
            !body.is_char_boundary(ERROR_SNIPPET_CHARS),
            "test body no longer reproduces the hazard"
        );

        let snippet = error_snippet(&body);

        assert_eq!(snippet.chars().count(), ERROR_SNIPPET_CHARS + 1); // + the ellipsis
        assert!(snippet.ends_with('…'));
        assert!(snippet.starts_with("aä"));
    }

    /// Three-byte characters put most offsets off a boundary, so cover them too.
    #[test]
    fn a_multibyte_error_body_is_truncated_by_characters_not_bytes() {
        let body = "€".repeat(200);
        assert!(!body.is_char_boundary(ERROR_SNIPPET_CHARS));

        let snippet = error_snippet(&body);
        assert_eq!(
            snippet.chars().filter(|c| *c == '€').count(),
            ERROR_SNIPPET_CHARS
        );
    }

    #[test]
    fn a_coded_storage_refusal_reaches_the_interface_as_a_code() {
        let refused = coded_refusal(
            reqwest::StatusCode::FORBIDDEN,
            r#"{"error":"Cloud sync needs a subscription.","code":"subscription_required"}"#,
        )
        .expect("a coded refusal");
        assert_eq!(refused.code, "cloud.subscription_required");
        assert!(
            coded_refusal(reqwest::StatusCode::FORBIDDEN, r#"{"error":"suspended"}"#).is_none()
        );
        assert!(coded_refusal(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"code":"subscription_required"}"#
        )
        .is_none());
    }
    #[test]
    fn a_short_error_body_is_quoted_whole_and_unmarked() {
        let snippet = error_snippet("Bad Gateway");
        assert_eq!(snippet, "Bad Gateway");
    }

    #[test]
    fn an_error_body_exactly_at_the_limit_is_not_marked_as_cut() {
        let body = "a".repeat(ERROR_SNIPPET_CHARS);
        let snippet = error_snippet(&body);
        assert_eq!(snippet, body);
        assert!(!snippet.ends_with('…'));
    }
}

// ---------------------------------------------------------------------------------------
// Re-encrypting attachments written before encryption was switched on
// ---------------------------------------------------------------------------------------

/// What this session has done about re-encrypting older attachments.
#[derive(Debug, Default)]
struct ConversionState {
    user_id: String,
    /// There is nothing left this installation can do. Saves a listing request - and a storage
    /// check per file on the server - after every later sync.
    is_settled: bool,
    /// The attachments that had their turn. One that fails is not tried again before the next
    /// start, or a few broken ones would stand in the way of all the others.
    tried: std::collections::HashSet<String>,
}

static CONVERSION: std::sync::Mutex<Option<ConversionState>> = std::sync::Mutex::new(None);

/// Look at the state for this account. Another account's is forgotten.
fn with_conversion<T>(user_id: &str, body: impl FnOnce(&mut ConversionState) -> T) -> T {
    let mut state = lock_or_recover(&CONVERSION);
    let state = state.get_or_insert_with(ConversionState::default);
    if state.user_id != user_id {
        *state = ConversionState {
            user_id: user_id.to_string(),
            ..ConversionState::default()
        };
    }
    body(state)
}

/// Most attachments one round tries to re-encrypt.
///
/// Each is a download or a disk read, an encryption and an upload. New files are looked for
/// between the rounds, so they do not wait for all the old ones.
const MAX_CONVERSIONS_PER_ROUND: usize = 5;

/// What one round achieved.
#[derive(Debug, Default)]
pub struct AttachmentConversion {
    pub converted: usize,
    /// Plaintext attachments the account still has, as the server counted before this round.
    pub remaining: i64,
    /// Sealed bytes whose key was lost, that this installation holds no copy of.
    pub unrecoverable: usize,
    /// Whether another round has something to do.
    pub more: bool,
}

/// An attachment that is to be re-encrypted, as this installation knows it.
#[derive(Debug, PartialEq)]
struct Convertible {
    path: String,
    name: String,
    mime_type: Option<String>,
    syntax: Option<String>,
    size: i64,
}

/// What is known here of an attachment the server lists as unencrypted. `None` for one that is
/// not in any stash of this installation.
///
/// Name, type and size are taken from here and not from the list. What this installation seals
/// passes for the user's own on every device, so a server that could name a file of its own
/// would get a genuine attachment made of it.
fn known_attachment(
    conn: &rusqlite::Connection,
    id: &str,
) -> rusqlite::Result<Option<Convertible>> {
    conn.query_row(
        "SELECT a.file_path, a.file_name, a.mime_type, a.syntax, a.file_size \
         FROM attachments a JOIN stashes s ON s.id = a.stash_id \
         WHERE a.id = ?1 AND s.deleted = 0",
        params![id],
        |row| {
            Ok(Convertible {
                path: row.get(0)?,
                name: row.get(1)?,
                mime_type: row.get(2)?,
                syntax: row.get(3)?,
                size: row.get(4)?,
            })
        },
    )
    .optional()
}

/// Where the readable bytes of an attachment come from.
#[derive(Debug, PartialEq)]
enum PlaintextSource {
    /// This installation's own copy - always preferred, and the only way to rescue a file
    /// whose key a sync push once overwrote.
    Local(String),
    /// The server's copy, which is plaintext: it was uploaded before encryption.
    Server,
    /// Sealed bytes with their key gone, and no local copy. Nothing here can open them.
    Unrecoverable,
}

fn plaintext_source(local_path: &str, damaged: bool) -> PlaintextSource {
    if !local_path.trim().is_empty() && std::path::Path::new(local_path).exists() {
        PlaintextSource::Local(local_path.to_string())
    } else if damaged {
        PlaintextSource::Unrecoverable
    } else {
        PlaintextSource::Server
    }
}

/// The `Content-Type` an upload declares to the object store, which keeps it as metadata.
///
/// Sealed bytes say nothing: the real type travels in the sealed descriptor, and declaring
/// it here would hand it to the bucket in the clear beside the ciphertext.
fn upload_content_type(sealed: bool, mime_type: Option<&str>) -> &str {
    match (sealed, mime_type) {
        (false, Some(mime)) => mime,
        _ => "application/octet-stream",
    }
}

/// Re-encrypt the attachments this account still stores in plaintext.
///
/// Records are converted by the sync sweep, but an uploaded file is never uploaded again, so
/// files attached before encryption was switched on stayed plaintext on the server - bytes,
/// name and type - indefinitely. This works through the server's list of them a few at a
/// time until none are left, records that on the account, and never asks again.
///
/// Each file is proposed, uploaded to a staging key and confirmed, and the server swaps it
/// in only on confirmation (`cloud/src/routes/attachments.rs`), so an interrupted round costs
/// nothing.
///
/// A file this installation has no copy of comes from the server, and only its length can be
/// checked. That ends with the conversion: once it is done, nothing from there is sealed.
pub async fn convert_attachments_to_encrypted(
    state: &Arc<DbState>,
    settings: &Arc<SettingsState>,
) -> Result<AttachmentConversion, UiError> {
    let mut report = AttachmentConversion::default();
    let user_id = account_id(settings);
    if with_conversion(&user_id, |state| state.is_settled)
        || !crate::e2ee_session::is_unlocked(&user_id)
        || crate::e2ee_session::attachments_are_sealed(&user_id)
    {
        return Ok(report);
    }
    let settle = || with_conversion(&user_id, |state| state.is_settled = true);

    // Files that are not converted stay in the list, so the next page starts past them.
    let mut offset: i64 = 0;
    let mut tried = 0;
    loop {
        let page = e2ee_get(
            settings,
            &format!("/attachments/unsealed?offset={}", offset),
        )
        .await?;

        if !page["encrypted"].as_bool().unwrap_or(false) {
            settle();
            return Ok(report);
        }
        let remaining = page["remaining"].as_i64().unwrap_or(0);
        if tried == 0 {
            report.remaining = remaining;
        }

        if remaining == 0 {
            if !page["done"].as_bool().unwrap_or(false) {
                // The server verifies this rather than taking it on trust.
                e2ee_post(settings, "/e2ee/attachments-done", serde_json::json!({})).await?;
                log::info!("[Attachment] Every attachment on this account is encrypted");
            }
            crate::e2ee_session::mark_attachments_sealed(&user_id);
            settle();
            return Ok(report);
        }

        let items = page["attachments"].as_array().cloned().unwrap_or_default();
        if items.is_empty() {
            break;
        }

        for item in &items {
            let Some(id) = item["id"].as_str() else {
                offset += 1;
                continue;
            };
            if with_conversion(&user_id, |state| state.tried.contains(id)) {
                offset += 1;
                continue;
            }
            if tried >= MAX_CONVERSIONS_PER_ROUND {
                report.more = true;
                return Ok(report);
            }

            let known = {
                let db = state.lock_db();
                known_attachment(&db.conn, id).map_err(|e| e.to_string())?
            };
            let Some(known) = known else {
                offset += 1;
                continue;
            };
            let source = plaintext_source(&known.path, item["damaged"].as_bool().unwrap_or(false));
            if source == PlaintextSource::Unrecoverable {
                report.unrecoverable += 1;
                offset += 1;
                continue;
            }

            tried += 1;
            match reencrypt_attachment(settings, &user_id, id, &known, source).await {
                Ok(true) => {
                    report.converted += 1;
                    log::info!("[Attachment] Re-encrypted {}", id);
                }
                Ok(false) => offset += 1,
                // The next one would only wait for the same connection. Another sync tries again.
                Err(e) if e.code == UNREACHABLE => return Err(e),
                Err(e) => {
                    log::warn!("[Attachment] Could not re-encrypt {}: {}", id, e);
                    offset += 1;
                }
            }
            with_conversion(&user_id, |state| state.tried.insert(id.to_string()));
        }
    }

    // Every page read, and what is left is nothing this installation can do more about, unless
    // the last one was converted just now and it is time to say so.
    report.more = report.converted > 0;
    if !report.more {
        settle();
    }
    if report.unrecoverable > 0 {
        log::warn!(
            "[Attachment] {} attachment(s) lost their key and are not on this device",
            report.unrecoverable
        );
    }
    Ok(report)
}

/// Seal one attachment and swap it in. `Ok(false)` when the server says it already is.
async fn reencrypt_attachment(
    settings: &Arc<SettingsState>,
    user_id: &str,
    id: &str,
    known: &Convertible,
    source: PlaintextSource,
) -> Result<bool, UiError> {
    let plaintext = match source {
        PlaintextSource::Local(path) => {
            // The same rule as an upload: these bytes leave the machine.
            if !crate::utils::is_inside_cache(std::path::Path::new(&path)) {
                return Err("Attachment is not in the attachment cache".into());
            }
            tauri::async_runtime::spawn_blocking(move || fs::read(path))
                .await
                .map_err(|e| format!("Attachment read task failed: {}", e))?
                .map_err(|e| format!("Could not read the local copy: {}", e))?
        }
        PlaintextSource::Server => {
            let link = e2ee_get(settings, &format!("/attachments/{}", id)).await?;
            let url = link["downloadUrl"]
                .as_str()
                .ok_or_else(|| "No download URL in response".to_string())?;
            let bytes = fetch_file(url, known.size).await?;
            // Anything else is not the file this row describes, and sealing it would make
            // that permanent.
            if bytes.len() as i64 != known.size {
                return Err("the stored file is not the size its record says".into());
            }
            bytes
        }
        PlaintextSource::Unrecoverable => return Ok(false),
    };

    let sealed = crate::e2ee_session::seal_attachment(
        &plaintext,
        &known.name,
        known.mime_type.as_deref(),
        known.syntax.as_deref(),
        id,
        user_id,
    )?
    .ok_or("this installation is locked")?;

    let proposal = e2ee_post(
        settings,
        &format!("/attachments/{}/rekey", id),
        serde_json::json!({ "fileName": sealed.metadata, "fileSize": sealed.bytes.len() }),
    )
    .await?;
    if proposal["alreadySealed"].as_bool() == Some(true) {
        return Ok(false);
    }
    let upload_url = proposal["uploadUrl"]
        .as_str()
        .ok_or_else(|| "No upload URL in response".to_string())?;

    let put = transfer_client()?
        .put(upload_url)
        .timeout(net::transfer_timeout(sealed.bytes.len() as u64))
        .header("Content-Type", upload_content_type(true, None))
        .body(sealed.bytes)
        .send()
        .await
        .map_err(|e| {
            let message = format!("Failed to upload the encrypted file: {}", net::describe(e));
            UiError::new(UNREACHABLE, message)
        })?;
    if !put.status().is_success() {
        return Err(format!("Storage rejected the encrypted file: {}", put.status()).into());
    }

    e2ee_post(
        settings,
        &format!("/attachments/{}/rekey/confirm", id),
        // Another device may have proposed a version of its own by now, with another key.
        serde_json::json!({ "proposalId": proposal["proposalId"] }),
    )
    .await?;
    Ok(true)
}

#[cfg(test)]
mod conversion_tests {
    use super::*;

    #[test]
    fn a_local_copy_is_always_preferred() {
        let file = std::env::temp_dir().join("stashpad-conversion-test.bin");
        fs::write(&file, b"x").unwrap();
        let path = file.to_string_lossy().to_string();

        assert_eq!(
            plaintext_source(&path, false),
            PlaintextSource::Local(path.clone())
        );
        // Even for sealed bytes whose key was lost: the local copy is the rescue.
        assert_eq!(
            plaintext_source(&path, true),
            PlaintextSource::Local(path.clone())
        );
        fs::remove_file(&file).ok();
    }

    #[test]
    fn without_a_local_copy_only_plaintext_can_come_from_the_server() {
        assert_eq!(plaintext_source("", false), PlaintextSource::Server);
        assert_eq!(plaintext_source("  ", false), PlaintextSource::Server);
        assert_eq!(
            plaintext_source("/no/such/file", false),
            PlaintextSource::Server
        );
        assert_eq!(plaintext_source("", true), PlaintextSource::Unrecoverable);
    }

    #[test]
    fn only_an_attachment_of_ours_is_sealed_and_under_our_name() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::DbManager::new(&dir.path().join("test.db")).unwrap();
        let add = |stash: &str, deleted: i64, id: &str| {
            db.conn
                .execute(
                    "INSERT INTO stashes (id, context_id, content, files, created_at, deleted) \
                     VALUES (?1, 'default', '', '[]', '2026-08-18T10:00:00Z', ?2)",
                    params![stash, deleted],
                )
                .unwrap();
            db.conn
                .execute(
                    "INSERT INTO attachments (id, stash_id, file_path, file_name, file_size, created_at) \
                     VALUES (?1, ?2, '', 'mine.png', 7, '2026-08-18T10:00:00Z')",
                    params![id, stash],
                )
                .unwrap();
        };
        add("s1", 0, "a1");
        add("s2", 1, "a2");

        let known = known_attachment(&db.conn, "a1").unwrap().unwrap();
        assert_eq!((known.name.as_str(), known.size), ("mine.png", 7));
        assert_eq!(known_attachment(&db.conn, "a2").unwrap(), None);
        assert_eq!(known_attachment(&db.conn, "invented").unwrap(), None);
    }

    /// The second download of a file: the first one put the real name into the row.
    #[test]
    fn the_key_of_a_file_comes_from_the_server_once_the_row_has_its_name() {
        let sealed = "SPE1.1.AAAA.BBBB";
        assert!(crate::envelope::is_envelope(sealed));
        let get = |server, row, encrypted| file_descriptor(server, row, encrypted);
        assert_eq!(get(Some(sealed), "photo.png", true).unwrap(), sealed);
        assert_eq!(get(None, sealed, true).unwrap(), sealed);
        assert_eq!(get(None, "photo.png", false).unwrap(), "photo.png");
        let refused = get(None, "photo.png", true).unwrap_err();
        assert_eq!(refused.code, "e2ee.attachment_undecryptable");
    }

    #[test]
    fn what_was_tried_is_forgotten_with_the_account() {
        with_conversion("tried-by", |state| {
            state.is_settled = true;
            state.tried.insert("a1".into());
        });
        assert!(with_conversion("tried-by", |state| state
            .tried
            .contains("a1")));
        assert!(!with_conversion("another", |state| state.is_settled
            || state.tried.contains("a1")));
    }

    #[test]
    fn a_sealed_upload_tells_storage_nothing_about_its_type() {
        assert_eq!(
            upload_content_type(true, Some("image/png")),
            "application/octet-stream"
        );
        assert_eq!(upload_content_type(false, Some("image/png")), "image/png");
        assert_eq!(upload_content_type(false, None), "application/octet-stream");
    }
}
