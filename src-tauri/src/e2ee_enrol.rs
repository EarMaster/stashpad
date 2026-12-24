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

//! Getting this installation the content key, and converting an account to use one.
//!
//! Three ways in, and no fourth:
//!
//! 1. **Bootstrap** - the first installation makes the key and the recovery code.
//! 2. **Approval** - an installation that already holds the key wraps it to a new one,
//!    after the user has compared a fingerprint on both screens.
//! 3. **Recovery** - the user types the code, which is the only path when no other
//!    installation is reachable.
//!
//! The third is not an emergency measure. It is the ordinary path whenever the other
//! machine is switched off, which is why the code has to be kept like a password rather
//! than filed away and forgotten.
//!
//! **Registering a key is not being trusted with one.** An installation publishes its
//! public key and waits. If publishing were enough, the server could enrol a device of its
//! own by minting a link code - the fingerprint comparison is what stands in the way, and
//! it only works because the approving side recomputes the fingerprint from the key it
//! fetched rather than reading the one the server offers.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::e2ee;
use crate::e2ee_session;
use crate::state::{DbState, SettingsState};
use crate::uierror::UiError;

/// Where this account and this installation stand.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrolmentStatus {
    /// 0 when the account has never been encrypted.
    pub epoch: u32,
    /// `off`, `migrating` or `sealed`.
    pub state: String,
    /// Whether this installation holds the content key right now.
    pub unlocked: bool,
    /// Whether the server has a wrap for this installation.
    pub enrolled: bool,
    pub has_recovery: bool,
    pub recovery_acknowledged: bool,
    /// This installation's fingerprint, for the user to compare.
    pub fingerprint: String,
    pub devices: Vec<DeviceSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub device_id: String,
    pub public_key: String,
    /// Recomputed locally, never the server's copy - see the module notes.
    pub fingerprint: String,
    pub status: String,
    pub enrolled_at: String,
}

/// The server's `/e2ee/state`, which is camelCase on the wire.
///
/// **The rename is load-bearing, and its absence was invisible.** `cloud`'s `E2eeState` is
/// `rename_all = "camelCase"`, so it sends `wrappedKeyForDevice`, `hasRecovery` and
/// `recoveryAcknowledged`. Without the matching attribute here those three never matched a
/// field, and `#[serde(default)]` turned every one of them into its default rather than an
/// error: the wrap read as `None` on every machine, at every start, for every account.
///
/// Nothing looked wrong. `epoch`, `state`, `verifier` and `devices` are single words, so
/// they arrived intact - the panel showed the right epoch, the right state and the right
/// device list while insisting the installation had no key. The only symptom was being
/// asked for the recovery code forever, which read as a keychain problem and was not one.
///
/// Recovery kept working throughout because `e2ee_recover` reads `kdfSalt` and `wrappedKey`
/// straight off the JSON rather than through a struct.
///
/// Anything added here must be camelCase on the wire or carry its own `rename`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerState {
    epoch: u32,
    state: String,
    #[serde(default)]
    verifier: Option<String>,
    #[serde(default)]
    has_recovery: bool,
    #[serde(default)]
    recovery_acknowledged: bool,
    #[serde(default)]
    devices: Vec<ServerDevice>,
    #[serde(default)]
    wrapped_key_for_device: Option<String>,
    /// The public key that copy was made for, from a server that says so.
    #[serde(default)]
    wrapped_for_public_key: Option<String>,
    /// Whether the server knows this account's [`e2ee::key_proof`]. `None` from one that does
    /// not ask for it.
    #[serde(default)]
    has_key_proof: Option<bool>,
}

