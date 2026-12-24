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

/// How much text goes into one request.
///
/// The server refuses a request that is too large, and one that was refused used to be sent
/// again as it was with every sync. A single record may still be larger than this.
const PACKET_BYTES: usize = 1024 * 1024;

/// First delay before a failed sync is tried again; doubles with each failure, up to the
/// interval of the regular poll.
const SYNC_RETRY_BASE: Duration = Duration::from_secs(30);

/// First retry delay after a failed attachment upload; doubles with each failure.
const UPLOAD_RETRY_BASE: Duration = Duration::from_secs(60);

/// Ceiling on the upload retry delay.
const UPLOAD_RETRY_MAX: Duration = Duration::from_secs(30 * 60);

/// How long nothing is uploaded after the server said that the account is full. Every attempt
/// reads and encrypts a whole file first, and somebody has to make room before one succeeds.
const STORAGE_FULL_PAUSE: Duration = Duration::from_secs(5 * 60);

/// How far ahead of the server's clock an ordering may be. In step with
/// `not_in_the_future` in `cloud/src/routes/sync.rs`.
const MAX_CLOCK_SKEW_SECONDS: u64 = 5 * 60;

/// Subscription tiers entitled to cloud sync on their own.
///
/// Deliberately excludes 'enterprise': that tier only names who an enterprise subscription
/// is billed to, not who has consumed a seat. An owner who has not accepted a seat -
/// including one of their own - has no entitlement either, same as any teammate; it is
/// `enterprise_owner_id` that grants it. Matches `has_cloud_storage` in `cloud/src/quota.rs`
/// and the check in the website's `AccountDashboard.svelte` - all three move together.
const SYNC_ENTITLED_TIERS: [&str; 1] = ["pro"];

/// What a server decides that does not say so itself. Only the account's own pause is known
/// here, not one of the team it belongs to.
fn is_entitled(config: &CloudConfig) -> bool {
    let tier = config.subscription_tier.as_deref();
    let is_paused = config.subscription_status.as_deref() == Some("paused");
    let has_own_plan = tier.is_some_and(|tier| SYNC_ENTITLED_TIERS.contains(&tier));
    config.enterprise_owner_id.is_some() || (has_own_plan && !is_paused)
}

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

    /// Flag everything as changed, for an account that has none of it.
    fn queue_everything(&self) -> Result<(), UiError>;
    /// Delete attachments that were removed on another device, with their files. Returns how
    /// many there were.
    fn drop_attachments(&self, ids: &[String]) -> Result<usize, UiError>;
    /// Have attachments uploaded again.
    fn forget_uploads(&self, ids: &[String]) -> Result<(), UiError>;
    /// Remove records that no longer exist in the cloud, except what still waits to be sent.
    /// Returns how many stashes went.
    fn delete_vanished(&self, stashes: &[String], contexts: &[String]) -> Result<usize, UiError>;
    /// Whether records that did not open may do so now, because there is another key.
    fn may_open_more(&self) -> bool;
    /// Remember which records did not open and which did, and return how many of the account's
    /// do not. `everything` says that these are all it has.
    fn note_records(&self, unreadable: &[String], readable: &[String], everything: bool) -> usize;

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
    /// `latest` is the latest time an ordering may carry. A device whose clock is ahead has
    /// stamped its own later than that, and would go on refusing every other device's.
    fn mark_positions_synced(&self, ids: &[String], latest: u64) -> Result<(), UiError>;
    /// Write records from the server, keeping the server's timestamps, and remove the files of
    /// the ones that are deleted now.
    fn import_stashes(&self, stashes: Vec<StashItem>) -> Result<(), UiError>;
    fn import_contexts(&self, contexts: Vec<Context>) -> Result<(), UiError>;
    /// Returns how many rows moved. For `latest` see
    /// [`mark_positions_synced`](Self::mark_positions_synced).
    fn import_positions(
        &self,
        positions: Vec<StashPosition>,
        latest: u64,
    ) -> Result<usize, UiError>;

    fn push_stashes(&self, payload: Value) -> impl Future<Output = Result<Value, UiError>> + Send;
    fn push_contexts(&self, payload: Value) -> impl Future<Output = Result<Value, UiError>> + Send;
    /// Returns true only when bytes were actually sent.
    fn upload_attachment(&self, id: String) -> impl Future<Output = Result<bool, UiError>> + Send;
    /// Re-encrypt a few attachments uploaded before encryption was switched on. Returns whether
    /// there are more it can do.
    fn convert_attachments(&self) -> impl Future<Output = Result<bool, UiError>> + Send;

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
    /// Earliest time anything may be uploaded again after the account was full.
    storage_full_until: Option<Instant>,
    /// What the last uploads failed with, until they succeed or their files are gone.
    upload_problem: Option<UploadProblem>,
    /// The next attempt at the uploads that failed.
    upload_retry: Option<JoinHandle<()>>,
    /// Whether files are being transferred, and whether to look for more afterwards.
    transferring: bool,
    transfer_again: bool,
    /// The account that was last synced, and the stashes it has: the ones files can go to.
    synced: Option<(Option<String>, HashSet<String>)>,
    /// The account everything was queued for, until a sync with it has succeeded.
    queued_for: Option<Option<String>>,
    /// Syncs that failed in a row, and the next attempt.
    failures: u32,
    retry: Option<JoinHandle<()>>,
}

