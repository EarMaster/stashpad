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

//! Decides when to sync with Stashpad Cloud, what to send, and which copy wins.
//!
//! - Real-time: a notification from another device triggers a sync
//! - On-demand: any local mutation schedules a debounced one ([`SyncEngine::trigger`])
//! - Fallback: a periodic poll in case the socket is down
//! - Conflict resolution: Last-Write-Wins on `updated_at`
//!
//! This lived in the webview (`cloud-sync.ts`) until it moved here, so that the interface
//! only shows a status and presses buttons. **It knows nothing of Tauri**, and has to stay
//! that way: everything it needs from outside goes through [`SyncBackend`], which
//! `sync_host.rs` implements for the app and the tests below implement for themselves.
//!
//! Timestamp units are a recurring trap here. Locally `updated_at` is **Unix seconds**; the
//! cloud speaks **RFC 3339 strings**. Comparisons are done at second granularity so a
//! round-trip through the server cannot make a record look newer than its local copy.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time::{sleep, Instant};

use crate::models::{
    Attachment, CloudConfig, Context, ContextRule, StashItem, StashPosition, DEFAULT_CONTEXT_ID,
};
use crate::state::lock_or_recover;
use crate::uierror::UiError;

/// Fallback polling interval, used when the WebSocket is unavailable.
const FALLBACK_SYNC_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// How long local changes are collected before a sync carries them.
const DEBOUNCE_DELAY: Duration = Duration::from_secs(2);

/// Floor on how often a notification from another device may start a sync.
///
/// A notification is a hint that something changed, not an instruction to sync immediately.
/// Without a floor, two devices notified by each other's syncs drove one another in a
/// permanent loop, and the constant import work made the app unresponsive. The server no
/// longer announces no-op requests, but this keeps a single misbehaving or older server from
/// being able to do it again.
const REMOTE_SYNC_MIN_INTERVAL: Duration = Duration::from_secs(5);

/// First retry delay after a failed attachment upload; doubles with each failure.
const UPLOAD_RETRY_BASE: Duration = Duration::from_secs(60);

/// Ceiling on the upload retry delay.
const UPLOAD_RETRY_MAX: Duration = Duration::from_secs(30 * 60);

/// How many attachments one sync cycle will transfer.
///
/// Uploads run one at a time and each is bounded only by the 300 s transfer timeout, so a
/// backlog of stalled files could hold the sync - and therefore stashes and contexts too -
/// for hours, with the header stuck on "syncing". What is left goes out on the next cycle.
const MAX_UPLOADS_PER_CYCLE: usize = 10;

/// Wall-clock ceiling on the attachment phase of a single sync.
///
/// A cap on the count alone is not enough: ten files that each take the full transfer
/// timeout is still nearly an hour.
const ATTACHMENT_PHASE_BUDGET: Duration = Duration::from_secs(2 * 60);

/// Subscription tiers entitled to cloud sync on their own.
///
/// Deliberately excludes 'enterprise': that tier only names who an enterprise subscription
/// is billed to, not who has consumed a seat. An owner who has not accepted a seat -
/// including one of their own - has no entitlement either, same as any teammate; it is
/// `enterprise_owner_id` that grants it. Matches `has_cloud_storage` in `cloud/src/quota.rs`
/// and the check in the website's `AccountDashboard.svelte` - all three move together.
const SYNC_ENTITLED_TIERS: [&str; 1] = ["pro"];

const AUTH_EXPIRED: &str = "Authentication expired. Please log in again.";

/// What the interface shows about syncing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncStatus {
    Idle,
    Syncing,
    Success,
    Error,
    AuthError,
}

/// A translatable explanation of a status, for the cases where the raw message is a
/// technical string no user should have to read. Names a key and supplies the values; the
/// interface translates it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusDetail {
    pub key: &'static str,
    pub values: DetailValues,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailValues {
    pub file_name: String,
    pub count: usize,
    pub minutes: u64,
}

/// The parts of the cloud config only this side writes. They travel with every status so the
/// interface can show them, and `save_settings` never takes them back from it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountState {
    pub last_sync_at: Option<String>,
    pub subscription_tier: Option<String>,
    pub subscription_status: Option<String>,
    pub subscription_period_end: Option<String>,
    pub enterprise_owner_id: Option<String>,
}