impl ServerState {
    /// This installation's copy of the content key. One made for an older key pair does not
    /// count, it is only still there because the new pair is not approved yet.
    fn wrap_for(&self, keypair: &e2ee::DeviceKeypair) -> Option<&str> {
        let is_ours = |key: &String| *key == keypair.public_b64();
        self.wrapped_key_for_device
            .as_deref()
            .filter(|_| self.wrapped_for_public_key.as_ref().map_or(true, is_ours))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerDevice {
    device_id: String,
    public_key: String,
    status: String,
    enrolled_at: String,
}

/// Read the account's key state, and unlock this session if there is a wrap waiting.
async fn fetch_state(
    settings_state: &Arc<SettingsState>,
) -> Result<(ServerState, String, String), UiError> {
    let device_id = crate::utils::get_device_id(None).await?;
    // Read before the request rather than after it: what comes back is about the account that
    // was linked when it was sent.
    let user_id = crate::sync::account_id(settings_state);
    let body = crate::sync::e2ee_get(
        settings_state,
        &format!("/e2ee/state?deviceId={}", device_id),
    )
    .await?;
    let state: ServerState = serde_json::from_value(body)
        .map_err(|e| format!("Could not read the account's encryption state: {}", e))?;
    if state.epoch > 0 {
        e2ee_session::mark_encrypted(&user_id);
    }
    if state.state == "sealed" {
        e2ee_session::mark_sealed(&user_id);
    }
    Ok((state, user_id, device_id))
}

/// Open this installation's copy of the content key, if the server is holding one.
///
/// The content key is never written to disk, so it has to be recovered on every start from
/// the device key plus the wrap the server keeps for this installation. Nothing about that
/// needs the user: the device key is already sealed under the credential store.
///
/// This used to live inside [`e2ee_status`], which is reached from exactly one place - the
/// encryption panel in Settings. So an encrypted account came up locked after every restart
/// and stayed locked until the panel happened to be opened. While locked,
/// `seal_stash_payload` sends records unsealed, the server refuses the whole sync with
/// "Update Stashpad: this account is now encrypted and this version cannot read it", and the
/// panel offers the recovery code - asking the user to type thirteen groups to recover from
/// a lock that only existed because nothing had tried the key already on the machine.
///
/// `Ok(false)` means there is nothing to unlock with: the account is not encrypted, or this
/// installation has not been approved yet. Only a genuine failure is an error.
pub async fn unlock_this_installation(
    settings_state: &Arc<SettingsState>,
) -> Result<bool, UiError> {
    if e2ee_session::is_unlocked(&crate::sync::account_id(settings_state)) {
        return Ok(true);
    }
    // A key that is still held belongs to an account that is not linked any more.
    e2ee_session::clear_content_key();

    let (mut server, user_id, device_id) = fetch_state(settings_state).await?;
    if server.epoch == 0 {
        return Ok(false);
    }
    let keypair = e2ee_session::load_or_create_device_keypair()?;
    if publish_unless_known(settings_state, &server, &device_id, &keypair).await {
        // Usually nothing can be waiting for a key the server has only just heard of. But it
        // may have known it before somebody announced another one in this one's place.
        server = fetch_state(settings_state).await?.0;
    }
    let Some(wrapped) = server.wrap_for(&keypair) else {
        return Ok(false);
    };

    e2ee_session::unlock_with_device(
        &keypair,
        wrapped,
        &user_id,
        server.epoch,
        server.verifier.as_deref().unwrap_or_default(),
    )?;
    send_missing_proof(settings_state, &server, &user_id, &device_id).await;
    Ok(true)
}

/// Give the server the proof for an account that was encrypted before there was one.
async fn send_missing_proof(
    settings_state: &Arc<SettingsState>,
    server: &ServerState,
    user_id: &str,
    device_id: &str,
) {
    if server.has_key_proof != Some(false) {
        return;
    }
    let Some((content_key, _)) = e2ee_session::content_key(user_id) else {
        return;
    };
    let body = serde_json::json!({
        "deviceId": device_id,
        "keyProof": e2ee::key_proof(&content_key),
    });
    if let Err(e) = crate::sync::e2ee_post(settings_state, "/e2ee/proof", body).await {
        log::warn!("Could not leave the proof of the content key: {}", e);
    }
}

/// [`unlock_this_installation`] without waiting for it: it makes a network call, and a slow or
/// absent connection must not hold anything up.
///
/// A failure is logged and left: the panel still offers the recovery code for the cases this
/// cannot cover, such as an installation that has never been approved.
pub fn unlock_in_background(settings_state: &Arc<SettingsState>) {
    let settings_state = settings_state.clone();
    tauri::async_runtime::spawn(async move {
        match unlock_this_installation(&settings_state).await {
            Ok(true) => log::info!("Content key opened from this installation's key"),
            // At `info`, not `debug`. The app ships `app_lib` at `Info`, so as `debug` this
            // branch said nothing at all - and it is the branch that fires whenever the panel
            // goes on to ask for a recovery code. A startup that logs neither this nor an
            // error is then the only way to tell that the task did not run, which is a
            // distinction worth being able to make.
            Ok(false) => log::info!(concat!(
                "The server holds no key for this installation, so it cannot read encrypted ",
                "stashes yet - approve it from an installation that can, or use the recovery ",
                "code. (Expected when the account is not encrypted.)"
            )),
            Err(e) => log::warn!("Could not open the content key: {}", e),
        }
    });
}

/// Tell the server this installation's public key, unless it has it already. Returns whether
/// it had to be told.
///
/// Without this a second installation stayed invisible: it never appeared in anyone's pending
/// list, and "approve it from an installation that has the key" asked the user to act on a
/// request that was never sent. The same goes for one that had to make itself a new key pair:
/// whatever the server still holds for the old one cannot be opened here.
///
/// The ordinary case - a machine already waiting, or already approved - costs no request.
async fn publish_unless_known(
    settings_state: &Arc<SettingsState>,
    server: &ServerState,
    device_id: &str,
    keypair: &e2ee::DeviceKeypair,
) -> bool {
    let public_key = keypair.public_b64();
    if server
        .devices
        .iter()
        .any(|d| d.device_id == device_id && d.public_key == public_key)
    {
        return false;
    }
    match register_this_installation(settings_state).await {
        // The fingerprint is deliberately not logged. It is not secret - it is a truncated
        // hash over the account id and the *public* key, and the panel shows it precisely so
        // two screens can be compared. But it is derived from the keypair loaded here, so
        // CodeQL traces it back through open_secret/seal_secret to the device secret and
        // reports cleartext logging of sensitive information (rust/cleartext-logging, high).
        // Dismissing that on a crypto path to keep a value a log file has no use for is the
        // wrong trade - the comparison happens in the interface.
        Ok(_fingerprint) => log::info!(concat!(
            "Published this installation's key - approve it from an ",
            "installation that can already read your stashes",
        )),
        // Not fatal: the recovery code still works, and the next start tries again.
        Err(e) => log::warn!("Could not publish this installation's key: {}", e),
    }
    true
}

#[tauri::command]
pub async fn e2ee_status(
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<EnrolmentStatus, UiError> {
    let (mut server, user_id, device_id) = fetch_state(&settings_state).await?;
    let keypair = e2ee_session::load_or_create_device_keypair()?;
    if server.epoch > 0
        && publish_unless_known(&settings_state, &server, &device_id, &keypair).await
    {
        server = fetch_state(&settings_state).await?.0;
    }

    // Unlock opportunistically: if the server is holding a wrap for this installation and
    // the session has not opened it yet, do it now rather than waiting for a ceremony.
    // Startup does this too - see `unlock_this_installation` - so by the time anyone opens
    // this panel it is usually already done.
    if !e2ee_session::is_unlocked(&user_id) {
        if let Some(wrapped) = server.wrap_for(&keypair) {
            if let Err(e) = e2ee_session::unlock_with_device(
                &keypair,
                wrapped,
                &user_id,
                server.epoch,
                server.verifier.as_deref().unwrap_or_default(),
            ) {
                log::warn!("Could not open this installation's copy of the key: {}", e);
            }
        }
    }
    send_missing_proof(&settings_state, &server, &user_id, &device_id).await;

    let enrolled = server.devices.iter().any(|d| {
        d.device_id == device_id && d.status == "active" && d.public_key == keypair.public_b64()
    });

    Ok(EnrolmentStatus {
        epoch: server.epoch,
        state: server.state,
        unlocked: e2ee_session::is_unlocked(&user_id),
        enrolled,
        has_recovery: server.has_recovery,
        recovery_acknowledged: server.recovery_acknowledged,
        fingerprint: e2ee::fingerprint(&user_id, &keypair.public_bytes()),
        devices: summarise(&server.devices, &user_id),
    })
}

/// Turn the server's device list into something the interface can show.
///
/// Every fingerprint is recomputed from the public key. Displaying the server's stored copy
/// would have the user compare two numbers that both came from the server, which verifies
/// nothing at all.
fn summarise(devices: &[ServerDevice], user_id: &str) -> Vec<DeviceSummary> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    devices
        .iter()
        .map(|d| {
            let fingerprint = STANDARD
                .decode(&d.public_key)
                .map(|key| e2ee::fingerprint(user_id, &key))
                .unwrap_or_else(|_| "unreadable key".to_string());
            DeviceSummary {
                device_id: d.device_id.clone(),
                public_key: d.public_key.clone(),
                fingerprint,
                status: d.status.clone(),
                enrolled_at: d.enrolled_at.clone(),
            }
        })
        .collect()
}

/// Publish this installation's public key. It lands pending.
#[tauri::command]
pub async fn e2ee_register_device(
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<String, UiError> {
    register_this_installation(&settings_state).await
}

/// Publish this installation's public key, so another one can approve it.
///
/// **Nothing used to call this except the bootstrap**, which runs only on the machine that
/// turns encryption on. A second installation therefore never announced itself, never
/// appeared in anyone's pending list, and the approval flow the panel points at could not
/// begin - "approve it from an installation that has the key" described a request that was
/// never going to arrive. The recovery code was the only way in, on every machine.
///
/// Safe to call repeatedly: the server treats a registration carrying the same public key as
/// a client confirming it is still enrolled and leaves an existing approval alone
/// (`cloud/src/routes/e2ee.rs`, `register_device`). Only a *changed* key - a reinstall, or a
/// device key that could not be opened - revokes the old wraps and asks for approval again,
/// which is what should happen.
pub async fn register_this_installation(
    settings_state: &Arc<SettingsState>,
) -> Result<String, UiError> {
    let keypair = e2ee_session::load_or_create_device_keypair()?;
    let device_id = crate::utils::get_device_id(None).await?;
    let user_id = crate::sync::account_id(settings_state);
    let fingerprint = e2ee::fingerprint(&user_id, &keypair.public_bytes());

    crate::sync::e2ee_post(
        settings_state,
        "/e2ee/devices",
        serde_json::json!({
            "deviceId": device_id,
            "publicKey": keypair.public_b64(),
            "fingerprint": fingerprint,
        }),
    )
    .await?;

    Ok(fingerprint)
}

/// What the user must write down, returned exactly once.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnableResult {
    pub recovery_code: String,
    pub fingerprint: String,
}

/// Bootstrap: make the content key and the recovery code, and turn encryption on.
///
/// The key is wrapped to this installation and to the recovery code in the same request, so
/// it is never reachable by only one thing - a machine lost before the code was written
/// down would otherwise take the account with it.
#[tauri::command]
pub async fn e2ee_enable(
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<EnableResult, UiError> {
    let keypair = e2ee_session::load_or_create_device_keypair()?;
    let device_id = crate::utils::get_device_id(None).await?;
    let user_id = {
        let settings = settings_state.lock_settings();
        settings
            .cloud_config
            .as_ref()
            .and_then(|c| c.user_id.clone())
            .ok_or("Sign in to Stashpad Cloud first")?
    };

    // Publish the key first; the server refuses to enable for an installation it has never
    // seen, which is what stops a key being wrapped to a public key nobody published.
    e2ee_register_device(settings_state.clone()).await?;

    let content_key = e2ee::new_content_key();
    let verifier = e2ee::make_verifier(&content_key)?;
    let wrapped = e2ee::wrap_to_device(&keypair.public_bytes(), &content_key, &user_id, 1)?;

    let (recovery_code, recovery) = recovery_wrap(&content_key, &user_id, 1)?;

    crate::sync::e2ee_post(
        &settings_state,
        "/e2ee/enable",
        serde_json::json!({
            "epoch": 1,
            "verifier": verifier,
            "deviceId": device_id,
            "wrappedKeys": [{
                "id": uuid::Uuid::new_v4().to_string(),
                "kind": "device",
                "deviceId": device_id,
                "wrapAlg": "hpke-x25519-hkdfsha256-chachapoly",
                "wrappedKey": wrapped,
            }],
            "recovery": recovery,
            "keyProof": e2ee::key_proof(&content_key),
        }),
    )
    .await?;

    let fingerprint = e2ee::fingerprint(&user_id, &keypair.public_bytes());
    e2ee_session::hold(content_key, 1, &user_id);

    Ok(EnableResult {
        recovery_code,
        fingerprint,
    })
}

/// A new recovery code, and the content key wrapped to it as the server takes it.
fn recovery_wrap(
    content_key: &e2ee::ContentKey,
    user_id: &str,
    epoch: u32,
) -> Result<(String, serde_json::Value), UiError> {
    let code = e2ee::new_recovery_code();
    let (salt, wrapped) = e2ee::wrap_to_recovery(&code, content_key, user_id, epoch)?;
    let wrap = serde_json::json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "kdfSalt": salt,
        "wrapAlg": "xchacha20poly1305",
        "wrappedKey": wrapped,
        "codeHint": code.hint(),
    });
    Ok((code.printed, wrap))
}

/// Make another recovery code, for an account whose first one was never confirmed. It works next
/// to the one before until it is confirmed.
///
/// The code is shown once and kept nowhere, while the account is already converting by the
/// time it is on screen. Whoever closed the panel then had no code left to confirm, and the
/// server takes nothing encrypted until one is.
///
/// Only as long as none is confirmed: replacing a code that has been written down would make
/// that piece of paper worthless without saying so.
#[tauri::command]
pub async fn e2ee_reissue_recovery(
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<String, UiError> {
    let (server, user_id, _device) = fetch_state(&settings_state).await?;
    if server.recovery_acknowledged {
        return Err("This account's recovery code is already confirmed".into());
    }
    let (content_key, epoch) =
        e2ee_session::content_key(&user_id).ok_or("Unlock this installation first")?;
    let (code, mut wrap) = recovery_wrap(&content_key, &user_id, epoch)?;
    wrap["keyProof"] = serde_json::json!(e2ee::key_proof(&content_key));
    crate::sync::e2ee_post(&settings_state, "/e2ee/recovery/reissue", wrap).await?;
    Ok(code)
}

/// Approve another installation, after the user has compared fingerprints.
///
/// `expected_fingerprint` is what the user read off the other screen. It is checked against
/// one recomputed here from the fetched key, so a server that substituted a key of its own
/// is caught - that comparison is the entire defence, and skipping it makes enrolment
/// meaningless.
#[tauri::command]
pub async fn e2ee_approve_device(
    settings_state: State<'_, Arc<SettingsState>>,
    device_id: String,
    expected_fingerprint: String,
) -> Result<(), UiError> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    let (server, user_id, this_device) = fetch_state(&settings_state).await?;
    let (content_key, _) =
        e2ee_session::content_key(&user_id).ok_or("Unlock this installation first")?;

    let target = server
        .devices
        .iter()
        .find(|d| d.device_id == device_id)
        .ok_or("That installation is not waiting to be approved")?;

    let public_key = STANDARD
        .decode(&target.public_key)
        .map_err(|_| "That installation published an unreadable key".to_string())?;
    if public_key.len() != 32 {
        return Err(UiError::new(
            "e2ee.device_key_wrong_size",
            "That installation published a key of the wrong size",
        ));
    }

    let actual = e2ee::fingerprint(&user_id, &public_key);
    if actual != expected_fingerprint.trim().to_ascii_uppercase() {
        return Err(UiError::with_values(
            "e2ee.fingerprint_mismatch",
            format!(
                "The codes do not match. This installation shows {}, so do not approve it.",
                actual
            ),
            [("shown", actual.clone())],
        ));
    }

    let mut key = [0u8; 32];
    key.copy_from_slice(&public_key);
    let wrapped = e2ee::wrap_to_device(&key, &content_key, &user_id, server.epoch)?;

    crate::sync::e2ee_post(
        &settings_state,
        "/e2ee/keys",
        serde_json::json!({
            "byDeviceId": this_device,
            "epoch": server.epoch,
            "id": uuid::Uuid::new_v4().to_string(),
            "kind": "device",
            "deviceId": device_id,
            "wrapAlg": "hpke-x25519-hkdfsha256-chachapoly",
            "wrappedKey": wrapped,
            "publicKey": target.public_key,
            "keyProof": e2ee::key_proof(&content_key),
        }),
    )
    .await?;

    Ok(())
}

/// Let this installation in with the recovery code, when no other is reachable.
#[tauri::command]
pub async fn e2ee_recover(
    settings_state: State<'_, Arc<SettingsState>>,
    code: String,
) -> Result<(), UiError> {
    let keypair = e2ee_session::load_or_create_device_keypair()?;
    let (server, user_id, device_id) = fetch_state(&settings_state).await?;

    if server.epoch == 0 {
        return Err(UiError::new(
            "e2ee.not_encrypted",
            "This account is not encrypted",
        ));
    }
    // The key is wrapped to the public key below, which the server has to know for this
    // installation. It does not when the old key pair was lost.
    publish_unless_known(&settings_state, &server, &device_id, &keypair).await;

    let recovery = crate::sync::e2ee_get(&settings_state, "/e2ee/recovery").await?;
    let mut opened = Err(UiError::from("This account has no recovery code on file"));
    for on_file in recovery_codes(&recovery) {
        let (Some(salt), Some(wrapped)) =
            (on_file["kdfSalt"].as_str(), on_file["wrappedKey"].as_str())
        else {
            continue;
        };
        opened = e2ee_session::unlock_with_recovery(
            &code,
            salt,
            wrapped,
            &user_id,
            server.epoch,
            server.verifier.as_deref().unwrap_or_default(),
        );
        if opened.is_ok() {
            break;
        }
    }
    opened?;

    // Now this installation holds the key, wrap it to its own public key so later starts do
    // not need the code again.
    let (content_key, _) = e2ee_session::content_key(&user_id).ok_or("Unlocking did not take")?;
    let wrap = e2ee::wrap_to_device(
        &keypair.public_bytes(),
        &content_key,
        &user_id,
        server.epoch,
    )?;

    crate::sync::e2ee_post(
        &settings_state,
        "/e2ee/keys",
        serde_json::json!({
            "byDeviceId": device_id,
            "epoch": server.epoch,
            "id": uuid::Uuid::new_v4().to_string(),
            "kind": "device",
            "deviceId": device_id,
            "wrapAlg": "hpke-x25519-hkdfsha256-chachapoly",
            "wrappedKey": wrap,
            "publicKey": keypair.public_b64(),
            "keyProof": e2ee::key_proof(&content_key),
        }),
    )
    .await?;

    Ok(())
}

/// Record that the user has written the recovery code down.
///
/// The server refuses to convert anything until this lands, which is the point: a corpus
/// encrypted under a key nobody wrote down is one lost machine from being unreadable.
#[tauri::command]
pub async fn e2ee_acknowledge_recovery(
    settings_state: State<'_, Arc<SettingsState>>,
) -> Result<(), UiError> {
    let recovery = crate::sync::e2ee_get(&settings_state, "/e2ee/recovery").await?;
    let on_file = recovery_codes(&recovery);
    // What was shown is the newest, and the ones not confirmed come newest first.
    let shown = on_file
        .iter()
        .find(|code| code["acknowledged"] != true)
        .or(on_file.first());
    let id = shown
        .and_then(|code| code["id"].as_str())
        .ok_or("This account has no recovery code on file")?;
    let user_id = crate::sync::account_id(&settings_state);
    let proof = e2ee_session::content_key(&user_id).map(|(key, _)| e2ee::key_proof(&key));

    crate::sync::e2ee_post(
        &settings_state,
        "/e2ee/recovery/ack",
        serde_json::json!({ "id": id, "keyProof": proof }),
    )
    .await?;
    Ok(())
}

/// The recovery codes the server holds for an account. A new one works next to the old one
/// until it is confirmed. A server that knows of only one sends it on its own.
fn recovery_codes(answer: &serde_json::Value) -> Vec<&serde_json::Value> {
    match answer["codes"].as_array() {
        Some(codes) => codes.iter().collect(),
        None => vec![answer],
    }
}

/// Convert everything this installation holds.
///
/// Not a special code path: it marks every local record as needing a push and lets the
/// ordinary sync machinery carry them, which already handles partial failure, backoff and
/// edits arriving mid-flight. Resumable for the same reason - a record that made it keeps
/// its marker and is not sent again.
#[tauri::command]
pub async fn e2ee_start_conversion(db_state: State<'_, Arc<DbState>>) -> Result<usize, UiError> {
    let _sync = crate::sync_host::SyncAfter;
    let db = db_state.lock_db();
    let marked = db
        .mark_everything_pending()
        .map_err(|e| format!("Could not queue the conversion: {}", e))?;
    log::info!("Queued {} records for encryption", marked);
    Ok(marked)
}

/// How far the conversion has got, for the progress the panel shows.
///
/// Cheap enough to poll: two counting queries over indexed columns. The panel asks every
/// couple of seconds while the sweep is running, because the sweep is carried by ordinary
/// syncs and so finishes at a moment nothing notifies the interface about.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversionProgress {
    /// Live records not yet acknowledged by the server, in-flight ones included.
    pub remaining: usize,
    /// Every live record, so a restart still renders a meaningful bar.
    pub total: usize,
}

