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

use crate::keychain::{
    decrypt_api_key, decrypt_legacy_secret, delete_api_key_from_keychain,
    delete_cloud_token_from_keychain, get_api_key_from_keychain, get_cloud_token_from_keychain,
    keychain_status, store_api_key_in_keychain, store_cloud_token_in_keychain, KeychainStatus,
};
use crate::localkey;
use crate::models::{default_cloud_endpoint, CloudConfig, Settings};
use crate::state::{lock_or_recover, SettingsState};
use crate::uierror::UiError;
use crate::utils::{get_app_dir, write_private};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Manager, State};

pub fn get_settings_path() -> PathBuf {
    get_app_dir().join("settings.json")
}

/// Open a secret that `settings.json` is still holding.
///
/// Two shapes can be in that slot and they are indistinguishable by inspection - both are
/// base64 AEAD output - so the device key is tried first, then the machine-key blob that
/// every pre-passphrase install has. That ordering is also what makes setting a passphrase
/// migrate transparently: the value opens under the old key once, and the next save
/// re-seals it under the new one.
///
/// Both steps fail closed. The retired XOR format is **not** tried here; it is reachable
/// only from [`migrate_secrets_into_keychain`], which runs once. Trying it on every read
/// is the original defect: any failure - corruption, tampering, a renamed machine - came
/// back as whatever XOR made of the bytes, presented as the secret.
fn open_stored_secret(encoded: &str) -> String {
    if localkey::is_unlocked() {
        if let Some(plaintext) = localkey::open_secret(encoded) {
            return plaintext;
        }
    }
    decrypt_api_key(encoded)
}

/// Set when `settings.json` is there but could not be opened at startup, so the first save
/// puts it aside instead of replacing it with the defaults the app is running on.
static UNREAD_FILE: AtomicBool = AtomicBool::new(false);

/// How often, and how far apart, an unreadable file is tried again. A virus scanner or a
/// backup holds a file for a moment.
const READ_ATTEMPTS: u32 = 5;
const READ_RETRY_DELAY: Duration = Duration::from_millis(100);

/// What `settings.json` holds, before its secrets are opened.
enum StoredSettings {
    /// There is none yet.
    Missing,
    /// It is there, and nobody knows what it says.
    Unreadable,
    /// It was damaged, and has been put aside.
    Damaged,
    Found(Box<Settings>),
}

/// The file's own name with something after it, e.g. `settings.json.corrupt`.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Read the settings file.
///
/// Every failure used to come back as the defaults without a word, and the next save wrote
/// them over a file that may have been fine - signing the user out and dropping their AI
/// provider.
fn read_settings_file(path: &Path) -> StoredSettings {
    let mut attempt = 1;
    let text = loop {
        match fs::read(path) {
            Ok(text) => break text,
            Err(e) if e.kind() == ErrorKind::NotFound => return StoredSettings::Missing,
            Err(e) if attempt == READ_ATTEMPTS => {
                log::error!("Could not read the settings, using the defaults: {}", e);
                return StoredSettings::Unreadable;
            }
            Err(e) => log::warn!("Could not read the settings, trying again: {}", e),
        }
        attempt += 1;
        std::thread::sleep(READ_RETRY_DELAY);
    };

    match serde_json::from_slice(&text) {
        Ok(settings) => StoredSettings::Found(Box::new(settings)),
        Err(e) => {
            let aside = beside(path, ".corrupt");
            log::error!(
                "The settings are damaged, using the defaults and keeping the file as {}: {}",
                aside.display(),
                e
            );
            match fs::rename(path, &aside) {
                Ok(()) => StoredSettings::Damaged,
                Err(e) => {
                    log::error!("Could not put the damaged settings aside: {}", e);
                    StoredSettings::Unreadable
                }
            }
        }
    }
}

pub fn load_settings_from_disk() -> Settings {
    let mut settings = match read_settings_file(&get_settings_path()) {
        StoredSettings::Found(settings) => *settings,
        StoredSettings::Missing | StoredSettings::Damaged => {
            return validate_settings(Settings::default())
        }
        StoredSettings::Unreadable => {
            UNREAD_FILE.store(true, Ordering::Relaxed);
            return validate_settings(Settings::default());
        }
    };
    open_secrets(&mut settings);
    // Validate and sanitize settings before returning
    validate_settings(settings)
}