pub struct SyncEngine<B: SyncBackend> {
    backend: B,
    runtime: Handle,
    me: Weak<Self>,
    syncing: AtomicBool,
    state: Mutex<EngineState>,
}

/// Why files are not in the cloud yet.
#[derive(Debug, Clone, PartialEq)]
struct UploadProblem {
    code: String,
    message: String,
    /// Names the file and when it is tried again. Without one there is nothing to wait for,
    /// and the translation of `code` says what to do.
    detail: Option<StatusDetail>,
}

/// Clears the "a sync is running" flag however the sync ends, a panic included. Left set, it
/// refuses every later sync until the app restarts.
struct SyncingGuard<'a>(&'a AtomicBool);

impl Drop for SyncingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Since when a sync asks for changes.
enum Since {
    Cursor(String),
    /// This device has never synced with the account, or the account has lost everything. Goes
    /// with sending everything.
    Never,
    /// Everything once more, because some of it did not open the first time.
    Reread,
}

enum Exchange {
    /// Whether the sync went through.
    Finished(bool),
    /// The cloud data was erased since the last sync, so there is nothing to merge with.
    Erased,
}

/// What the database held when the sync began.
struct Local {
    stashes: Vec<StashItem>,
    contexts: Vec<Context>,
    /// Attachments taken out here that the server has not heard of, by stash.
    removed: HashMap<String, Vec<String>>,
}

/// What came of a sync.
#[derive(Default)]
struct Outcome {
    /// Whether the server gave us something to write, so the interface can skip its full
    /// reload when it did not.
    applied: bool,
    stashes: Side,
    contexts: Side,
    /// Why the server refused what it refused.
    refused: Vec<String>,
    unreadable: Vec<String>,
    readable: Vec<String>,
    /// Attachments that do not exist any more.
    gone: HashSet<String>,
}

#[derive(Default)]
struct Side {
    received: usize,
    /// Every id the account has, when what is missing from it is to be removed here.
    all: Option<HashSet<String>>,
}