#[tauri::command]
pub async fn e2ee_conversion_progress(
    db_state: State<'_, Arc<DbState>>,
) -> Result<ConversionProgress, UiError> {
    let db = db_state.lock_db();
    let (remaining, total) = db
        .conversion_progress()
        .map_err(|e| format!("Could not read the conversion progress: {}", e))?;
    Ok(ConversionProgress { remaining, total })
}

/// Tell the server the conversion is finished. It verifies before believing it.
#[tauri::command]
pub async fn e2ee_seal(settings_state: State<'_, Arc<SettingsState>>) -> Result<(), UiError> {
    crate::sync::e2ee_post(&settings_state, "/e2ee/seal", serde_json::json!({})).await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// MCP access keys
//
// These are minted here rather than on the server, because issuing one means sealing the
// content key to it and only something already holding the content key can do that. The
// server receives a hash, a prefix and an opaque wrap, and can derive none of them from
// the others.
//
// This is also the deliberate hole in the guarantee, and the interface says so where the
// key is created: while a request carrying that key is being served, the server can read
// that account's content. An account with no access key cannot be read there at all.
// ---------------------------------------------------------------------------------------

/// A freshly generated access key, in the four pieces the server needs.
struct MintedAccessKey {
    prefix: String,
    secret: String,
    hash: String,
    last_four: String,
}

/// Generate one, in the exact format `cloud/src/middleware/api_key.rs` expects.
///
/// The shape is load-bearing and fails quietly if it drifts: the server finds a key by its
/// prefix and compares a hex SHA-256 of the whole string, so a key of the wrong shape is
/// accepted here, stored, shown to the user once - and then authenticates nowhere, which
/// surfaces as "my agent cannot connect" with nothing to point at. Hence the tests below.
fn mint_access_key() -> MintedAccessKey {
    use rand::distributions::{Alphanumeric, Distribution};
    use sha2::{Digest, Sha256};

    let mut rng = rand::thread_rng();
    let prefix_bytes: [u8; 4] = rand::Rng::gen(&mut rng);
    let prefix = format!(
        "sk_stashpad_{}",
        prefix_bytes
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect::<String>()
    );
    let secret_part: String = Alphanumeric
        .sample_iter(&mut rng)
        .take(43)
        .map(char::from)
        .collect();
    let secret = format!("{}_{}", prefix, secret_part);
    let hash = format!("{:x}", Sha256::digest(secret.as_bytes()));
    let last_four = secret_part[secret_part.len() - 4..].to_string();

    MintedAccessKey {
        prefix,
        secret,
        hash,
        last_four,
    }
}

/// The one and only time the secret is visible.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedAccessKey {
    /// Show it once. There is no way to retrieve it afterwards.
    pub key: String,
    pub id: String,
    pub name: String,
    pub scope: String,
}