/// Replace what the file holds for the two secrets by the secrets themselves: from the
/// credential store, or from the file where there is none.
fn open_secrets(settings: &mut Settings) {
    if let Some(ref mut ai_config) = settings.ai_config {
        if let Some(keychain_key) = get_api_key_from_keychain() {
            ai_config.api_key = keychain_key;
        } else if !ai_config.api_key.is_empty() {
            ai_config.api_key = open_stored_secret(&ai_config.api_key);
        }
    }
    if let Some(ref mut cloud_config) = settings.cloud_config {
        if let Some(keychain_token) = get_cloud_token_from_keychain() {
            cloud_config.access_token = Some(keychain_token);
        } else if let Some(ref token) = cloud_config.access_token {
            if !token.is_empty() {
                cloud_config.access_token = Some(open_stored_secret(token));
            }
        }
    }
}

/// Bring back the secrets that could not be opened at startup, now that the passphrase has
/// been entered. What has been entered since then stays.
pub fn reopen_secrets(state: &SettingsState) {
    let _saving = lock_or_recover(&SAVING);
    let StoredSettings::Found(mut stored) = read_settings_file(&get_settings_path()) else {
        return;
    };
    open_secrets(&mut stored);
    take_secrets(&mut state.lock_settings(), &stored);
}

/// Take over the secrets `current` lacks, each only for the server it belongs to.
fn take_secrets(current: &mut Settings, stored: &Settings) {
    if let (Some(ai_config), Some(stored)) = (&mut current.ai_config, &stored.ai_config) {
        if ai_config.api_key.is_empty()
            && crate::ai::same_endpoint(&ai_config.endpoint, &stored.endpoint)
        {
            ai_config.api_key = stored.api_key.clone();
        }
    }
    if let (Some(cloud_config), Some(stored)) = (&mut current.cloud_config, &stored.cloud_config) {
        // Empty is a token that could not be opened; none at all is a signed-out account.
        if cloud_config.access_token.as_deref() == Some("") && same_server(cloud_config, stored) {
            cloud_config.access_token = stored.access_token.clone();
        }
    }
}

fn same_server(a: &CloudConfig, b: &CloudConfig) -> bool {
    a.endpoint.trim_end_matches('/') == b.endpoint.trim_end_matches('/')
}

/// Most days completed stashes can be kept for. In step with the input in `Settings.svelte`.
pub const MAX_CLEAR_COMPLETED_DAYS: u32 = 365;

/// Largest accepted paste-as-attachment threshold, in bytes.
///
/// Must stay in step with the `max` the Settings panel clamps to - see the
/// "Paste as Attachment" input in `src/lib/components/Settings.svelte`.
pub const MAX_PASTE_AS_ATTACHMENT_THRESHOLD: u32 = 100_000;

/// Validates settings and falls back to defaults for any invalid values.
/// This ensures robustness against manual edits or corruption of settings.json.
pub fn validate_settings(mut settings: Settings) -> Settings {
    let defaults = Settings::default();

    // Validate new_stash_position: must be "top" or "bottom"
    if settings.new_stash_position != "top" && settings.new_stash_position != "bottom" {
        log::warn!(
            "Invalid new_stash_position '{}', defaulting to '{}'",
            settings.new_stash_position,
            defaults.new_stash_position
        );
        settings.new_stash_position = defaults.new_stash_position.clone();
    }

    // Validate clear_completed_strategy: must be "never", "on-close", or "after-n-days"
    let valid_strategies = ["never", "on-close", "after-n-days"];
    if !valid_strategies.contains(&settings.clear_completed_strategy.as_str()) {
        log::warn!(
            "Invalid clear_completed_strategy '{}', defaulting to '{}'",
            settings.clear_completed_strategy,
            defaults.clear_completed_strategy
        );
        settings.clear_completed_strategy = defaults.clear_completed_strategy.clone();
    }

    // Validate theme: must be "light", "dark", "system", or None
    if let Some(ref theme) = settings.theme {
        if !["light", "dark", "system"].contains(&theme.as_str()) {
            log::warn!("Invalid theme '{}', defaulting to None (system)", theme);
            settings.theme = None;
        }
    }

    // Validate clear_completed_days: must be at least 1 if strategy is after-n-days
    if settings.clear_completed_strategy == "after-n-days" && settings.clear_completed_days == 0 {
        log::warn!(
            "clear_completed_days is 0 with after-n-days strategy, defaulting to {}",
            defaults.clear_completed_days
        );
        settings.clear_completed_days = defaults.clear_completed_days;
    }
    settings.clear_completed_days = settings.clear_completed_days.min(MAX_CLEAR_COMPLETED_DAYS);

    // Validate paste_as_attachment_threshold: 0 is valid (ask user), so only cap the top
    // end. Clamp rather than reset - the user asked for "as large as possible", and
    // dropping them back to the default silently discards that intent.
    if settings.paste_as_attachment_threshold > MAX_PASTE_AS_ATTACHMENT_THRESHOLD {
        log::warn!(
            "paste_as_attachment_threshold {} is too high, clamping to {}",
            settings.paste_as_attachment_threshold,
            MAX_PASTE_AS_ATTACHMENT_THRESHOLD
        );
        settings.paste_as_attachment_threshold = MAX_PASTE_AS_ATTACHMENT_THRESHOLD;
    }

    // Discard update timestamps that sit implausibly far in the future. A clock that
    // jumped forward once would otherwise suppress every later update check - the 48h
    // deadline and the "remind me later" deadline would both never be reached again.
    let now_ms = crate::time::now_ms();
    let horizon = now_ms.saturating_add(24 * 60 * 60 * 1000);
    if settings.last_update_check_at.is_some_and(|t| t > horizon) {
        log::warn!("last_update_check_at is in the future, resetting");
        settings.last_update_check_at = None;
    }
    if settings
        .update_remind_after
        .is_some_and(|t| t > horizon + 7 * 24 * 60 * 60 * 1000)
    {
        log::warn!("update_remind_after is implausibly far ahead, resetting");
        settings.update_remind_after = None;
    }

    // Ensure cloud_config exists with default endpoint if not present
    if settings.cloud_config.is_none() {
        settings.cloud_config = Some(CloudConfig {
            enabled: false,
            endpoint: default_cloud_endpoint(),
            user_id: None,
            email: None,
            access_token: None,
            subscription_tier: None,
            subscription_status: None,
            subscription_period_end: None,
            enterprise_owner_id: None,
            last_sync_at: None,
        });
    }

    settings
}