impl Outcome {
    /// Take down how the server answered to one packet. Returns what it accepted.
    fn note(
        &mut self,
        kind: &str,
        sent: &[String],
        response: &Value,
        synced: &[Value],
    ) -> Vec<String> {
        let refused = response["rejected"].as_array().into_iter().flatten();
        self.refused
            .extend(refused.map(|r| r["reason"].as_str().unwrap_or_default().to_string()));
        self.unreadable.extend(record_ids(&response["unreadable"]));
        self.readable
            .extend(synced.iter().filter_map(|r| Some(r["id"].as_str()?.into())));
        accepted_ids(kind, sent.iter(), response)
    }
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
                storage_full_until: None,
                upload_problem: None,
                upload_retry: None,
                transferring: false,
                transfer_again: false,
                synced: None,
                queued_for: None,
                failures: 0,
                retry: None,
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
            let waiting = [
                state.remote.take(),
                state.retry.take(),
                state.upload_retry.take(),
            ];
            for task in waiting.into_iter().flatten() {
                task.abort();
            }
        }
        self.backend.disconnect();
    }

    /// The config, if this account is set up and allowed to sync.
    fn entitled_config(&self) -> Option<CloudConfig> {
        self.backend.config().filter(|config| {
            config.enabled
                && config
                    .has_cloud_storage
                    .unwrap_or_else(|| is_entitled(config))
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
            Ok(completed) => {
                self.state().failures = 0;
                completed
            }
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
                if status == SyncStatus::Error {
                    self.retry_later();
                }
                false
            }
        }
    }

    /// Try a failed sync again before the next regular one.
    ///
    /// Most failures are over in a moment - the network was away, the service was being
    /// updated - and what changed on other devices meanwhile was announced to nobody.
    fn retry_later(&self) {
        let mut state = self.state();
        let delay = SYNC_RETRY_BASE.saturating_mul(2u32.saturating_pow(state.failures));
        state.failures = state.failures.saturating_add(1);
        if delay >= FALLBACK_SYNC_INTERVAL || state.periodic.is_none() {
            return;
        }
        let me = self.me.clone();
        let task = self.runtime.spawn(async move {
            sleep(delay).await;
            if let Some(engine) = me.upgrade() {
                engine.sync_or_wait();
            }
        });
        if let Some(previous) = state.retry.replace(task) {
            previous.abort();
        }
    }

    async fn run(&self, config: &CloudConfig) -> Result<bool, UiError> {
        let since = match config.last_sync_at.clone().filter(|c| !c.is_empty()) {
            None => Since::Never,
            Some(_) if self.backend.may_open_more() => Since::Reread,
            Some(cursor) => Since::Cursor(cursor),
        };
        match self.exchange(config, since).await? {
            Exchange::Finished(completed) => Ok(completed),
            Exchange::Erased => {
                log::info!("[CloudSync] The cloud data was erased, sending everything again");
                self.state().queued_for = None;
                let again = self.exchange(config, Since::Never).await?;
                Ok(matches!(again, Exchange::Finished(true)))
            }
        }
    }

    async fn exchange(&self, config: &CloudConfig, since: Since) -> Result<Exchange, UiError> {
        let device = self.resolve_device(None).await;

        // An account that has none of this yet gets all of it. Queued rather than sent on the
        // side, so that what did not make it is still queued afterwards - and only once, or an
        // attempt that broke off would start over instead of going on.
        if matches!(since, Since::Never) {
            let user = Some(config.user_id.clone());
            if self.state().queued_for != user {
                self.backend.queue_everything()?;
                self.state().queued_for = user;
            }
        }

        // Claiming marks records in flight, so an edit made while the request is running
        // stays queued instead of being acknowledged away. Done before anything is loaded,
        // so whatever is acknowledged later was in what was sent.
        let changed_stashes = self.backend.claim_stashes()?;
        let changed_contexts = self.backend.claim_contexts()?;

        // An error here ends the sync. Carrying on with an empty list would make every
        // record from the server look new, and write it over local edits that are newer.
        let local = Local {
            stashes: self.backend.load_stashes()?,
            contexts: self.backend.load_contexts()?,
            // Read after the stashes were claimed: a removal queues its stash again, so one
            // made since then goes out with the next push at the latest.
            removed: self.backend.removed_attachments()?,
        };

        // Orderings are claimed separately from the records: a reorder must not drag the
        // record's content along, or it can overwrite an edit made elsewhere.
        let positions = self.backend.claim_positions()?;

        let mut outcome = Outcome::default();

        // Contexts first, then stashes, then attachments: the server has foreign keys.
        let contexts = changed_contexts.iter().map(context_payload).collect();
        let mut cursor = String::new();
        for (packet, last) in packets(contexts) {
            let sent = ids_of(&packet);
            let payload = request(&device, &since, "contexts", packet, last);
            let result = self.backend.push_contexts(payload).await;
            // Stop here if the server would not have us, so the auth error stands and the user
            // gets a "log in again" prompt that stays put instead of blinking past behind a
            // success. It also keeps a bad token from failing every attachment in turn and
            // putting each one into a retry backoff it did not earn.
            let Some(response) = self.accepted("Context", result)? else {
                return Ok(Exchange::Finished(false));
            };
            if response["fullResync"] == "erased" {
                return Ok(Exchange::Erased);
            }
            self.take_contexts(&response, &sent, &local, &mut outcome)?;
            if last {
                self.remove_vanished_later(&response, &mut outcome.contexts);
                // The earlier of the two: what changes between the requests is in neither
                // answer, and a cursor taken from the second one would skip it for good.
                cursor = server_time(&response);
            }
        }

        let stashes = changed_stashes.iter();
        let stashes = stashes.map(|s| stash_payload(s, &local.removed)).collect();
        for (packet, last) in packets(stashes) {
            let sent = ids_of(&packet);
            let mut payload = request(&device, &since, "stashes", packet, last);
            if last {
                payload["positions"] = json!(positions);
            }
            let result = self.backend.push_stashes(payload).await;
            let Some(response) = self.accepted("Stash", result)? else {
                return Ok(Exchange::Finished(false));
            };
            if response["fullResync"] == "erased" {
                return Ok(Exchange::Erased);
            }
            self.take_stashes(&response, &sent, &local, &mut outcome)?;
            if last {
                self.remove_vanished_later(&response, &mut outcome.stashes);
                self.take_positions(&response, &positions, &mut outcome)?;
                if matches!(since, Since::Never) {
                    self.upload_what_is_not_there(&response, &local.stashes, &outcome)?;
                }
            }
        }
        self.remove_vanished(&local, &mut outcome)?;

        self.backend
            .save_cursor(config.user_id.clone(), cursor)
            .await;
        self.state().queued_for = None;

        let everything = !matches!(since, Since::Cursor(_))
            || (outcome.stashes.all.is_some() && outcome.contexts.all.is_some());
        let still_unreadable =
            self.backend
                .note_records(&outcome.unreadable, &outcome.readable, everything);

        let stashes = local.stashes.into_iter().map(|s| s.id).collect();
        {
            let mut state = self.state();
            let before = state.synced.replace((config.user_id.clone(), stashes));
            if before.is_some_and(|(user, _)| user != config.user_id) {
                // Said about the files of another account.
                state.upload_problem = None;
                state.storage_full_until = None;
                state.upload_failures.clear();
                state.upload_retry_after.clear();
            }
        }
        self.report_outcome(&outcome, still_unreadable);
        self.start_transfers();
        Ok(Exchange::Finished(true))
    }

    fn report_outcome(&self, outcome: &Outcome, still_unreadable: usize) {
        let summary = format!(
            "Synced {} stashes, {} contexts",
            outcome.stashes.received, outcome.contexts.received
        );
        log::info!("[CloudSync] {}", summary);
        let applied = outcome.applied;
        let counted = |key, count| {
            Some(StatusDetail {
                key,
                values: DetailValues {
                    file_name: String::new(),
                    count,
                    minutes: 0,
                },
            })
        };
        let unreadable = |count| counted("settings.cloudSync.auth.recordsUnreadable", count);

        if let Some((code, message)) = refusal(&outcome.refused) {
            // What the server would not take is on no other device, whatever else went well.
            let detail = (code == CHANGES_REFUSED)
                .then(|| {
                    counted(
                        "settings.cloudSync.auth.changesRefused",
                        outcome.refused.len(),
                    )
                })
                .flatten();
            self.set_status(SyncStatus::Error, Some(message), code, applied, detail);
        } else if !outcome.unreadable.is_empty() {
            self.set_status(
                SyncStatus::Error,
                Some("Some records from the cloud could not be decrypted"),
                "",
                applied,
                unreadable(still_unreadable),
            );
        } else if self.report_upload_problem(applied) {
            // Stashes syncing while attachments silently fail is not a success. What was
            // pulled *down* is still reported: omitting it left new stashes invisible until
            // something else happened to reload the queue.
        } else {
            let detail = (still_unreadable > 0)
                .then(|| unreadable(still_unreadable))
                .flatten();
            self.set_status(SyncStatus::Success, Some(&summary), "", applied, detail);
        }
    }

    /// The response, or `None` when the server refused the credentials, which is reported here.
    /// Any other failure ends the sync.
    fn accepted(
        &self,
        kind: &str,
        result: Result<Value, UiError>,
    ) -> Result<Option<Value>, UiError> {
        match result {
            Ok(response) => Ok(Some(response)),
            Err(e) if is_auth_error(&e.message) => {
                log::warn!("[CloudSync] {} sync rejected the credentials: {}", kind, e);
                self.report(SyncStatus::AuthError, Some(AUTH_EXPIRED));
                Ok(None)
            }
            // A coded error keeps its code, and its sentence as it is: the interface has a
            // translation for it, and `sync` acts on one of them.
            Err(e) if !e.code.is_empty() => Err(e),
            Err(e) => Err(format!("{} sync failed: {}", kind, e).into()),
        }
    }

    /// Take in the answer to one packet of contexts.
    ///
    /// Acknowledged first and written second. Where both sides hold a version of the same
    /// second, the server's is the one all devices end up with, and it is only written over a
    /// row that has nothing left to send.
    fn take_contexts(
        &self,
        response: &Value,
        sent: &[String],
        local: &Local,
        outcome: &mut Outcome,
    ) -> Result<(), UiError> {
        let synced = synced_records(response)?;
        let accepted = outcome.note("contexts", sent, response, synced);
        if !accepted.is_empty() {
            if let Err(e) = self.backend.mark_contexts_synced(&accepted) {
                // Leaving the flags set only costs a redundant push next cycle.
                log::warn!("[CloudSync] Could not clear pending contexts: {}", e);
            }
        }
        outcome.contexts.received += synced.len();
        outcome.applied |= self.merge_contexts(synced, &local.contexts)?;
        Ok(())
    }

    /// Take in the answer to one packet of stashes. See [`take_contexts`](Self::take_contexts).
    fn take_stashes(
        &self,
        response: &Value,
        sent: &[String],
        local: &Local,
        outcome: &mut Outcome,
    ) -> Result<(), UiError> {
        let synced = synced_records(response)?;
        let accepted = outcome.note("stashes", sent, response, synced);
        if !accepted.is_empty() {
            if let Err(e) = self.backend.mark_stashes_synced(&accepted) {
                log::warn!("[CloudSync] Could not clear pending stashes: {}", e);
            }
            let told: Vec<String> = accepted
                .iter()
                .filter_map(|id| local.removed.get(id))
                .flatten()
                .cloned()
                .collect();
            if let Err(e) = self.backend.forget_removed_attachments(&told) {
                log::warn!("[CloudSync] Could not clear removed attachments: {}", e);
            }
        }
        outcome.stashes.received += synced.len();

        // Before the merge, which keeps every attachment this device has, and before the
        // uploads, which would offer the file again.
        let removed = removed_elsewhere(synced, &local.stashes);
        if !removed.is_empty() {
            outcome.applied |= self.backend.drop_attachments(&removed)? > 0;
            outcome.gone.extend(removed);
        }
        outcome.applied |= self.merge_stashes(synced, &local.stashes, &outcome.gone)?;
        Ok(())
    }

    fn take_positions(
        &self,
        response: &Value,
        pushed: &[StashPosition],
        outcome: &mut Outcome,
    ) -> Result<(), UiError> {
        // Orderings the server accepted are cleared by id. Only rows still in flight are
        // cleared, so a reorder made during the push stays queued.
        let sent: Vec<String> = pushed.iter().map(|p| p.id.clone()).collect();
        // Like the server, which stores none that is later. A server that does not say what
        // time it is does not limit anything.
        let latest = text(response, "serverTime")
            .and_then(seconds_of)
            .map_or(i64::MAX as u64, |now| now + MAX_CLOCK_SKEW_SECONDS);
        if !sent.is_empty() {
            self.backend.mark_positions_synced(&sent, latest)?;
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
            outcome.applied |= self.backend.import_positions(incoming, latest)? > 0;
        }
        Ok(())
    }

    /// Have the files uploaded that this account does not hold.
    ///
    /// Each attachment remembers that it was uploaded, but not to which account. After linking
    /// another one, or after the cloud data was erased, none of the files ever went there.
    fn upload_what_is_not_there(
        &self,
        response: &Value,
        local: &[StashItem],
        outcome: &Outcome,
    ) -> Result<(), UiError> {
        let by_id: HashMap<&str, &StashItem> = local.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut absent = Vec::new();
        for record in synced_records(response)?.iter().filter(|r| !is_deleted(r)) {
            let Some(mine) = record["id"].as_str().and_then(|id| by_id.get(id)) else {
                continue;
            };
            let there: HashSet<&str> = attachment_ids(record).collect();
            absent.extend(
                mine.attachments
                    .iter()
                    .filter(|a| !a.file_path.trim().is_empty())
                    .filter(|a| !there.contains(a.id.as_str()) && !outcome.gone.contains(&a.id))
                    .map(|a| a.id.clone()),
            );
        }
        if absent.is_empty() {
            return Ok(());
        }
        self.backend.forget_uploads(&absent)
    }

    /// Note what the account still has, if the answer says that deletions may be missing from
    /// it. This device had not synced for longer than the server remembers them.
    fn remove_vanished_later(&self, response: &Value, side: &mut Side) {
        if response["fullResync"] == "expired" {
            side.all = Some(HashSet::new());
        }
        if let Some(all) = &mut side.all {
            all.extend(record_ids(&response["synced"]));
            // It is there, it just does not open.
            all.extend(record_ids(&response["unreadable"]));
        }
    }

    /// Remove what was deleted on another device while this one was away for that long. Kept,
    /// it stayed here for good, and came back everywhere with the next edit made to it.
    fn remove_vanished(&self, local: &Local, outcome: &mut Outcome) -> Result<(), UiError> {
        let missing = |all: &Option<HashSet<String>>, id: &String, deleted: bool| {
            !deleted && all.as_ref().is_some_and(|all| !all.contains(id))
        };
        let stashes = local.stashes.iter();
        let stashes: Vec<String> = stashes
            .filter(|s| missing(&outcome.stashes.all, &s.id, s.deleted))
            .map(|s| s.id.clone())
            .collect();
        let contexts = local.contexts.iter();
        let contexts: Vec<String> = contexts
            .filter(|c| missing(&outcome.contexts.all, &c.id, c.deleted))
            .map(|c| c.id.clone())
            .collect();
        if stashes.is_empty() && contexts.is_empty() {
            return Ok(());
        }
        let count = self.backend.delete_vanished(&stashes, &contexts)?;
        log::info!(
            "[CloudSync] Removed {} stash(es) that were deleted elsewhere",
            count
        );
        outcome.applied = true;
        for stash in local.stashes.iter().filter(|s| stashes.contains(&s.id)) {
            let files = stash.attachments.iter().map(|a| a.id.clone());
            outcome.gone.extend(files);
        }
        Ok(())
    }

    /// Merge server stashes with local data. Returns whether anything was written locally.
    /// `gone` are attachments that are not to be kept.
    fn merge_stashes(
        &self,
        server: &[Value],
        local: &[StashItem],
        gone: &HashSet<String>,
    ) -> Result<bool, UiError> {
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
                Some(mine) => {
                    let mut stash = server_stash(record)?;
                    let (theirs, ours) = (stash_seconds(&stash), stash_seconds(mine));
                    if theirs > ours
                        || (theirs == ours && !same_stash(&stash, mine))
                        || has_unknown_attachments(record, mine)
                    {
                        stash.attachments = merge_attachments(&mine.attachments, stash.attachments);
                        stash.attachments.retain(|a| !gone.contains(&a.id));
                        to_save.push(stash);
                    }
                }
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
                let is_wanted = !stash.deleted && !gone.contains(&attachment.id);
                if seen.insert(attachment.id.as_str()) && is_blank && is_wanted {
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
            let theirs = Context {
                name: parse(record["name"].clone())?,
                // A server from before descriptions were synced does not send the field, and
                // that must not blank out what this device has. One that sends `null` says
                // that there is none: taken for the same, a description that was removed
                // came back with the next edit made here.
                description: match record.get("description") {
                    None => mine.and_then(|mine| mine.description.clone()),
                    Some(theirs) => theirs.as_str().map(str::to_string),
                },
                rules: parse::<Vec<ContextRule>>(record["rules"].clone())?,
                last_used: text(record, "lastUsed").map(str::to_string),
                updated_at: Some(seconds),
                deleted: is_deleted(record),
                id,
            };
            let is_news = mine.map_or(true, |mine| match seconds.cmp(&context_seconds(mine)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Equal => !same_context(&theirs, mine),
                std::cmp::Ordering::Less => false,
            });
            if is_news {
                to_save.push(theirs);
            }
        }

        if to_save.is_empty() {
            return Ok(false);
        }
        self.backend.import_contexts(to_save)?;
        Ok(true)
    }

    /// Send the files that are not in the cloud yet, and re-encrypt older ones.
    ///
    /// Beside the syncing and not within it: a large file on a slow line takes most of an hour,
    /// and for that long no text went out or came in either. One at a time all the same; a
    /// sync that ends while files are on their way has them looked for once more.
    fn start_transfers(&self) {
        {
            let mut state = self.state();
            if state.transferring {
                state.transfer_again = true;
                return;
            }
            state.transferring = true;
        }
        let Some(me) = self.me.upgrade() else { return };
        self.runtime.spawn(async move {
            loop {
                // In a task of its own, or a panic in there would end uploading for good.
                let engine = me.clone();
                let round = me.runtime.spawn(async move { engine.transfer().await });
                let more = round.await.unwrap_or_else(|e| {
                    log::error!("[CloudSync] Transferring files failed: {}", e);
                    false
                });
                let mut state = me.state();
                if !std::mem::take(&mut state.transfer_again) && !more {
                    state.transferring = false;
                    return;
                }
            }
        });
    }

    /// One round of transfers. Returns whether to go on with another.
    async fn transfer(&self) -> bool {
        let Some((user, stashes)) = self.state().synced.clone() else {
            return false;
        };
        if let Err(e) = self.upload_pending(&user, &stashes).await {
            log::warn!("[CloudSync] Could not look for files to upload: {}", e);
        }
        if !self.is_linked_to(&user) {
            return false;
        }
        // Nothing depends on it, and the pass simply resumes next time.
        self.backend
            .convert_attachments()
            .await
            .unwrap_or_else(|e| {
                log::warn!("[CloudSync] Could not re-encrypt older attachments: {}", e);
                false
            })
    }

    fn is_linked_to(&self, user: &Option<String>) -> bool {
        self.entitled_config().is_some_and(|c| c.user_id == *user)
    }

    /// Push any attachment whose bytes are not in the cloud yet.
    ///
    /// The upload is idempotent: it returns immediately for attachments already there, and
    /// for metadata-only rows whose file has not been downloaded yet. Other devices hear of a
    /// finished upload from the server.
    ///
    /// `on_server` are the stashes the account has. One that was made since has to get there
    /// itself first.
    async fn upload_pending(
        &self,
        user: &Option<String>,
        on_server: &HashSet<String>,
    ) -> Result<(), UiError> {
        // Read now and not taken over from the sync, which may have deleted some of them. A
        // file uploaded to a stash that is deleted already stayed in the cloud for good.
        let stashes = self.backend.load_stashes()?;
        // Only attachments this device holds bytes for.
        let attachments: Vec<&Attachment> = stashes
            .iter()
            .filter(|s| !s.deleted && on_server.contains(&s.id))
            .flat_map(|s| &s.attachments)
            .filter(|a| !a.file_path.trim().is_empty())
            .collect();

        let mut failures: Vec<(&Attachment, String, Instant)> = Vec::new();
        let mut is_full = {
            let state = self.state();
            let until = state.storage_full_until;
            until.is_some_and(|until| Instant::now() < until)
        };

        for attachment in &attachments {
            if is_full || !self.is_linked_to(user) {
                break;
            }
            // Back off after a failure instead of re-sending the whole file on every sync. A
            // permanently broken attachment would otherwise burn its full size in bandwidth
            // on every cycle, indefinitely.
            let retry_after = self.state().upload_retry_after.get(&attachment.id).copied();
            if retry_after.is_some_and(|at| Instant::now() < at) {
                continue;
            }

            match self.backend.upload_attachment(attachment.id.clone()).await {
                Ok(_) => self.forget_upload_failure(&attachment.id),
                // Taken out on another device while this one was about to send it.
                Err(e) if e.code == "cloud.attachment_removed" => {
                    let id = std::slice::from_ref(&attachment.id);
                    if let Err(e) = self.backend.drop_attachments(id) {
                        log::warn!("[CloudSync] Could not remove an attachment: {}", e);
                    }
                }
                // The next one would be refused just the same.
                Err(e) if e.code == STORAGE_FULL => {
                    log::warn!("[CloudSync] The cloud storage is full");
                    self.forget_upload_failure(&attachment.id);
                    let mut state = self.state();
                    state.storage_full_until = Some(Instant::now() + STORAGE_FULL_PAUSE);
                    state.upload_problem = Some(UploadProblem {
                        code: e.code,
                        message: e.message,
                        detail: None,
                    });
                    is_full = true;
                }
                Err(e) => {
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

        let still_failing = {
            let mut state = self.state();
            // Not for files that are gone.
            let there: HashSet<&String> = attachments.iter().map(|a| &a.id).collect();
            state.upload_failures.retain(|id, _| there.contains(id));
            state.upload_retry_after.retain(|id, _| there.contains(id));
            !state.upload_failures.is_empty()
        };
        if !failures.is_empty() {
            let problem = upload_problem(&failures);
            log::error!(
                "[CloudSync] {} attachment upload(s) failed. First error: {}",
                failures.len(),
                failures[0].1
            );
            self.state().upload_problem = Some(problem);
            self.retry_uploads_later();
        } else if still_failing {
            self.retry_uploads_later();
        } else if !is_full {
            let solved = self.state().upload_problem.take();
            // Unless a sync has something newer to say.
            let shown = self.state().status.clone();
            if solved.is_some_and(|p| shown.message.as_deref() == Some(&p.message)) {
                self.report(SyncStatus::Success, None);
            }
            return Ok(());
        }
        if !self.syncing.load(Ordering::Acquire) {
            self.report_upload_problem(false);
        }
        Ok(())
    }

    /// Come back for the failed uploads when the first of them may be tried again, as the
    /// message about them promises.
    fn retry_uploads_later(&self) {
        let mut state = self.state();
        let Some(at) = state.upload_retry_after.values().min().copied() else {
            return;
        };
        if state.periodic.is_none() {
            return;
        }
        let me = self.me.clone();
        let task = self.runtime.spawn(async move {
            tokio::time::sleep_until(at).await;
            if let Some(engine) = me.upgrade() {
                engine.start_transfers();
            }
        });
        if let Some(previous) = state.upload_retry.replace(task) {
            previous.abort();
        }
    }

    fn forget_upload_failure(&self, id: &str) {
        let mut state = self.state();
        state.upload_failures.remove(id);
        state.upload_retry_after.remove(id);
    }

    /// Tell the interface why files are not in the cloud, if there are any. Whether it did.
    fn report_upload_problem(&self, applied: bool) -> bool {
        let Some(problem) = self.state().upload_problem.clone() else {
            return false;
        };
        self.set_status(
            SyncStatus::Error,
            Some(&problem.message),
            &problem.code,
            applied,
            problem.detail,
        );
        true
    }
}

/// The code of an upload that was refused because the account has no room for it.
const STORAGE_FULL: &str = "cloud.storage_full";

/// Put failed uploads into words. The first one stands for all of them.
fn upload_problem(failures: &[(&Attachment, String, Instant)]) -> UploadProblem {
    let (first, message, retry_at) = &failures[0];
    // Rounded up and floored at one minute: "in 0 min" reads as though nothing is
    // scheduled, which is the impression this is here to correct.
    let left = retry_at.saturating_duration_since(Instant::now());
    UploadProblem {
        code: String::new(),
        message: format!("Attachments could not be uploaded: {}", message),
        detail: Some(StatusDetail {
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
        }),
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
    json!({
        "id": context.id,
        "name": context.name,
        // Without this the server has no description to return, and every pull overwrote the
        // local one with nothing.
        "description": or_null(&context.description),
        "rules": context.rules,
        "lastUsed": or_null(&context.last_used),
        // One without a time was never edited since times are kept, so any other version wins.
        "updatedAt": iso_from_seconds(context_seconds(context).max(1)),
        "deleted": context.deleted,
    })
}

/// One request of a push.
fn request(
    (device_id, device_name): &(String, String),
    since: &Since,
    field: &str,
    records: Vec<Value>,
    last: bool,
) -> Value {
    let cursor = match since {
        Since::Cursor(cursor) => Some(cursor),
        Since::Never | Since::Reread => None,
    };
    let mut payload = json!({
        "deviceId": device_id,
        "deviceName": device_name,
        "lastSyncAt": cursor,
    });
    payload[field] = json!(records);
    if !last {
        // The answer to the last one holds everything there is to know, so the others can do
        // without. A server that does not know this sends it every time.
        payload["more"] = json!(true);
    }
    payload
}

/// Split records into requests of about [`PACKET_BYTES`], each with whether it is the last.
/// There is always one, because asking for changes takes a request as well.
fn packets(records: Vec<Value>) -> Vec<(Vec<Value>, bool)> {
    let mut packets = vec![Vec::new()];
    let mut size = 0;
    for record in records {
        let length = record.to_string().len();
        if size > 0 && size + length > PACKET_BYTES {
            packets.push(Vec::new());
            size = 0;
        }
        size += length;
        if let Some(packet) = packets.last_mut() {
            packet.push(record);
        }
    }
    let count = packets.len();
    let numbered = packets.into_iter().enumerate();
    numbered.map(|(i, p)| (p, i + 1 == count)).collect()
}

fn record_ids(list: &Value) -> impl Iterator<Item = String> + '_ {
    let records = list.as_array().into_iter().flatten();
    records.filter_map(|r| r["id"].as_str().map(str::to_string))
}

fn ids_of(records: &[Value]) -> Vec<String> {
    let ids = records.iter().filter_map(|r| r["id"].as_str());
    ids.map(str::to_string).collect()
}

fn server_time(response: &Value) -> String {
    text(response, "serverTime").map_or_else(crate::time::now_iso, str::to_string)
}

/// Attachments this device has and the server says were taken out of their stash.
fn removed_elsewhere(server: &[Value], local: &[StashItem]) -> Vec<String> {
    let removed: HashSet<&str> = server
        .iter()
        .flat_map(|r| r["removedAttachments"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if removed.is_empty() {
        return Vec::new();
    }
    let mine = local.iter().flat_map(|s| &s.attachments);
    mine.filter(|a| removed.contains(a.id.as_str()))
        .map(|a| a.id.clone())
        .collect()
}

/// Whether two versions of a stash say the same. Neither says anything once it is deleted.
fn same_stash(a: &StashItem, b: &StashItem) -> bool {
    a.deleted == b.deleted
        && (a.deleted
            || (a.content == b.content
                && or_null(&a.enhanced_content) == or_null(&b.enhanced_content)
                && a.completed == b.completed
                && a.context_id == b.context_id))
}

fn same_context(a: &Context, b: &Context) -> bool {
    a.deleted == b.deleted
        && (a.deleted
            || (a.name == b.name
                && or_null(&a.description) == or_null(&b.description)
                && json!(a.rules) == json!(b.rules)))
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

/// The code for changes the server refused, whatever the reason.
const CHANGES_REFUSED: &str = "cloud.changes_refused";

/// What to tell the user when the server did not take everything it was sent: the code to look
/// the text up by, and the text in English.
fn refusal(reasons: &[String]) -> Option<(&'static str, &'static str)> {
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
        CHANGES_REFUSED,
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