/// Generate an access key, seal the content key to it, and register it.
///
/// The format has to match what `cloud/src/middleware/api_key.rs` expects exactly: the tag,
/// four hex bytes of prefix, an underscore, then 43 alphanumeric characters. The server
/// finds a key by its prefix and compares a hex SHA-256 of the whole string, so a mismatch
/// here is a key that authenticates nowhere.
#[tauri::command]
pub async fn e2ee_create_access_key(
    settings_state: State<'_, Arc<SettingsState>>,
    name: String,
    scope: String,
    expires_in_days: Option<i64>,
) -> Result<CreatedAccessKey, UiError> {
    // Called in its own statement so the generator is dropped before the first await:
    // `thread_rng` is not Send, and a Tauri command's future has to be.
    let MintedAccessKey {
        prefix,
        secret,
        hash,
        last_four,
    } = mint_access_key();

    let (server, user_id, _device) = fetch_state(&settings_state).await?;

    // An unencrypted account has nothing to wrap, so let the server mint as it always has.
    let minted = if server.epoch > 0 {
        let (content_key, _) = e2ee_session::content_key(&user_id)
            .ok_or("Unlock this installation before creating an access key")?;
        let (salt, wrapped) = e2ee::wrap_to_api_key(&secret, &content_key, &user_id, server.epoch)?;
        Some(serde_json::json!({
            "prefix": prefix,
            "hash": hash,
            "lastFour": last_four,
            "wrappedKey": wrapped,
            "kdfSalt": salt,
            "wrapId": uuid::Uuid::new_v4().to_string(),
        }))
    } else {
        None
    };

    let mut body = serde_json::json!({ "name": name, "scope": scope });
    if let Some(days) = expires_in_days {
        body["expiresInDays"] = serde_json::json!(days);
    }
    if let Some(minted) = minted {
        body["minted"] = minted;
    }

    let created = crate::sync::e2ee_post(&settings_state, "/account/api-keys", body).await?;

    Ok(CreatedAccessKey {
        // For an encrypted account the server echoes nothing, and this is the only copy.
        key: if created["key"].as_str().unwrap_or_default().is_empty() {
            secret
        } else {
            created["key"].as_str().unwrap_or_default().to_string()
        },
        id: created["id"].as_str().unwrap_or_default().to_string(),
        name: created["name"].as_str().unwrap_or_default().to_string(),
        scope: created["scope"].as_str().unwrap_or_default().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_recovery_code_opens_the_key_it_was_made_for() {
        let key = e2ee::new_content_key();
        let (code, wrap) = recovery_wrap(&key, "user", 2).unwrap();
        let opened = e2ee::unwrap_with_recovery(
            &code,
            wrap["kdfSalt"].as_str().unwrap(),
            wrap["wrappedKey"].as_str().unwrap(),
            "user",
            2,
        )
        .unwrap();
        assert_eq!(opened, key);
        assert!(!wrap.to_string().contains(&code));
    }

    /// While a new key pair waits for approval, the server still has the copy for the old one.
    #[test]
    fn a_copy_for_an_older_key_pair_is_not_ours() {
        let keypair = e2ee::DeviceKeypair::generate();
        let state = |key: serde_json::Value| -> ServerState {
            serde_json::from_value(serde_json::json!({
                "epoch": 1, "state": "sealed",
                "wrappedKeyForDevice": "copy", "wrappedForPublicKey": key,
            }))
            .unwrap()
        };
        let ours = serde_json::json!(keypair.public_b64());
        assert_eq!(state(ours).wrap_for(&keypair), Some("copy"));
        assert_eq!(state("older".into()).wrap_for(&keypair), None);
        // A server that does not say has only the one.
        let unsaid = state(serde_json::Value::Null);
        assert_eq!(unsaid.wrap_for(&keypair), Some("copy"));
        assert_eq!(unsaid.has_key_proof, None);
    }

    #[test]
    fn every_recovery_code_on_file_is_considered() {
        let one = serde_json::json!({ "id": "a", "kdfSalt": "s", "wrappedKey": "w" });
        assert_eq!(recovery_codes(&one), [&one]);
        let two = serde_json::json!({ "id": "a", "codes": [{ "id": "a" }, { "id": "b" }] });
        assert_eq!(recovery_codes(&two)[1]["id"], "b");
    }

    /// Mirrors what `cloud/src/middleware/api_key.rs` does with a presented key: strip the
    /// tag, split on the underscore, look up by prefix, compare a hex SHA-256. If this
    /// drifts, keys minted here authenticate nowhere.
    #[test]
    fn a_minted_key_has_the_shape_the_server_parses() {
        let minted = mint_access_key();

        assert!(minted.secret.starts_with("sk_stashpad_"));
        assert!(minted.prefix.starts_with("sk_stashpad_"));
        assert!(minted.secret.starts_with(&minted.prefix));

        let rest = minted.secret.strip_prefix("sk_stashpad_").expect("tag");
        let (prefix_hex, secret_part) = rest.split_once('_').expect("one underscore");

        assert_eq!(prefix_hex.len(), 8, "four bytes of prefix, hex encoded");
        assert!(prefix_hex.chars().all(|c| c.is_ascii_hexdigit()));

        assert_eq!(secret_part.len(), 43);
        assert!(secret_part.chars().all(|c| c.is_ascii_alphanumeric()));

        assert_eq!(minted.hash.len(), 64, "hex SHA-256");
        assert!(minted.hash.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(minted.last_four, secret_part[secret_part.len() - 4..]);
    }

    #[test]
    fn the_hash_is_of_the_whole_key() {
        use sha2::{Digest, Sha256};
        let minted = mint_access_key();
        assert_eq!(
            minted.hash,
            format!("{:x}", Sha256::digest(minted.secret.as_bytes()))
        );
    }

    #[test]
    fn two_keys_differ() {
        assert_ne!(mint_access_key().secret, mint_access_key().secret);
    }
}