/// How a secret was last persisted, so an unchanged one is never rewritten.
#[derive(Clone, PartialEq)]
struct StoredSecret {
    value: String,
    /// `true` when the keychain took it, `false` when we fell back to encrypted JSON.
    in_keychain: bool,
}

/// What the last successful `persist_settings_to_disk` wrote, per slot.
///
/// Writing the settings file is cheap; getting a secret into the OS credential store
/// is not. Every successful sync stamps `lastSyncAt` and saves settings, and sync runs
/// a couple of seconds after every local edit - so without this cache, simply typing a
/// stash drove a credential-store write for the API key *and* the cloud token, on a
/// Tokio worker, indefinitely. That is why "the app freezes" looked sync-related: the
/// credential store, not the network, was the bottleneck.
static LAST_API_KEY: Mutex<Option<StoredSecret>> = Mutex::new(None);
static LAST_CLOUD_TOKEN: Mutex<Option<StoredSecret>> = Mutex::new(None);

/// Persist one secret, skipping the credential store when the value has not changed.
///
/// Returns what belongs in `settings.json` for this slot: an empty string when the
/// keychain holds the secret, or the encrypted value when it does not.
fn persist_secret(
    cache: &Mutex<Option<StoredSecret>>,
    store: fn(&str) -> bool,
    secret: &str,
    label: &str,
) -> String {
    {
        let cached = lock_or_recover(cache);
        if let Some(previous) = cached.as_ref() {
            if previous.value == secret {
                // Already where it needs to be - no credential-store round trip.
                return if previous.in_keychain {
                    String::new()
                } else {
                    seal_for_file(secret, label)
                };
            }
        }
    }

    let in_keychain = store(secret);
    if !in_keychain {
        match keychain_status() {
            KeychainStatus::Working => {
                // The probe already proved this machine has a working credential store,
                // so this is a failure - a locked keychain, a denied prompt - and not a
                // machine that has none. Writing the encrypted-file copy here is exactly
                // how a momentary failure used to downgrade a secret permanently, with
                // nothing but an info log to show for it. Write nothing, keep the value
                // in memory for this session, and let the next save retry.
                log::error!(
                    "Credential store refused the {} although it works on this \n                     machine; not writing a weaker copy",
                    label
                );
                *lock_or_recover(cache) = None;
                return String::new();
            }
            KeychainStatus::Unavailable => {
                log::info!(
                    "No credential store for {}, using the device passphrase",
                    label
                );
            }
        }
    }
    *lock_or_recover(cache) = Some(StoredSecret {
        value: secret.to_string(),
        in_keychain,
    });

    if in_keychain {
        String::new()
    } else {
        seal_for_file(secret, label)
    }
}

/// What goes into `settings.json` on a machine with no credential store.
///
/// Sealed under the device passphrase when one is set, and **nothing at all** when it is
/// not. The machine key is no longer an option here: its inputs are the hostname, the app
/// directory and a constant in public source, so writing a secret under it looks like
/// protection and is not. A user who declines a passphrase keeps a fully working offline
/// app and re-enters the provider key next launch, which is the honest trade.
fn seal_for_file(secret: &str, label: &str) -> String {
    match localkey::seal_secret(secret) {
        Some(sealed) => sealed,
        None => {
            log::warn!(
                "No device passphrase is set, so the {} is not being written to disk",
                label
            );
            String::new()
        }
    }
}