impl From<&CloudConfig> for AccountState {
    fn from(config: &CloudConfig) -> Self {
        Self {
            last_sync_at: config.last_sync_at.clone(),
            subscription_tier: config.subscription_tier.clone(),
            subscription_status: config.subscription_status.clone(),
            subscription_period_end: config.subscription_period_end.clone(),
            enterprise_owner_id: config.enterprise_owner_id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusUpdate {
    pub status: SyncStatus,
    /// English. Shown as it is unless `code` or `detail` has a translation.
    pub message: Option<String>,
    /// Looked up as `errors.<code>`, like any other backend error. Empty for most.
    pub code: String,
    /// Whether the sync actually wrote remote data into the local database. The interface
    /// reloads its whole stash list when it hears this, which is far too expensive to do
    /// after a sync that pulled nothing - and most syncs pull nothing.
    pub applied_remote_changes: bool,
    pub detail: Option<StatusDetail>,
    pub account: Option<AccountState>,
}

/// Something the interface may want to know.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncEvent {
    Status(Box<StatusUpdate>),
    /// Attachments this device knows of but holds no bytes for.
    AttachmentsMissing(Vec<String>),
}

/// Called with the id of the device a remote notification came from, if it named one.
pub type RemoteListener = Arc<dyn Fn(Option<String>) + Send + Sync>;

/// Everything the engine needs from the outside: the database, the network, the settings and
/// somewhere to report to.
pub trait SyncBackend: Send + Sync + 'static {
    /// The cloud config as it is right now.
    fn config(&self) -> Option<CloudConfig>;
    /// Record how far this account has synced. Ignored when `user_id` is no longer the one
    /// signed in: a cursor left behind for the next account would make its first sync
    /// incremental, and everything not flagged as changed would never be sent.
    fn save_cursor(
        &self,
        user_id: Option<String>,
        cursor: String,
    ) -> impl Future<Output = ()> + Send;
    /// Re-read the subscription into the config.
    fn refresh_account(&self) -> impl Future<Output = Result<(), UiError>> + Send;

    fn device_id(
        &self,
        migrate_from: Option<String>,
    ) -> impl Future<Output = Result<String, UiError>> + Send;
    fn device_name(&self) -> impl Future<Output = String> + Send;

    fn load_stashes(&self) -> Result<Vec<StashItem>, UiError>;
    fn load_contexts(&self) -> Result<Vec<Context>, UiError>;
    /// Records changed locally, marked in flight so a concurrent edit stays queued.
    fn claim_stashes(&self) -> Result<Vec<StashItem>, UiError>;
    fn claim_contexts(&self) -> Result<Vec<Context>, UiError>;
    fn claim_positions(&self) -> Result<Vec<StashPosition>, UiError>;
    /// Attachments taken out of each stash that the server has not heard of, by stash.
    fn removed_attachments(&self) -> Result<HashMap<String, Vec<String>>, UiError>;
    fn forget_removed_attachments(&self, ids: &[String]) -> Result<(), UiError>;
    fn mark_stashes_synced(&self, ids: &[String]) -> Result<(), UiError>;
    fn mark_contexts_synced(&self, ids: &[String]) -> Result<(), UiError>;
    fn mark_positions_synced(&self, ids: &[String]) -> Result<(), UiError>;
    /// Write records from the server, keeping the server's timestamps.
    fn import_stashes(&self, stashes: Vec<StashItem>) -> Result<(), UiError>;
    fn import_contexts(&self, contexts: Vec<Context>) -> Result<(), UiError>;
    /// Returns how many rows moved.
    fn import_positions(&self, positions: Vec<StashPosition>) -> Result<usize, UiError>;

    fn push_stashes(&self, payload: Value) -> impl Future<Output = Result<Value, UiError>> + Send;
    fn push_contexts(&self, payload: Value) -> impl Future<Output = Result<Value, UiError>> + Send;
    /// Returns true only when bytes were actually sent.
    fn upload_attachment(&self, id: String) -> impl Future<Output = Result<bool, UiError>> + Send;
    /// Re-encrypt a few attachments uploaded before encryption was switched on.
    fn convert_attachments(&self) -> impl Future<Output = Result<(), UiError>> + Send;

    /// Listen for changes made on other devices, replacing any connection there is.
    fn connect(&self, on_remote_change: RemoteListener) -> Result<(), UiError>;
    fn disconnect(&self);

    fn emit(&self, event: SyncEvent);
}

struct EngineState {
    /// Set by `start`. Until then nothing syncs: the device id is not settled yet.
    started: bool,
    /// Whether syncing was on the last time the settings were looked at.
    enabled: bool,
    device_id: Option<String>,
    device_name: Option<String>,
    status: StatusUpdate,
    periodic: Option<JoinHandle<()>>,
    debounce: Option<JoinHandle<()>>,
    /// Coalesces a burst of remote notifications into a single sync.
    remote: Option<JoinHandle<()>>,
    /// When the last notification-driven sync started, for the rate floor.
    last_remote_sync: Option<Instant>,
    /// Consecutive upload failures per attachment, used to grow the retry delay.
    upload_failures: HashMap<String, u32>,
    /// Earliest time a failed upload may be retried.
    upload_retry_after: HashMap<String, Instant>,
}

pub struct SyncEngine<B: SyncBackend> {
    backend: B,
    runtime: Handle,
    me: Weak<Self>,
    syncing: AtomicBool,
    state: Mutex<EngineState>,
}

/// Clears the "a sync is running" flag however the sync ends, a panic included. Left set, it
/// refuses every later sync until the app restarts.
struct SyncingGuard<'a>(&'a AtomicBool);

impl Drop for SyncingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// How the attachment phase went.
#[derive(Default)]
struct Uploads {
    /// Bytes were sent, so other devices have something new to hear about.
    sent: bool,
    failure: Option<(String, StatusDetail)>,
}