/// Forget the cached secrets, so the next save writes them again.
///
/// Needed after an explicit logout: the credential is deleted behind the cache's back,
/// and a later save of the same token must not be skipped as "unchanged".
pub fn invalidate_secret_cache() {
    *lock_or_recover(&LAST_API_KEY) = None;
    *lock_or_recover(&LAST_CLOUD_TOKEN) = None;
}

/// Held while the settings are saved, so two saves cannot overtake each other.
static SAVING: Mutex<()> = Mutex::new(());

/// Write `settings.json`, moving any secrets into the keychain first.
///
/// Takes what to write from the live settings once it is this save's turn, never from a copy
/// its caller made: of two saves close together, the one with the older copy could finish
/// last, and the change was gone at the next start.
///
/// Blocking: touches the OS credential store and the filesystem. Callers running on
/// the async runtime must go through [`persist_settings_off_thread`] instead, or they
/// park a Tokio worker.
pub fn persist_settings_to_disk(state: &SettingsState) {
    let _saving = lock_or_recover(&SAVING);
    let path = get_settings_path();
    let mut settings_to_save = state.lock_settings().clone();

    // Handle API key storage - try keychain first, fallback to encryption
    if let Some(ref mut ai_config) = settings_to_save.ai_config {
        let api_key = ai_config.api_key.clone();

        if !api_key.is_empty() {
            ai_config.api_key = persist_secret(
                &LAST_API_KEY,
                store_api_key_in_keychain,
                &api_key,
                "API key",
            );
        }
    }

    // Handle cloud access token storage - try keychain first, fallback to encryption
    if let Some(ref mut cloud_config) = settings_to_save.cloud_config {
        if let Some(ref token) = cloud_config.access_token {
            if !token.is_empty() {
                cloud_config.access_token = Some(persist_secret(
                    &LAST_CLOUD_TOKEN,
                    store_cloud_token_in_keychain,
                    token,
                    "cloud token",
                ));
            }
        }
    }

    // Nothing can be sealed or opened before the passphrase is entered, so what the file has
    // sealed stays in it. Every sync saves the settings, and one that ran behind the prompt
    // used to empty both.
    if localkey::status() == localkey::LocalKeyStatus::Locked {
        if let StoredSettings::Found(stored) = read_settings_file(&path) {
            take_secrets(&mut settings_to_save, &stored);
        }
    }

    if UNREAD_FILE.load(Ordering::Relaxed) {
        if !put_aside(&path) {
            return;
        }
        UNREAD_FILE.store(false, Ordering::Relaxed);
    }
    write_settings_file(&path, &settings_to_save);
}

/// Keep the file nobody could read at startup. Whether it is out of the way now.
fn put_aside(path: &Path) -> bool {
    let aside = beside(path, ".unread");
    match fs::rename(path, &aside) {
        Ok(()) => {
            log::warn!(
                "Kept the settings that could not be read as {}",
                aside.display()
            );
            true
        }
        Err(e) if e.kind() == ErrorKind::NotFound => true,
        Err(e) => {
            log::error!("Not saving over settings that could not be read: {}", e);
            false
        }
    }
}

/// Write the settings to `path`, whole or not at all.
///
/// Losing the file costs the cloud config and `lastSyncAt`, and a missing `lastSyncAt` makes
/// the next sync push the entire dataset.
fn write_settings_file(path: &Path, settings: &Settings) {
    let text = match serde_json::to_vec_pretty(settings) {
        Ok(text) => text,
        Err(e) => {
            log::error!("Failed to serialize settings: {}", e);
            return;
        }
    };
    if let Err(e) = write_private(path, &text) {
        log::error!("Failed to write settings: {}", e);
    }
}

/// Persist settings without blocking the async runtime.
///
/// The credential store can take a noticeable moment, and Tokio does not move a task
/// that blocks its worker - so doing this inline on an async command starved the pool
/// and left every `invoke` in the app unanswered while the window kept painting.
pub async fn persist_settings_off_thread(state: &Arc<SettingsState>) {
    let state = state.clone();
    if let Err(e) =
        tauri::async_runtime::spawn_blocking(move || persist_settings_to_disk(&state)).await
    {
        log::error!("Settings persistence task failed: {}", e);
    }
}

#[tauri::command]
pub async fn get_settings(state: State<'_, Arc<SettingsState>>) -> Result<Settings, UiError> {
    let mut settings = state.lock_settings().clone();
    if let Some(ref mut cloud_config) = settings.cloud_config {
        cloud_config.access_token = None;
    }
    // The AI key stays in the backend too: the provider calls are made from `ai.rs`, so the
    // webview only needs to know whether one is saved.
    if let Some(ref mut ai_config) = settings.ai_config {
        ai_config.has_api_key = !ai_config.api_key.is_empty();
        ai_config.api_key = String::new();
    }
    Ok(settings)
}

#[tauri::command]
pub async fn save_settings(
    app: tauri::AppHandle,
    state: State<'_, Arc<SettingsState>>,
    mut settings: Settings,
) -> Result<(), UiError> {
    // One critical section, not five. Each `lock_settings()` is a blocking acquire on
    // an async worker, and this command runs on every keystroke in the settings panel;
    // taking the lock five times per call multiplied that contention for no reason.
    let (old_theme, old_autostart, old_toggle, dropped) = {
        let current = state.lock_settings();

        // An empty key means "keep the saved one" - the webview never has it to send back -
        // but only for the endpoint it was saved with. Otherwise a new endpoint from the
        // webview would inherit the key, and the next request would hand it to that host.
        if let Some(ref mut new_ai_config) = settings.ai_config {
            new_ai_config.has_api_key = false;
            if let Some(ref current_ai_config) = current.ai_config {
                if new_ai_config.api_key.is_empty()
                    && !current_ai_config.api_key.is_empty()
                    && crate::ai::same_endpoint(
                        &new_ai_config.endpoint,
                        &current_ai_config.endpoint,
                    )
                {
                    new_ai_config.api_key = current_ai_config.api_key.clone();
                }
            }
        }

        // Verify changes to cloud access token
        if let Some(ref mut new_cloud_config) = settings.cloud_config {
            if let Some(ref current_cloud_config) = current.cloud_config {
                // The token is restored only for the server it was issued by. The webview
                // never sees the token, but it can send a new endpoint, and carrying the
                // token across would hand it to whatever host that names on the next sync.
                if new_cloud_config.access_token.is_none()
                    && current_cloud_config.access_token.is_some()
                    && same_server(new_cloud_config, current_cloud_config)
                {
                    new_cloud_config.access_token = current_cloud_config.access_token.clone();
                }
            }
        }

        (
            current.theme.clone(),
            current.autostart,
            current
                .shortcuts
                .get(crate::shortcuts::GLOBAL_TOGGLE)
                .cloned(),
            DroppedSecrets::between(&current, &settings),
        )
    };
    // The same limits as on loading, or a value out of range works until the next start and
    // is then replaced.
    let mut settings = validate_settings(settings);

    // Publish to the in-memory state first, then write to disk off-thread. Callers only
    // need the new values to be live; waiting on the credential store and the
    // filesystem before returning is what used to stall the whole runtime.
    {
        let mut state_settings = state.lock_settings();
        keep_backend_fields(&mut settings, &state_settings);
        *state_settings = settings.clone();
    }
    dropped.delete().await;
    persist_settings_off_thread(&state).await;
    crate::sync_host::settings_changed();

    // Only when it changed: this command runs on every keystroke in the settings panel, and
    // re-registering an unchanged shortcut each time would be a needless round trip to the OS.
    let new_toggle = settings
        .shortcuts
        .get(crate::shortcuts::GLOBAL_TOGGLE)
        .cloned();
    if new_toggle != old_toggle {
        crate::shortcuts::apply_global_toggle(&app, old_toggle.as_deref(), new_toggle.as_deref());
    }

    // Follow the theme in the native window, not just in the page.
    if settings.theme != old_theme {
        if let Some(window) = app.get_webview_window("main") {
            // The window's own colour first. Whatever the webview leaves unpainted shows
            // this, so it has to be the new theme's background rather than the old one's
            // - or the desktop, which is what the transparent window used to expose.
            crate::utils::apply_window_background(
                &window,
                settings.visual_effects_enabled,
                settings.theme.as_deref(),
            );

            // Effects depend on the theme too (Acrylic picks its colour from it), but
            // only re-apply them when they are actually on: with them off the call just
            // clears Mica and Acrylic again, pointlessly tearing down and rebuilding the
            // DWM backdrop of an undecorated window mid-frame.
            if settings.visual_effects_enabled.unwrap_or(true) {
                crate::utils::apply_window_effects_to_window(
                    &window,
                    settings.visual_effects_enabled,
                    settings.theme.as_deref(),
                );
            }

            // Finally, make the webview re-commit its whole surface. A theme change
            // repaints every pixel and the composited result could come out truncated
            // partway down, leaving the rest of the window showing the backdrop until
            // the user reloaded by hand.
            crate::utils::nudge_webview_relayout(&window);
        }
    }

    // Toggle autostart. Registry work, so it goes off-thread too.
    if settings.autostart != old_autostart {
        let enable = settings.autostart;
        let app_handle = app.clone();
        let _ = tauri::async_runtime::spawn_blocking(move || {
            use tauri_plugin_autostart::ManagerExt;
            let autostart_manager = app_handle.autolaunch();
            let result = if enable {
                autostart_manager.enable()
            } else {
                autostart_manager.disable()
            };
            if let Err(e) = result {
                log::warn!("Failed to change autostart: {}", e);
            }
        })
        .await;
    }
    Ok(())
}