impl<B: SyncBackend> SyncEngine<B> {
    /// `runtime` is where timers and background syncs run.
    pub fn new(backend: B, runtime: Handle) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            backend,
            runtime,
            me: me.clone(),
            syncing: AtomicBool::new(false),
            state: Mutex::new(EngineState {
                started: false,
                enabled: false,
                device_id: None,
                device_name: None,
                status: StatusUpdate {
                    status: SyncStatus::Idle,
                    message: None,
                    code: String::new(),
                    applied_remote_changes: false,
                    detail: None,
                    account: None,
                },
                periodic: None,
                debounce: None,
                remote: None,
                last_remote_sync: None,
                upload_failures: HashMap::new(),
                upload_retry_after: HashMap::new(),
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, EngineState> {
        lock_or_recover(&self.state)
    }

    /// The last status reported, for an interface that has just opened.
    pub fn status(&self) -> StatusUpdate {
        self.state().status.clone()
    }

    /// Begin syncing if the account may, starting with a sync right away.
    ///
    /// Safe to call again, which a reloaded webview does. `legacy_device_id` is what the
    /// webview still holds from before the id was kept on disk - see `get_device_id`.
    pub async fn start(&self, legacy_device_id: Option<String>) {
        self.resolve_device(legacy_device_id).await;

        // Entitlement must be known before the gate below is evaluated, otherwise a device
        // linked via the code flow never syncs until someone opens Settings.
        self.refresh_entitlement().await;

        let enabled = self.entitled_config().is_some();
        {
            let mut state = self.state();
            state.started = true;
            state.enabled = enabled;
        }
        if enabled {
            self.start_periodic();
            self.sync().await;
        }
    }

    /// Start or stop syncing when the settings now say otherwise.
    pub fn settings_changed(&self) {
        let enabled = self.entitled_config().is_some();
        let was_enabled = {
            let mut state = self.state();
            if !state.started {
                return;
            }
            std::mem::replace(&mut state.enabled, enabled)
        };

        if enabled && !was_enabled {
            self.start_periodic();
            self.spawn_sync();
        } else if !enabled && was_enabled {
            self.stop_periodic();
        }
    }

    /// Called after a successful login so sync starts without waiting for a restart.
    pub async fn authenticated(&self) {
        self.refresh_entitlement().await;
        self.settings_changed();

        if self.entitled_config().is_none() {
            self.report(
                SyncStatus::Error,
                Some("This account is not entitled to cloud sync. Check your subscription."),
            );
            return;
        }

        // A new token is an event, not a state transition, so this cannot be left to
        // settings_changed. Re-authenticating after a session expired means the account was
        // already enabled and entitled, so it sees no change and starts nothing. The stale
        // auth error then stood until the 15-minute fallback came round, with the panel
        // still offering "log in again" to someone who just had.
        //
        // Restarting rather than only starting also replaces the WebSocket, which is still
        // holding the credentials the server has stopped accepting.
        self.stop_periodic();
        self.start_periodic();
        self.sync().await;
    }

    /// Schedule a debounced sync. Call after *any* local mutation.
    pub fn trigger(&self) {
        if !self.state().started || self.entitled_config().is_none() {
            return;
        }
        let me = self.me.clone();
        let task = self.runtime.spawn(async move {
            sleep(DEBOUNCE_DELAY).await;
            if let Some(engine) = me.upgrade() {
                engine.sync_or_wait();
            }
        });
        // Only ever aborts a sleep: the sync itself runs in a task of its own.
        if let Some(previous) = self.state().debounce.replace(task) {
            previous.abort();
        }
    }

    /// Schedule a sync in response to a change on another device.
    ///
    /// Kept separate from [`trigger`](Self::trigger) because the two fail differently. A
    /// local mutation is trusted and only needs debouncing; a notification must also be
    /// rate-limited, or a pair of devices notified by each other's syncs drive one another
    /// without pause. A burst collapses into one sync, and a notification arriving inside
    /// [`REMOTE_SYNC_MIN_INTERVAL`] is deferred to the end of it rather than dropped.
    pub fn remote_change(&self, source_device: Option<String>) {
        if self.entitled_config().is_none() {
            return;
        }
        let mut state = self.state();
        // Our own push, coming back round.
        if source_device.is_some() && source_device == state.device_id {
            return;
        }
        // A burst is already pending; the sync it will run covers this notification too.
        if state.remote.is_some() {
            return;
        }
        log::debug!(
            "[CloudSync] {:?} changed something - syncing",
            source_device
        );

        let floor = state.last_remote_sync.map_or(Duration::ZERO, |last| {
            REMOTE_SYNC_MIN_INTERVAL.saturating_sub(last.elapsed())
        });
        let wait = DEBOUNCE_DELAY.max(floor);
        let me = self.me.clone();
        state.remote = Some(self.runtime.spawn(async move {
            sleep(wait).await;
            if let Some(engine) = me.upgrade() {
                {
                    let mut state = engine.state();
                    state.remote = None;
                    state.last_remote_sync = Some(Instant::now());
                }
                engine.sync_or_wait();
            }
        }));
    }

    /// Run a due sync, or put it off while one is running.
    ///
    /// The running sync collected its records before this change existed, and [`sync`]
    /// (Self::sync) refuses to start a second one. Letting it go at that left the change
    /// sitting until something else happened to sync, up to 15 minutes later.
    fn sync_or_wait(&self) {
        if self.syncing.load(Ordering::Acquire) {
            self.trigger();
        } else {
            self.spawn_sync();
        }
    }

    fn spawn_sync(&self) {
        if let Some(engine) = self.me.upgrade() {
            self.runtime.spawn(async move { engine.sync().await });
        }
    }

    fn start_periodic(&self) {
        {
            let mut state = self.state();
            if state.periodic.is_some() {
                return;
            }
            let me = self.me.clone();
            state.periodic = Some(self.runtime.spawn(async move {
                loop {
                    sleep(FALLBACK_SYNC_INTERVAL).await;
                    match me.upgrade() {
                        Some(engine) => engine.spawn_sync(),
                        None => return,
                    }
                }
            }));
        }

        let me = self.me.clone();
        let connected = self.backend.connect(Arc::new(move |source| {
            if let Some(engine) = me.upgrade() {
                engine.remote_change(source);
            }
        }));
        if let Err(e) = connected {
            log::error!("[CloudSync] Failed to connect WebSocket: {}", e);
        }
        log::info!("[CloudSync] Periodic sync started");
    }

    fn stop_periodic(&self) {
        {
            let mut state = self.state();
            if let Some(task) = state.periodic.take() {
                task.abort();
                log::info!("[CloudSync] Periodic sync stopped");
            }
            // Drop any sync a notification had queued: the socket is going away, and on a
            // logout the deferred sync would otherwise fire against cleared credentials.
            if let Some(task) = state.remote.take() {
                task.abort();
            }
        }
        self.backend.disconnect();
    }

    /// The config, if this account is set up and allowed to sync.
    fn entitled_config(&self) -> Option<CloudConfig> {
        self.backend.config().filter(|config| {
            config.enabled
                && (config
                    .subscription_tier
                    .as_deref()
                    .is_some_and(|tier| SYNC_ENTITLED_TIERS.contains(&tier))
                    || config.enterprise_owner_id.is_some())
        })
    }

    /// Settle the device id and name once, before anything sends them.
    async fn resolve_device(&self, legacy_id: Option<String>) -> (String, String) {
        let known = {
            let state = self.state();
            state.device_id.clone().zip(state.device_name.clone())
        };
        if let Some(known) = known {
            return known;
        }

        let id = match self.backend.device_id(legacy_id.clone()).await {
            Ok(id) => id,
            Err(e) => {
                // Sync must not stop because a file could not be read.
                log::error!("[CloudSync] Failed to read the stored device id: {}", e);
                legacy_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
            }
        };
        let name = self.backend.device_name().await;

        let mut state = self.state();
        state.device_id = Some(id.clone());
        state.device_name = Some(name.clone());
        (id, name)
    }

    /// Refresh the cached subscription from the cloud.
    ///
    /// A failed fetch leaves the cached tier untouched rather than clearing it: an offline
    /// start must not look like a downgrade.
    async fn refresh_entitlement(&self) {
        let linked = self
            .backend
            .config()
            .is_some_and(|config| config.enabled && is_set(config.user_id.as_deref()));
        if !linked {
            return;
        }
        if let Err(e) = self.backend.refresh_account().await {
            if is_auth_error(&e.message) {
                self.report(SyncStatus::AuthError, Some(AUTH_EXPIRED));
            } else {
                log::warn!("[CloudSync] Could not refresh subscription tier: {}", e);
            }
        }
    }

    fn report(&self, status: SyncStatus, message: Option<&str>) {
        self.set_status(status, message, "", false, None);
    }

    fn set_status(
        &self,
        status: SyncStatus,
        message: Option<&str>,
        code: &str,
        applied_remote_changes: bool,
        detail: Option<StatusDetail>,
    ) {
        let update = StatusUpdate {
            status,
            message: message.map(str::to_string),
            code: code.to_string(),
            applied_remote_changes,
            detail,
            account: self.backend.config().as_ref().map(AccountState::from),
        };
        // An interface that opens later asks for this one, and must not be told to reload
        // for changes it has just loaded.
        self.state().status = StatusUpdate {
            applied_remote_changes: false,
            ..update.clone()
        };
        self.backend.emit(SyncEvent::Status(Box::new(update)));
    }

    /// Perform a full sync with the cloud. False when there was nothing it could do.
    pub async fn sync(&self) -> bool {
        let Some(config) = self.entitled_config() else {
            return false;
        };
        if self.syncing.swap(true, Ordering::AcqRel) {
            return false;
        }
        let _guard = SyncingGuard(&self.syncing);
        self.report(SyncStatus::Syncing, None);

        match self.run(&config).await {
            Ok(completed) => completed,
            Err(e) if e.code == "cloud.subscription_required" => {
                // The server no longer counts this account as entitled - a subscription that
                // lapsed while the device stayed linked. Re-read the tier so the gate stops
                // the cycle and Settings shows the upgrade option, rather than failing the
                // same way every few minutes.
                log::warn!("[CloudSync] Cloud storage is not part of this account any more");
                self.refresh_entitlement().await;
                self.settings_changed();
                self.set_status(SyncStatus::Error, Some(&e.message), &e.code, false, None);
                false
            }
            Err(e) => {
                log::error!("[CloudSync] Sync failed: {}", e);
                let status = if is_auth_error(&e.message) {
                    SyncStatus::AuthError
                } else {
                    SyncStatus::Error
                };
                self.set_status(status, Some(&e.message), &e.code, false, None);
                false
            }
        }
    }

    async fn run(&self, config: &CloudConfig) -> Result<bool, UiError> {
        let (device_id, device_name) = self.resolve_device(None).await;

        // Claiming marks records in flight, so an edit made while the request is running
        // stays queued instead of being acknowledged away. Done before anything is loaded,
        // so whatever is acknowledged later was in what was sent.
        let changed_stashes = self.backend.claim_stashes()?;
        let changed_contexts = self.backend.claim_contexts()?;

        // An error here ends the sync. Carrying on with an empty list would make every
        // record from the server look new, and write it over local edits that are newer.
        let local_stashes = self.backend.load_stashes()?;
        let local_contexts = self.backend.load_contexts()?;

        // Push only what changed. Without a cursor this device has never successfully
        // synced, so send everything once to give the server a complete picture.
        let cursor = config.last_sync_at.clone().filter(|c| !c.is_empty());
        let (push_stashes, push_contexts) = match cursor {
            None => (&local_stashes, &local_contexts),
            Some(_) => (&changed_stashes, &changed_contexts),
        };

        // Orderings are claimed separately from the records: a reorder must not drag the
        // record's content along, or it can overwrite an edit made elsewhere.
        let push_positions = self.backend.claim_positions()?;
        // Read after the stashes were claimed: a removal queues its stash again, so one made
        // since then goes out with the next push at the latest.
        let removed = self.backend.removed_attachments()?;

        let context_payload = json!({
            "deviceId": device_id,
            "deviceName": device_name,
            "lastSyncAt": cursor,
            "contexts": push_contexts.iter().map(context_payload).collect::<Vec<_>>(),
        });
        let stash_payload = json!({
            "deviceId": device_id,
            "deviceName": device_name,
            "lastSyncAt": cursor,
            "stashes": push_stashes.iter().map(|s| stash_payload(s, &removed)).collect::<Vec<_>>(),
            "positions": push_positions,
        });

        // Contexts first, then stashes, then attachments: the server has foreign keys.
        let mut auth_rejected = false;
        let context_response = self.accepted(
            "Context",
            self.backend.push_contexts(context_payload).await,
            &mut auth_rejected,
        )?;
        let stash_response = self.accepted(
            "Stash",
            self.backend.push_stashes(stash_payload).await,
            &mut auth_rejected,
        )?;

        // Whether the server actually gave us something to write, so the interface can skip
        // its full reload when it did not.
        let mut applied = false;
        let mut stash_count = 0;
        let mut context_count = 0;

        if let Some(response) = &context_response {
            let synced = synced_records(response)?;
            applied |= self.merge_contexts(synced, &local_contexts)?;
            context_count = synced.len();
            let sent = push_contexts.iter().map(|c| &c.id);
            let accepted = accepted_ids("contexts", sent, response);
            if !accepted.is_empty() {
                if let Err(e) = self.backend.mark_contexts_synced(&accepted) {
                    // Leaving the flags set only costs a redundant push next cycle.
                    log::warn!("[CloudSync] Could not clear pending contexts: {}", e);
                }
            }
        }

        if let Some(response) = &stash_response {
            let synced = synced_records(response)?;
            applied |= self.merge_stashes(synced, &local_stashes)?;
            stash_count = synced.len();
            let sent = push_stashes.iter().map(|s| &s.id);
            let accepted = accepted_ids("stashes", sent, response);
            if !accepted.is_empty() {
                if let Err(e) = self.backend.mark_stashes_synced(&accepted) {
                    log::warn!("[CloudSync] Could not clear pending stashes: {}", e);
                }
                let gone: Vec<String> = accepted
                    .iter()
                    .filter_map(|id| removed.get(id))
                    .flatten()
                    .cloned()
                    .collect();
                if let Err(e) = self.backend.forget_removed_attachments(&gone) {
                    log::warn!("[CloudSync] Could not clear removed attachments: {}", e);
                }
            }

            // Orderings the server accepted are cleared by id. Only rows still in flight are
            // cleared, so a reorder made during the push stays queued.
            let sent: Vec<String> = push_positions.iter().map(|p| p.id.clone()).collect();
            if !sent.is_empty() {
                self.backend.mark_positions_synced(&sent)?;
            }

            // Orderings from other devices, without the ones we just sent coming back. They
            // count as a remote change: a sync that moved rows but changed no text still
            // reorders what the user is looking at.
            let incoming = response["positions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| !sent.iter().any(|id| p["id"].as_str() == Some(id)))
                .map(|p| parse::<StashPosition>(p.clone()))
                .collect::<Result<Vec<_>, _>>()?;
            if !incoming.is_empty() {
                applied |= self.backend.import_positions(incoming)? > 0;
            }
        }

        // Stop here if the server would not have us, so the auth error stands and the user
        // gets a "log in again" prompt that stays put instead of blinking past behind a
        // success. It also keeps a bad token from failing every attachment in turn and
        // putting each one into a retry backoff it did not earn.
        if auth_rejected {
            return Ok(false);
        }

        let uploads = self.upload_pending(&local_stashes).await;

        // Never allowed to fail the sync: the stashes it carried are fine either way, and
        // the pass simply resumes next time.
        if let Err(e) = self.backend.convert_attachments().await {
            log::warn!("[CloudSync] Could not re-encrypt older attachments: {}", e);
        }

        let server_time = [&stash_response, &context_response]
            .into_iter()
            .flatten()
            .filter_map(|response| response["serverTime"].as_str())
            .find(|time| !time.is_empty())
            .map_or_else(crate::time::now_iso, str::to_string);
        self.backend
            .save_cursor(config.user_id.clone(), server_time)
            .await;

        let summary = format!("Synced {} stashes, {} contexts", stash_count, context_count);
        log::info!("[CloudSync] {}", summary);
        let refusal = refusal([&context_response, &stash_response].into_iter().flatten());
        match uploads.failure {
            // What the server would not take is on no other device, whatever else went well.
            _ if refusal.is_some() => {
                let (code, message) = refusal.unwrap_or_default();
                self.set_status(SyncStatus::Error, Some(message), code, applied, None);
            }
            // Stashes syncing while attachments silently fail is not a success. What was
            // pulled *down* is still reported: omitting it left new stashes invisible until
            // something else happened to reload the queue.
            Some((message, detail)) => self.set_status(
                SyncStatus::Error,
                Some(&format!("Attachments could not be uploaded: {}", message)),
                "",
                applied,
                Some(detail),
            ),
            None => self.set_status(SyncStatus::Success, Some(&summary), "", applied, None),
        }

        // Confirming an upload publishes the file server-side but emits no notification of
        // its own, so other devices would not hear about it until their next fallback poll.
        // One more pass makes the stash endpoint broadcast. This terminates: the second pass
        // uploads nothing, so it does not re-arm.
        if uploads.sent {
            log::info!("[CloudSync] Attachments uploaded - notifying other devices");
            self.trigger();
        }
        Ok(true)
    }

    /// The response, or `None` when the server refused the credentials.
    ///
    /// The refusal is reported here and remembered in `auth_rejected`; any other failure
    /// ends the sync.
    fn accepted(
        &self,
        kind: &str,
        result: Result<Value, UiError>,
        auth_rejected: &mut bool,
    ) -> Result<Option<Value>, UiError> {
        match result {
            Ok(response) => Ok(Some(response)),
            Err(e) if is_auth_error(&e.message) => {
                log::warn!("[CloudSync] {} sync rejected the credentials: {}", kind, e);
                *auth_rejected = true;
                self.report(SyncStatus::AuthError, Some(AUTH_EXPIRED));
                Ok(None)
            }
            // A coded error keeps its code, and its sentence as it is: the interface has a
            // translation for it, and `sync` acts on one of them.
            Err(e) if !e.code.is_empty() => Err(e),
            Err(e) => Err(format!("{} sync failed: {}", kind, e).into()),
        }
    }

    /// Merge server stashes with local data. Returns whether anything was written locally.
    fn merge_stashes(&self, server: &[Value], local: &[StashItem]) -> Result<bool, UiError> {
        let by_id: HashMap<&str, &StashItem> = local.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut to_save = Vec::new();

        for record in server {
            let mine = record["id"].as_str().and_then(|id| by_id.get(id));
            match mine {
                None => to_save.push(server_stash(record)?),
                // Attachment metadata can change without the stash's own updatedAt moving.
                // Confirming an upload publishes the file to other devices but touches only
                // the server-side cursor, never the client clock that last-write-wins
                // compares. Without the second condition the receiving device rejects the
                // record as "not newer" and the attachment never arrives.
                Some(mine)
                    if server_seconds(record, "createdAt") > stash_seconds(mine)
                        || has_unknown_attachments(record, mine) =>
                {
                    let mut stash = server_stash(record)?;
                    stash.attachments = merge_attachments(&mine.attachments, stash.attachments);
                    to_save.push(stash);
                }
                Some(_) => {}
            }
        }

        let imported = !to_save.is_empty();
        if imported {
            self.backend.import_stashes(to_save)?;
        }

        // Every attachment we know of but hold no bytes for. Built from the data already in
        // hand: re-reading the stash list here meant loading every stash three times per
        // sync, a visible stall once there are a few hundred of them.
        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        // A deleted stash keeps its attachments' rows without their files, and nobody is ever
        // going to open those.
        for stash in local.iter() {
            for attachment in &stash.attachments {
                let is_blank = attachment.file_path.trim().is_empty();
                if seen.insert(attachment.id.as_str()) && is_blank && !stash.deleted {
                    missing.push(attachment.id.clone());
                }
            }
        }
        let live = server.iter().filter(|record| !is_deleted(record));
        for id in live.flat_map(attachment_ids) {
            if seen.insert(id) {
                missing.push(id.to_string());
            }
        }
        if !missing.is_empty() {
            self.backend.emit(SyncEvent::AttachmentsMissing(missing));
        }

        Ok(imported)
    }

    /// Merge server contexts with local data. Returns whether anything was written locally.
    fn merge_contexts(&self, server: &[Value], local: &[Context]) -> Result<bool, UiError> {
        let by_id: HashMap<&str, &Context> = local.iter().map(|c| (c.id.as_str(), c)).collect();
        let mut to_save = Vec::new();

        for record in server {
            let id: String = parse(record["id"].clone())?;
            let mine = by_id.get(id.as_str()).copied();
            let seconds = server_seconds(record, "lastUsed");
            if mine.is_some_and(|mine| seconds <= context_seconds(mine)) {
                continue;
            }
            to_save.push(Context {
                name: parse(record["name"].clone())?,
                // Fall back to the local value: an older server record that predates
                // description syncing must not blank out what this device already has.
                description: record["description"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| mine.and_then(|mine| mine.description.clone())),
                rules: parse::<Vec<ContextRule>>(record["rules"].clone())?,
                last_used: text(record, "lastUsed").map(str::to_string),
                updated_at: Some(seconds),
                deleted: is_deleted(record),
                id,
            });
        }

        if to_save.is_empty() {
            return Ok(false);
        }
        self.backend.import_contexts(to_save)?;
        Ok(true)
    }

    /// Push any attachment whose bytes are not in the cloud yet.
    ///
    /// The upload is idempotent: it returns immediately for attachments already there, and
    /// for metadata-only rows whose file has not been downloaded yet.
    async fn upload_pending(&self, stashes: &[StashItem]) -> Uploads {
        // Only attachments this device holds bytes for, belonging to stashes that still
        // exist. A deleted stash's files are still on disk, so nothing ever marks them done
        // and each cycle re-sent megabytes for records the user had thrown away.
        let attachments = stashes
            .iter()
            .filter(|s| !s.deleted)
            .flat_map(|s| &s.attachments)
            .filter(|a| !a.file_path.trim().is_empty());

        let mut uploads = Uploads::default();
        let mut failures: Vec<(&Attachment, String, Instant)> = Vec::new();
        let begun = Instant::now();
        let deadline = begun + ATTACHMENT_PHASE_BUDGET;
        let mut attempted = 0;
        let mut deferred = 0;

        for attachment in attachments {
            // Back off after a failure instead of re-sending the whole file on every sync. A
            // permanently broken attachment would otherwise burn its full size in bandwidth
            // on every cycle, indefinitely.
            let retry_after = self.state().upload_retry_after.get(&attachment.id).copied();
            if retry_after.is_some_and(|at| begun < at) {
                continue;
            }
            if attempted >= MAX_UPLOADS_PER_CYCLE || Instant::now() >= deadline {
                deferred += 1;
                continue;
            }

            match self.backend.upload_attachment(attachment.id.clone()).await {
                Ok(sent) => {
                    // Only a real transfer counts against the budget. Charging the no-ops to
                    // it made this loop immortal: anyone with more attachments than the
                    // budget deferred the same remainder every cycle and re-triggered a sync
                    // 2 s later, forever.
                    if sent {
                        uploads.sent = true;
                        attempted += 1;
                    }
                    let mut state = self.state();
                    state.upload_failures.remove(&attachment.id);
                    state.upload_retry_after.remove(&attachment.id);
                }
                Err(e) => {
                    // A failed transfer cost the same bandwidth as a successful one.
                    attempted += 1;
                    log::warn!("[CloudSync] Upload failed for {}: {}", attachment.id, e);
                    let mut state = self.state();
                    let attempts = state
                        .upload_failures
                        .entry(attachment.id.clone())
                        .and_modify(|n| *n += 1)
                        .or_insert(1);
                    let delay = upload_retry_delay(*attempts);
                    let retry_at = Instant::now() + delay;
                    state
                        .upload_retry_after
                        .insert(attachment.id.clone(), retry_at);
                    failures.push((attachment, e.message, retry_at));
                }
            }
        }

        if deferred > 0 {
            log::info!(
                "[CloudSync] {} attachment(s) left for the next cycle",
                deferred
            );
            // More work is waiting and nothing will announce it, so come back for it.
            self.trigger();
        }

        if let Some((first, message, retry_at)) = failures.first() {
            log::error!(
                "[CloudSync] {} attachment upload(s) failed. First error: {}",
                failures.len(),
                message
            );
            // Rounded up and floored at one minute: "in 0 min" reads as though nothing is
            // scheduled, which is the impression this is here to correct.
            let left = retry_at.saturating_duration_since(Instant::now());
            uploads.failure = Some((
                message.clone(),
                StatusDetail {
                    key: if failures.len() > 1 {
                        "settings.cloudSync.auth.attachmentUploadFailedMany"
                    } else {
                        "settings.cloudSync.auth.attachmentUploadFailed"
                    },
                    values: DetailValues {
                        file_name: first.file_name.clone(),
                        count: failures.len() - 1,
                        minutes: (left.as_millis() as u64).div_ceil(60_000).max(1),
                    },
                },
            ));
        }
        uploads
    }
}

fn upload_retry_delay(attempts: u32) -> Duration {
    UPLOAD_RETRY_BASE
        .saturating_mul(2u32.saturating_pow(attempts.saturating_sub(1)))
        .min(UPLOAD_RETRY_MAX)
}

/// Does this message mean the session has expired or was refused?
fn is_auth_error(message: &str) -> bool {
    message.contains("Authentication expired") || message.contains("401")
}

fn is_set(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

/// An empty string is as good as nothing to the server.
fn or_null(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

fn stash_payload(stash: &StashItem, removed: &HashMap<String, Vec<String>>) -> Value {
    let present = stash.attachments.iter().map(|a| {
        json!({
            "id": a.id,
            "fileName": a.file_name,
            "fileSize": a.file_size,
            "mimeType": or_null(&a.mime_type),
            "syntax": or_null(&a.syntax),
        })
    });
    // Named, not just left out: a push that merely does not list an attachment may come from
    // a device that has not heard of it.
    let gone = removed
        .get(&stash.id)
        .into_iter()
        .flatten()
        .map(|id| json!({ "id": id, "deleted": true }));
    json!({
        "id": stash.id,
        // Never empty: every stash belongs to a context, and the cloud files a missing one
        // under the default context just as the database here does.
        "contextId": or_null(&Some(stash.context_id.clone())).unwrap_or(DEFAULT_CONTEXT_ID),
        "content": stash.content,
        "enhancedContent": or_null(&stash.enhanced_content),
        "completed": stash.completed,
        "completedAt": or_null(&stash.completed_at),
        "createdAt": stash.created_at,
        "updatedAt": iso_from_seconds(stash_seconds(stash)),
        "deleted": stash.deleted,
        "attachments": present.chain(gone).collect::<Vec<_>>(),
    })
}

fn context_payload(context: &Context) -> Value {
    let updated_at = match context_seconds(context) {
        0 => crate::time::now_iso(),
        seconds => iso_from_seconds(seconds),
    };
    json!({
        "id": context.id,
        "name": context.name,
        // Without this the server has no description to return, and every pull overwrote the
        // local one with nothing.
        "description": or_null(&context.description),
        "rules": context.rules,
        "lastUsed": or_null(&context.last_used),
        "updatedAt": updated_at,
        "deleted": context.deleted,
    })
}

/// A non-empty string field of a server record.
fn text<'a>(record: &'a Value, field: &str) -> Option<&'a str> {
    record[field].as_str().filter(|v| !v.is_empty())
}

/// Read part of a server response, or say what was wrong with it.
fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, UiError> {
    serde_json::from_value(value).map_err(|e| format!("Unreadable sync response: {}", e).into())
}

fn synced_records(response: &Value) -> Result<&Vec<Value>, UiError> {
    response["synced"]
        .as_array()
        .ok_or_else(|| "Unreadable sync response: no records".into())
}

fn is_deleted(record: &Value) -> bool {
    text(record, "deletedAt").is_some() || record["deleted"].as_bool().unwrap_or(false)
}

fn attachment_ids(record: &Value) -> impl Iterator<Item = &str> {
    record["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["id"].as_str())
}

/// A stash from the server, as the local database keeps it.
fn server_stash(record: &Value) -> Result<StashItem, UiError> {
    let mut record = record.clone();
    record["updatedAt"] = json!(server_seconds(&record, "createdAt"));
    record["deleted"] = json!(is_deleted(&record));
    parse(record)
}

/// Does the server know about attachments this device does not have?
///
/// Deliberately one-directional. The server withholds attachments whose bytes are not
/// confirmed in storage yet, so a freshly added local attachment is legitimately absent from
/// its copy of the same stash. Treating "the server has fewer" as a change worth importing
/// destroys attachments the user just added, before they are ever uploaded. Attachments
/// only ever arrive through a merge; removal happens solely by explicit user action.
fn has_unknown_attachments(record: &Value, mine: &StashItem) -> bool {
    attachment_ids(record).any(|id| !mine.attachments.iter().any(|a| a.id == id))
}

/// Union of the server's and the local attachments, keyed by id.
///
/// The local entry wins because it carries `file_path`, which the server has no concept of.
/// Taking the server's would blank the path and strand the file the device already holds.
fn merge_attachments(mine: &[Attachment], server: Vec<Attachment>) -> Vec<Attachment> {
    let mut merged = server;
    for attachment in mine {
        match merged.iter_mut().find(|a| a.id == attachment.id) {
            Some(entry) => *entry = attachment.clone(),
            None => merged.push(attachment.clone()),
        }
    }
    merged
}

/// The ids that were sent and not refused. Refusals are logged: they are silent data loss
/// otherwise. A refused record keeps its pending flag - it is still unsynced.
fn accepted_ids<'a>(
    kind: &str,
    sent: impl Iterator<Item = &'a String>,
    response: &Value,
) -> Vec<String> {
    let refused: Vec<&Value> = response["rejected"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    for record in &refused {
        log::warn!(
            "[CloudSync] Server rejected one of the {}: {}: {}",
            kind,
            record["id"].as_str().unwrap_or("?"),
            record["reason"].as_str().unwrap_or("no reason given")
        );
    }
    sent.filter(|id| !refused.iter().any(|r| r["id"].as_str() == Some(id)))
        .cloned()
        .collect()
}

/// What to tell the user when the server did not take everything it was sent: the code to look
/// the text up by, and the text in English.
fn refusal<'a>(responses: impl Iterator<Item = &'a Value>) -> Option<(&'static str, &'static str)> {
    let reasons: Vec<&str> = responses
        .filter_map(|response| response["rejected"].as_array())
        .flatten()
        .map(|record| record["reason"].as_str().unwrap_or_default())
        .collect();
    if reasons.is_empty() {
        return None;
    }
    // Worded in `cloud/src/routes/sync.rs`.
    if reasons
        .iter()
        .any(|reason| reason.starts_with("write down the recovery code"))
    {
        return Some((
            "cloud.recovery_unconfirmed",
            "Nothing is synced until you confirm your recovery code in the settings",
        ));
    }
    Some((
        "cloud.changes_refused",
        "The server did not accept some of your changes",
    ))
}

/// Whole Unix seconds of a timestamp string; the local column stores no more than that.
fn seconds_of(raw: &str) -> Option<u64> {
    let millis = crate::time::parse(raw)?.epoch_milliseconds();
    Some(u64::try_from(millis.div_euclid(1000)).unwrap_or(0))
}

/// When a server record was last changed. `fallback` names the field to use without one.
fn server_seconds(record: &Value, fallback: &str) -> u64 {
    record["updatedAt"]
        .as_u64()
        .or_else(|| text(record, "updatedAt").and_then(seconds_of))
        .or_else(|| text(record, fallback).and_then(seconds_of))
        .unwrap_or(0)
}

fn stash_seconds(stash: &StashItem) -> u64 {
    stash
        .updated_at
        .or_else(|| seconds_of(&stash.created_at))
        .unwrap_or(0)
}

fn context_seconds(context: &Context) -> u64 {
    context
        .updated_at
        .or_else(|| context.last_used.as_deref().and_then(seconds_of))
        .unwrap_or(0)
}

fn iso_from_seconds(seconds: u64) -> String {
    crate::time::from_ts(seconds)
}

#[cfg(test)]
#[path = "sync_engine_tests.rs"]
mod tests;