/// The stored secrets a save leaves behind, because it names another server without bringing
/// a secret for it.
///
/// The credential store holds one of each and does not know what server it is for. Left in
/// there, the old one came back at the next start and went to the new server.
struct DroppedSecrets {
    api_key: bool,
    token: bool,
}

impl DroppedSecrets {
    fn between(current: &Settings, new: &Settings) -> Self {
        let same_provider = |new: &str| {
            let current = current.ai_config.as_ref();
            current.is_some_and(|c| crate::ai::same_endpoint(new, &c.endpoint))
        };
        let same_cloud = |new: &CloudConfig| {
            let current = current.cloud_config.as_ref();
            current.is_some_and(|c| same_server(new, c))
        };
        Self {
            api_key: new
                .ai_config
                .as_ref()
                .is_some_and(|new| new.api_key.is_empty() && !same_provider(&new.endpoint)),
            token: new
                .cloud_config
                .as_ref()
                .is_some_and(|new| new.access_token.is_none() && !same_cloud(new)),
        }
    }

    async fn delete(self) {
        if !self.api_key && !self.token {
            return;
        }
        let _ = tauri::async_runtime::spawn_blocking(move || {
            // Not while a save that began earlier may still be storing the old one.
            let _saving = lock_or_recover(&SAVING);
            if self.api_key {
                delete_api_key_from_keychain();
            }
            if self.token {
                delete_cloud_token_from_keychain();
            }
            invalidate_secret_cache();
        })
        .await;
    }
}

/// Keep what only the backend writes, whatever the webview sent.
///
/// The webview saves its whole copy of the settings, and that copy can be older than ours: a
/// sync may have moved the cursor, or a refresh changed the subscription, since it last
/// heard. Taking its values would move the cursor back - and an absent one makes the next
/// sync push everything there is.
///
/// Only while the server is the same one. All of this describes an account there.
fn keep_backend_fields(incoming: &mut Settings, current: &Settings) {
    let (Some(new), Some(current)) = (&mut incoming.cloud_config, &current.cloud_config) else {
        return;
    };
    if !same_server(new, current) {
        return;
    }
    new.last_sync_at = current.last_sync_at.clone();
    new.email = current.email.clone();
    new.subscription_tier = current.subscription_tier.clone();
    new.subscription_status = current.subscription_status.clone();
    new.subscription_period_end = current.subscription_period_end.clone();
    new.enterprise_owner_id = current.enterprise_owner_id.clone();
}

/// Sign out of the cloud and destroy the stored credential.
///
/// `save_settings` deliberately restores a missing `access_token` so a frontend save
/// cannot wipe it (the token is never exposed to the webview). That protection also
/// meant clearing the fields in the UI left the JWT alive in the keychain forever, so
/// logout needs its own command that erases it explicitly.
#[tauri::command]
pub async fn cloud_logout(state: State<'_, Arc<SettingsState>>) -> Result<(), UiError> {
    // While there still is a token to ask with. Without this a copy of it, in a backup say,
    // went on working for weeks after signing out here.
    if let Err(e) = crate::sync::revoke_this_installation(&state).await {
        log::warn!(
            "Could not end this installation's session on the server: {}",
            e
        );
    }

    // Clear under the lock, then release it before touching the credential store. The
    // lock used to be held across a blocking delete and a full settings write, so every
    // other command that reads settings blocked its own worker waiting on it.
    {
        let mut settings = state.lock_settings();

        if let Some(ref mut config) = settings.cloud_config {
            config.access_token = None;
            config.user_id = None;
            config.email = None;
            config.subscription_tier = None;
            config.subscription_status = None;
            config.subscription_period_end = None;
            config.enterprise_owner_id = None;
            config.last_sync_at = None;
            config.enabled = false;
        }
    }
    // The next account must not find this one's key.
    crate::e2ee_session::clear_content_key();

    let _ = tauri::async_runtime::spawn_blocking(|| {
        let _saving = lock_or_recover(&SAVING);
        delete_cloud_token_from_keychain();
        // The credential is gone behind the cache's back, so drop what it remembers or
        // a later save of the same token would be skipped as unchanged.
        invalidate_secret_cache();
    })
    .await;

    persist_settings_off_thread(&state).await;
    crate::sync_host::settings_changed();
    Ok(())
}

/// Move secrets out of `settings.json` and into the credential store, once.
///
/// Until the credential store was actually compiled in, every secret lived in
/// `settings.json` under a key derived from the hostname, the app directory and a
/// constant in public source - so this runs for every existing installation on the first
/// launch after the fix.
///
/// Order matters and is the whole point: [`persist_secret`] only reports the file slot as
/// empty once the store has taken the value, so the field is blanked *after* the secret
/// is safely elsewhere. Blanking first and failing second would log the user out and lose
/// their provider key.
pub fn migrate_secrets_into_keychain(state: &SettingsState) {
    if keychain_status() != KeychainStatus::Working {
        return;
    }

    let Some((raw_api_key, raw_token)) = raw_file_secrets() else {
        return;
    };
    if raw_api_key.is_none() && raw_token.is_none() {
        return;
    }

    log::info!("Moving stored secrets from settings.json into the credential store");

    // The one place the retired XOR format is still read. `decrypt_legacy_secret` tries the
    // machine key first and only then XOR, so a value written by any past build is
    // recovered exactly once, here, and is written back into the credential store.
    let mut settings = state.lock_settings().clone();
    if let (Some(raw), Some(ai_config)) = (raw_api_key, settings.ai_config.as_mut()) {
        if ai_config.api_key.is_empty() {
            let recovered = decrypt_legacy_secret(&raw);
            if !recovered.is_empty() {
                log::info!("Recovered the provider key from an older storage format");
                ai_config.api_key = recovered;
            }
        }
    }
    if let (Some(raw), Some(cloud_config)) = (raw_token, settings.cloud_config.as_mut()) {
        if cloud_config
            .access_token
            .as_deref()
            .unwrap_or("")
            .is_empty()
        {
            let recovered = decrypt_legacy_secret(&raw);
            if !recovered.is_empty() {
                log::info!("Recovered the cloud token from an older storage format");
                cloud_config.access_token = Some(recovered);
            }
        }
    }

    // Put anything recovered back into the live settings before saving, or the next write
    // would overwrite the file with the empty values the steady-state reader produced.
    *state.lock_settings() = settings;
    persist_settings_to_disk(state);
}

/// The two secret slots exactly as `settings.json` holds them, undecrypted.
///
/// Reads the raw file rather than the loaded [`Settings`], because loading replaces the
/// stored value with the plaintext and would make every launch look like a migration.
fn raw_file_secrets() -> Option<(Option<String>, Option<String>)> {
    let text = fs::read_to_string(get_settings_path()).ok()?;
    let raw: serde_json::Value = serde_json::from_str(&text).ok()?;

    let slot = |pointer: &str| {
        raw.pointer(pointer)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    };

    Some((slot("/aiConfig/apiKey"), slot("/cloudConfig/accessToken")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked(endpoint: &str, cursor: Option<&str>, tier: &str) -> Settings {
        let config = serde_json::json!({
            "enabled": true,
            "endpoint": endpoint,
            "lastSyncAt": cursor,
            "subscriptionTier": tier,
        });
        Settings {
            cloud_config: serde_json::from_value(config).unwrap(),
            ..Settings::default()
        }
    }

    /// The webview's copy is behind whenever a sync finished since it last heard, and it
    /// saves the lot on every change of any setting.
    #[test]
    fn a_save_from_the_webview_does_not_move_the_sync_cursor_back() {
        let current = linked("https://api.test", Some("2026-12-22T10:00:00Z"), "pro");
        let mut incoming = linked("https://api.test/", None, "free");
        keep_backend_fields(&mut incoming, &current);
        let config = incoming.cloud_config.unwrap();
        assert_eq!(config.last_sync_at.as_deref(), Some("2026-12-22T10:00:00Z"));
        assert_eq!(config.subscription_tier.as_deref(), Some("pro"));
    }

    #[test]
    fn another_server_does_not_inherit_this_ones_cursor() {
        let current = linked("https://api.test", Some("2026-12-22T10:00:00Z"), "pro");
        let mut incoming = linked("https://other.test", None, "free");
        keep_backend_fields(&mut incoming, &current);
        assert_eq!(incoming.cloud_config.unwrap().last_sync_at, None);
    }

    fn with_secrets(ai: &str, key: &str, cloud: &str, token: Option<&str>) -> Settings {
        let ai = serde_json::json!({
            "enabled": true, "endpoint": ai, "model": "m", "apiKey": key
        });
        let cloud = serde_json::json!({
            "enabled": true, "endpoint": cloud, "accessToken": token
        });
        Settings {
            ai_config: serde_json::from_value(ai).unwrap(),
            cloud_config: serde_json::from_value(cloud).unwrap(),
            ..Settings::default()
        }
    }

    /// The passphrase has not been entered, so both secrets came out empty, and a sync saves.
    #[test]
    fn a_save_behind_the_passphrase_prompt_keeps_what_is_sealed() {
        let file = with_secrets(
            "https://ai.test",
            "sealed",
            "https://cloud.test",
            Some("sealed"),
        );
        let key = |s: &Settings| s.ai_config.as_ref().unwrap().api_key.clone();
        let token = |s: &Settings| s.cloud_config.as_ref().unwrap().access_token.clone();

        let mut saved = with_secrets("https://ai.test/", "", "https://cloud.test/", Some(""));
        take_secrets(&mut saved, &file);
        assert_eq!(key(&saved), "sealed");
        assert_eq!(token(&saved).as_deref(), Some("sealed"));

        // Not for another server, not over a new key, and not after signing out.
        let mut elsewhere = with_secrets("https://b.test", "", "https://b.test", Some(""));
        take_secrets(&mut elsewhere, &file);
        assert_eq!(key(&elsewhere), "");
        assert_eq!(token(&elsewhere).as_deref(), Some(""));

        let mut changed = with_secrets("https://ai.test", "new", "https://cloud.test", None);
        take_secrets(&mut changed, &file);
        assert_eq!(key(&changed), "new");
        assert_eq!(token(&changed), None);
    }

    #[test]
    fn a_secret_is_dropped_with_the_server_it_was_for() {
        let current = with_secrets("https://ai.test", "k", "https://cloud.test", Some("t"));
        let dropped = |new: &Settings| {
            let dropped = DroppedSecrets::between(&current, new);
            (dropped.api_key, dropped.token)
        };
        // A slash is not another server, and a new secret replaces the old one by itself.
        let same = with_secrets("https://ai.test/", "", "https://cloud.test/", None);
        assert_eq!(dropped(&same), (false, false));
        let moved = with_secrets("https://b.test", "", "https://b.test", None);
        assert_eq!(dropped(&moved), (true, true));
        let replaced = with_secrets("https://b.test", "new", "https://b.test", Some("new"));
        assert_eq!(dropped(&replaced), (false, false));
        let before_any = DroppedSecrets::between(&Settings::default(), &moved);
        assert!(
            before_any.api_key,
            "one from an earlier provider may still be stored"
        );
    }

    #[test]
    fn a_damaged_file_is_kept_and_not_taken_for_a_missing_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        assert!(matches!(read_settings_file(&path), StoredSettings::Missing));

        fs::write(&path, "{ \"theme\": ").unwrap();
        assert!(matches!(read_settings_file(&path), StoredSettings::Damaged));
        assert!(!path.exists());
        let kept = fs::read_to_string(folder.path().join("settings.json.corrupt")).unwrap();
        assert_eq!(kept, "{ \"theme\": ");

        write_settings_file(&path, &Settings::default());
        assert!(matches!(
            read_settings_file(&path),
            StoredSettings::Found(_)
        ));
        assert!(!folder.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn days_out_of_range_are_brought_into_it() {
        let days = |clear_completed_days| {
            validate_settings(Settings {
                clear_completed_strategy: "after-n-days".into(),
                clear_completed_days,
                ..Settings::default()
            })
            .clear_completed_days
        };
        assert_eq!(days(4_000_000_000), MAX_CLEAR_COMPLETED_DAYS);
        assert_eq!(days(30), 30);
        assert!(days(0) >= 1);
    }

    fn with_threshold(bytes: u32) -> Settings {
        Settings {
            paste_as_attachment_threshold: bytes,
            ..Settings::default()
        }
    }

    /// 0 is not "unset", it means "ask me what to do on every paste".
    #[test]
    fn paste_threshold_zero_is_preserved() {
        let settings = validate_settings(with_threshold(0));
        assert_eq!(settings.paste_as_attachment_threshold, 0);
    }

    /// The threshold counts bytes, not lines. A byte-scale value used to trip a stale
    /// line-count cap on load and get replaced with the default, which is why the
    /// setting appeared not to save at all.
    #[test]
    fn paste_threshold_byte_scale_value_survives() {
        let settings = validate_settings(with_threshold(5_000));
        assert_eq!(settings.paste_as_attachment_threshold, 5_000);
    }

    #[test]
    fn paste_threshold_above_max_is_clamped_not_reset() {
        let settings = validate_settings(with_threshold(250_000));
        assert_eq!(
            settings.paste_as_attachment_threshold,
            MAX_PASTE_AS_ATTACHMENT_THRESHOLD
        );
    }

    #[test]
    fn paste_threshold_defaults_to_500_bytes() {
        assert_eq!(Settings::default().paste_as_attachment_threshold, 500);
    }
}
