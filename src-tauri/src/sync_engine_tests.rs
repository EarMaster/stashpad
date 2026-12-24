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

//! The sync engine against a database, a server and a clock that are all made up.
//!
//! Most of these came over from the webview's own suite when the engine did, and pin down
//! what it has always done. Time is paused: a test that sleeps for 15 minutes takes none.

use super::*;

type Reply = Result<Value, UiError>;

/// What the pretend outside world holds, and what was asked of it.
struct World {
    config: Option<CloudConfig>,
    /// What refreshing the account finds: a tier and an enterprise owner, or a failure.
    account: Result<(Option<String>, Option<String>), UiError>,
    stashes: Result<Vec<StashItem>, UiError>,
    contexts: Vec<Context>,
    /// Changed locally. `None` means everything, as on a fresh installation.
    changed_stashes: Option<Vec<StashItem>>,
    changed_contexts: Option<Vec<Context>>,
    positions: Vec<StashPosition>,
    /// Attachments taken out of their stash, by stash.
    removed: HashMap<String, Vec<String>>,
    stash_reply: Reply,
    context_reply: Reply,
    upload: Result<bool, UiError>,
    /// The cloud data is gone: any cursor is answered with that.
    erased: bool,
    may_open_more: bool,
    positions_moved: usize,
    /// How long a request takes, and an upload.
    latency: Duration,
    upload_latency: Duration,
    /// How many rounds of re-encrypting there is something to do for.
    convertible: usize,
    /// Whether a sync ends in a panic.
    crash: bool,

    pushed_stashes: Vec<Value>,
    pushed_contexts: Vec<Value>,
    imported_stashes: Vec<Vec<StashItem>>,
    imported_contexts: Vec<Vec<Context>>,
    imported_positions: Vec<Vec<StashPosition>>,
    synced_stashes: Vec<Vec<String>>,
    synced_contexts: Vec<Vec<String>>,
    synced_positions: Vec<Vec<String>>,
    forgotten_removals: Vec<String>,
    uploads: Vec<String>,
    conversions: usize,
    queued: usize,
    dropped: Vec<String>,
    forgotten_uploads: Vec<String>,
    vanished: Vec<(Vec<String>, Vec<String>)>,
    unreadable: HashSet<String>,
    missing: Vec<Vec<String>>,
    statuses: Vec<StatusUpdate>,
    connects: usize,
    disconnects: usize,
    account_reads: usize,
    listener: Option<RemoteListener>,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<World>>);

impl Fake {
    fn at(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

impl SyncBackend for Fake {
    fn config(&self) -> Option<CloudConfig> {
        self.at().config.clone()
    }
    async fn save_cursor(&self, user_id: Option<String>, cursor: String) {
        if let Some(config) = self.at().config.as_mut() {
            config.advance(&user_id, cursor);
        }
    }
    async fn refresh_account(&self) -> Result<(), UiError> {
        let mut world = self.at();
        world.account_reads += 1;
        let (tier, owner) = world.account.clone()?;
        if let Some(config) = world.config.as_mut() {
            config.subscription_tier = tier;
            config.enterprise_owner_id = owner;
        }
        Ok(())
    }
    async fn device_id(&self, migrate_from: Option<String>) -> Result<String, UiError> {
        Ok(migrate_from.unwrap_or_else(|| "device-a".into()))
    }
    async fn device_name(&self) -> String {
        "test-device".into()
    }
    fn queue_everything(&self) -> Result<(), UiError> {
        let mut world = self.at();
        world.queued += 1;
        world.changed_stashes = None;
        world.changed_contexts = None;
        Ok(())
    }
    fn drop_attachments(&self, ids: &[String]) -> Result<usize, UiError> {
        let mut world = self.at();
        world.dropped.extend(ids.to_vec());
        for stash in world.stashes.iter_mut().flatten() {
            stash.attachments.retain(|a| !ids.contains(&a.id));
        }
        Ok(ids.len())
    }
    fn forget_uploads(&self, ids: &[String]) -> Result<(), UiError> {
        self.at().forgotten_uploads.extend(ids.to_vec());
        Ok(())
    }
    fn delete_vanished(&self, stashes: &[String], contexts: &[String]) -> Result<usize, UiError> {
        let mut world = self.at();
        world.vanished.push((stashes.to_vec(), contexts.to_vec()));
        Ok(stashes.len())
    }
    fn may_open_more(&self) -> bool {
        self.at().may_open_more
    }
    fn note_records(&self, unreadable: &[String], readable: &[String], everything: bool) -> usize {
        let mut world = self.at();
        if everything {
            world.unreadable.clear();
        }
        world.unreadable.retain(|id| !readable.contains(id));
        world.unreadable.extend(unreadable.iter().cloned());
        world.unreadable.len()
    }
    fn load_stashes(&self) -> Result<Vec<StashItem>, UiError> {
        self.at().stashes.clone()
    }
    fn load_contexts(&self) -> Result<Vec<Context>, UiError> {
        Ok(self.at().contexts.clone())
    }
    fn claim_stashes(&self) -> Result<Vec<StashItem>, UiError> {
        let world = self.at();
        world
            .changed_stashes
            .clone()
            .map_or_else(|| world.stashes.clone(), Ok)
    }
    fn claim_contexts(&self) -> Result<Vec<Context>, UiError> {
        let world = self.at();
        Ok(world
            .changed_contexts
            .clone()
            .unwrap_or_else(|| world.contexts.clone()))
    }
    fn claim_positions(&self) -> Result<Vec<StashPosition>, UiError> {
        Ok(self.at().positions.clone())
    }
    fn removed_attachments(&self) -> Result<HashMap<String, Vec<String>>, UiError> {
        Ok(self.at().removed.clone())
    }
    fn forget_removed_attachments(&self, ids: &[String]) -> Result<(), UiError> {
        self.at().forgotten_removals.extend(ids.to_vec());
        Ok(())
    }
    fn mark_stashes_synced(&self, ids: &[String]) -> Result<(), UiError> {
        self.at().synced_stashes.push(ids.to_vec());
        Ok(())
    }
    fn mark_contexts_synced(&self, ids: &[String]) -> Result<(), UiError> {
        self.at().synced_contexts.push(ids.to_vec());
        Ok(())
    }
    fn mark_positions_synced(&self, ids: &[String], _: u64) -> Result<(), UiError> {
        self.at().synced_positions.push(ids.to_vec());
        Ok(())
    }
    fn import_stashes(&self, stashes: Vec<StashItem>) -> Result<(), UiError> {
        self.at().imported_stashes.push(stashes);
        Ok(())
    }
    fn import_contexts(&self, contexts: Vec<Context>) -> Result<(), UiError> {
        self.at().imported_contexts.push(contexts);
        Ok(())
    }
    fn import_positions(&self, positions: Vec<StashPosition>, _: u64) -> Result<usize, UiError> {
        let mut world = self.at();
        world.imported_positions.push(positions);
        Ok(world.positions_moved)
    }
    async fn push_stashes(&self, payload: Value) -> Reply {
        let latency = self.at().latency;
        self.at().pushed_stashes.push(payload);
        assert!(!self.at().crash, "on purpose");
        sleep(latency).await;
        self.at().stash_reply.clone()
    }
    async fn push_contexts(&self, payload: Value) -> Reply {
        let mut world = self.at();
        let has_cursor = !payload["lastSyncAt"].is_null();
        world.pushed_contexts.push(payload);
        let mut answer = world.context_reply.clone()?;
        if world.erased && has_cursor {
            answer["fullResync"] = json!("erased");
        }
        Ok(answer)
    }
    async fn upload_attachment(&self, id: String) -> Result<bool, UiError> {
        // What is there already costs nothing.
        let is_new = !self.at().uploads.contains(&id);
        let latency = self.at().upload_latency;
        self.at().uploads.push(id);
        if is_new {
            sleep(latency).await;
        }
        self.at().upload.clone()
    }
    async fn convert_attachments(&self) -> Result<bool, UiError> {
        let mut world = self.at();
        world.conversions += 1;
        world.convertible = world.convertible.saturating_sub(1);
        Ok(world.convertible > 0)
    }
    fn connect(&self, on_remote_change: RemoteListener) -> Result<(), UiError> {
        let mut world = self.at();
        world.connects += 1;
        world.listener = Some(on_remote_change);
        Ok(())
    }
    fn disconnect(&self) {
        self.at().disconnects += 1;
    }
    fn emit(&self, event: SyncEvent) {
        match event {
            SyncEvent::Status(update) => self.at().statuses.push(*update),
            SyncEvent::AttachmentsMissing(ids) => self.at().missing.push(ids),
        }
    }
}

const AT: u64 = 1_755_512_000;
const CURSOR: &str = "2026-08-18T11:00:00Z";
const EXPIRED: &str = "Authentication expired. Please log in again.";
const TICK: Duration = Duration::from_millis(100);

/// Wait until no file is on its way any more.
async fn transferred<B: SyncBackend>(engine: &SyncEngine<B>) {
    while engine.state().transferring {
        sleep(Duration::from_millis(100)).await;
    }
}

struct Setup {
    engine: Arc<SyncEngine<Fake>>,
    fake: Fake,
}

impl Setup {
    /// A linked, entitled account with nothing in it. `prepare` changes what the test is about.
    fn new(prepare: impl FnOnce(&mut World)) -> Self {
        let mut world = World {
            config: Some(config("pro")),
            account: Ok((Some("pro".into()), None)),
            stashes: Ok(vec![]),
            contexts: vec![],
            changed_stashes: None,
            changed_contexts: None,
            positions: vec![],
            removed: HashMap::new(),
            stash_reply: Ok(reply(json!([]))),
            context_reply: Ok(reply(json!([]))),
            upload: Ok(false),
            erased: false,
            may_open_more: false,
            positions_moved: 0,
            latency: Duration::ZERO,
            upload_latency: Duration::ZERO,
            convertible: 0,
            crash: false,
            pushed_stashes: vec![],
            pushed_contexts: vec![],
            imported_stashes: vec![],
            imported_contexts: vec![],
            imported_positions: vec![],
            synced_stashes: vec![],
            synced_contexts: vec![],
            synced_positions: vec![],
            forgotten_removals: vec![],
            uploads: vec![],
            conversions: 0,
            queued: 0,
            dropped: vec![],
            forgotten_uploads: vec![],
            vanished: vec![],
            unreadable: HashSet::new(),
            missing: vec![],
            statuses: vec![],
            connects: 0,
            disconnects: 0,
            account_reads: 0,
            listener: None,
        };
        prepare(&mut world);
        let fake = Fake(Arc::new(Mutex::new(world)));
        let engine = SyncEngine::new(fake.clone(), Handle::current());
        Self { engine, fake }
    }

    async fn started(prepare: impl FnOnce(&mut World)) -> Self {
        let setup = Self::new(prepare);
        setup.engine.start(None).await;
        transferred(&setup.engine).await;
        setup
    }

    /// Sync, and wait for the files that go up afterwards.
    async fn sync(&self) -> bool {
        let done = self.engine.sync().await;
        transferred(&self.engine).await;
        done
    }

    fn at(&self) -> MutexGuard<'_, World> {
        self.fake.at()
    }

    fn syncs(&self) -> usize {
        self.at().pushed_stashes.len()
    }

    fn status(&self) -> SyncStatus {
        self.engine.status().status
    }

    fn was(&self, status: SyncStatus) -> bool {
        self.at().statuses.iter().any(|s| s.status == status)
    }

    /// Whether each finished sync asked the interface to reload.
    fn reloads(&self) -> Vec<bool> {
        let world = self.at();
        let done = world
            .statuses
            .iter()
            .filter(|s| s.status == SyncStatus::Success);
        done.map(|s| s.applied_remote_changes).collect()
    }

    fn notify(&self, device: &str) {
        let listener = self.at().listener.clone().expect("nothing is listening");
        listener(Some(device.to_string()));
    }
}

fn config(tier: &str) -> CloudConfig {
    serde_json::from_value(json!({
        "enabled": true,
        "endpoint": "https://api.example.test",
        "userId": "user-1",
        "subscriptionTier": tier,
    }))
    .unwrap()
}

fn with_cursor(world: &mut World) {
    world.config.as_mut().unwrap().last_sync_at = Some(CURSOR.into());
}

fn reply(synced: Value) -> Value {
    json!({ "synced": synced, "serverTime": "2026-08-18T12:00:00Z" })
}

fn stash(id: &str, content: &str, updated_at: u64) -> StashItem {
    serde_json::from_value(json!({
        "id": id,
        "content": content,
        "createdAt": "2026-08-18T10:00:00Z",
        "updatedAt": updated_at,
    }))
    .unwrap()
}

fn context(id: &str, name: &str, updated_at: u64) -> Context {
    serde_json::from_value(json!({
        "id": id, "name": name, "rules": [], "updatedAt": updated_at,
    }))
    .unwrap()
}

fn attachment(id: &str, path: &str) -> Attachment {
    serde_json::from_value(json!({
        "id": id,
        "fileName": format!("{}.png", id),
        "fileSize": 10,
        "filePath": path,
        "createdAt": "2026-08-18T10:00:00Z",
    }))
    .unwrap()
}

fn with_files(mut stash: StashItem, attachments: Vec<Attachment>) -> StashItem {
    stash.attachments = attachments;
    stash
}

/// A stash as the server sends it: its time is a string.
fn remote(id: &str, content: &str, updated_at: &str, attachments: Value) -> Value {
    json!({
        "id": id,
        "content": content,
        "createdAt": "2026-08-18T10:00:00Z",
        "updatedAt": updated_at,
        "attachments": attachments,
    })
}

fn iso(seconds: u64) -> String {
    crate::time::from_ts(seconds)
}

fn remote_file(id: &str) -> Value {
    json!([{
        "id": id, "fileName": "shot.png", "fileSize": 10, "createdAt": "2026-08-18T10:00:00Z",
    }])
}

// --- When it syncs --------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn it_starts_once_the_settings_entitle_the_account() {
    let setup = Setup::started(|w| {
        w.config = Some(config("free"));
        w.account = Ok((Some("free".into()), None));
    })
    .await;
    assert_eq!(setup.syncs(), 0);

    setup.at().config = Some(config("pro"));
    setup.engine.settings_changed();
    sleep(TICK).await;
    assert_eq!(setup.syncs(), 1);

    // Saving something unrelated is not a reason to sync again.
    setup.engine.settings_changed();
    sleep(TICK).await;
    assert_eq!(setup.syncs(), 1);
}

#[tokio::test(start_paused = true)]
async fn it_stops_when_the_entitlement_goes() {
    let setup = Setup::started(|_| {}).await;
    setup.at().config.as_mut().unwrap().enabled = false;
    setup.engine.settings_changed();
    assert_eq!(setup.at().disconnects, 1);

    sleep(FALLBACK_SYNC_INTERVAL * 2).await;
    assert_eq!(setup.syncs(), 1, "nothing after the one at the start");
}

#[tokio::test(start_paused = true)]
async fn nothing_happens_before_it_is_started() {
    // The device id is not settled yet, and the server would list this machine under
    // whatever went out first.
    let setup = Setup::new(|_| {});
    setup.engine.trigger();
    setup.engine.settings_changed();
    sleep(FALLBACK_SYNC_INTERVAL).await;
    assert_eq!(setup.syncs(), 0);
}

#[tokio::test(start_paused = true)]
async fn starting_again_does_not_double_up() {
    // A reloaded webview starts it a second time.
    let setup = Setup::started(|_| {}).await;
    setup.engine.start(None).await;
    assert_eq!(setup.at().connects, 1);
    let before = setup.syncs();
    sleep(FALLBACK_SYNC_INTERVAL + TICK).await;
    assert_eq!(setup.syncs(), before + 1);
}

#[tokio::test(start_paused = true)]
async fn the_subscription_is_looked_up_at_the_start() {
    // A device linked with a code never opens Settings, which used to be the only place
    // that found out about the subscription.
    let setup = Setup::started(|w| w.config.as_mut().unwrap().subscription_tier = None).await;
    assert_eq!(setup.at().account_reads, 1);
    assert_eq!(setup.syncs(), 1);
}

#[tokio::test(start_paused = true)]
async fn being_offline_is_not_a_downgrade() {
    let setup = Setup::started(|w| w.account = Err("network unreachable".into())).await;
    assert_eq!(setup.syncs(), 1);
}

#[tokio::test(start_paused = true)]
async fn enterprise_alone_only_names_who_is_billed() {
    let setup = Setup::started(|w| w.account = Ok((Some("enterprise".into()), None))).await;
    assert_eq!(setup.syncs(), 0);

    let setup = Setup::started(|w| {
        w.account = Ok((Some("enterprise".into()), Some("user-1".into())));
    })
    .await;
    assert_eq!(setup.syncs(), 1, "a seat is what counts");
}

#[tokio::test(start_paused = true)]
async fn a_burst_of_local_changes_is_one_sync() {
    let setup = Setup::started(|_| {}).await;
    for _ in 0..3 {
        setup.engine.trigger();
        sleep(TICK).await;
    }
    sleep(DEBOUNCE_DELAY + TICK).await;
    assert_eq!(setup.syncs(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_change_made_during_a_sync_goes_out_right_after_it() {
    // The running sync had already collected its records, and the one that was due found it
    // running and gave up. The change then sat here until the 15-minute poll.
    let setup = Setup::started(|w| w.latency = Duration::from_secs(10)).await;
    let engine = setup.engine.clone();
    let running = tokio::spawn(async move { engine.sync().await });
    sleep(TICK).await;
    setup.engine.trigger();
    assert!(running.await.unwrap());
    let before = setup.syncs();

    sleep(DEBOUNCE_DELAY + TICK).await;
    assert_eq!(setup.syncs(), before + 1);
}

#[tokio::test(start_paused = true)]
async fn only_one_sync_runs_at_a_time() {
    let setup = Setup::started(|w| w.latency = Duration::from_secs(10)).await;
    let engine = setup.engine.clone();
    let running = tokio::spawn(async move { engine.sync().await });
    sleep(TICK).await;
    assert!(!setup.engine.sync().await);
    assert!(running.await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn a_burst_of_notifications_is_one_sync() {
    // Each used to start a sync of its own. Two devices then woke each other without pause.
    let setup = Setup::started(|_| {}).await;
    for _ in 0..5 {
        setup.notify("device-b");
    }
    sleep(REMOTE_SYNC_MIN_INTERVAL + TICK).await;
    assert_eq!(setup.syncs(), 2);
}

#[tokio::test(start_paused = true)]
async fn our_own_change_coming_back_is_ignored() {
    let setup = Setup::started(|_| {}).await;
    setup.notify("device-a");
    sleep(REMOTE_SYNC_MIN_INTERVAL + TICK).await;
    assert_eq!(setup.syncs(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_notification_inside_the_rate_floor_is_put_off_not_dropped() {
    let setup = Setup::started(|_| {}).await;
    setup.notify("device-b");
    sleep(DEBOUNCE_DELAY + TICK).await;
    assert_eq!(setup.syncs(), 2);

    setup.notify("device-b");
    sleep(DEBOUNCE_DELAY + TICK).await;
    assert_eq!(setup.syncs(), 2, "too soon after the last one");
    sleep(REMOTE_SYNC_MIN_INTERVAL).await;
    assert_eq!(setup.syncs(), 3, "but it still counts");
}

// --- What it sends --------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn records_go_out_in_the_clouds_format() {
    let setup = Setup::started(|w| {
        let mut unfiled = stash("s1", "hello", AT);
        unfiled.context_id = String::new();
        w.stashes = Ok(vec![unfiled]);
        let mut project = context("c1", "Project", AT);
        project.description = Some("Rust + Svelte".into());
        w.contexts = vec![project];
    })
    .await;

    let world = setup.at();
    let sent = &world.pushed_stashes[0];
    assert_eq!(sent["deviceId"], "device-a");
    assert_eq!(sent["deviceName"], "test-device");
    assert_eq!(sent["stashes"][0]["updatedAt"], iso(AT));
    // Never without a context: the server filed such a stash nowhere.
    assert_eq!(sent["stashes"][0]["contextId"], "default");
    // Without it the server has nothing to return, and every pull blanked the local one.
    let context = &world.pushed_contexts[0]["contexts"][0];
    assert_eq!(context["description"], "Rust + Svelte");
}

#[tokio::test(start_paused = true)]
async fn an_older_device_id_is_carried_over() {
    let setup = Setup::new(|_| {});
    setup.engine.start(Some("from-the-webview".into())).await;
    assert_eq!(setup.at().pushed_stashes[0]["deviceId"], "from-the-webview");
}

#[tokio::test(start_paused = true)]
async fn the_first_sync_sends_everything_and_is_done_with_it() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(vec![stash("old", "", AT), stash("new", "", AT)]);
        w.changed_stashes = Some(vec![stash("new", "", AT)]);
    })
    .await;
    let world = setup.at();
    assert_eq!(
        world.pushed_stashes[0]["stashes"].as_array().unwrap().len(),
        2
    );
    assert_eq!(world.pushed_stashes[0]["lastSyncAt"], Value::Null);
    assert_eq!(world.synced_stashes, [["old", "new"]]);
}

#[tokio::test(start_paused = true)]
async fn later_syncs_send_only_what_changed() {
    let setup = Setup::started(|w| {
        with_cursor(w);
        w.stashes = Ok(vec![stash("old", "", AT), stash("new", "", AT)]);
        w.changed_stashes = Some(vec![stash("new", "", AT)]);
        w.contexts = vec![context("c1", "Kept", AT), context("c2", "Edited", AT)];
        w.changed_contexts = Some(vec![context("c2", "Edited", AT)]);
    })
    .await;
    let world = setup.at();
    let ids = |list: &Value| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        list.map(|r| r["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(ids(&world.pushed_stashes[0]["stashes"]), ["new"]);
    assert_eq!(ids(&world.pushed_contexts[0]["contexts"]), ["c2"]);
    assert_eq!(world.pushed_stashes[0]["lastSyncAt"], CURSOR);
    assert_eq!(world.pushed_contexts[0]["lastSyncAt"], CURSOR);
    assert_eq!(world.synced_stashes, [["new"]]);
    assert_eq!(world.synced_contexts, [["c2"]]);
}

#[tokio::test(start_paused = true)]
async fn a_refused_record_stays_queued() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(vec![stash("fine", "", AT), stash("odd", "", AT)]);
        w.stash_reply = Ok(json!({
            "synced": [],
            "serverTime": "2026-08-18T12:00:00Z",
            "rejected": [{ "id": "odd", "reason": "unparseable createdAt" }],
        }));
    })
    .await;
    assert_eq!(setup.at().synced_stashes, [["fine"]]);
    let status = setup.engine.status();
    assert_eq!(status.status, SyncStatus::Error, "it is not in the cloud");
    assert_eq!(status.code, "cloud.changes_refused");
    let detail = status.detail.unwrap();
    assert_eq!(detail.key, "settings.cloudSync.auth.changesRefused");
    assert_eq!(detail.values.count, 1);
}

#[tokio::test(start_paused = true)]
async fn records_that_do_not_open_are_not_passed_over() {
    let setup = Setup::started(|w| {
        let mut answer = reply(json!([]));
        answer["unreadable"] =
            json!([{ "id": "s1", "reason": "x" }, { "id": "s2", "reason": "x" }]);
        w.stash_reply = Ok(answer);
    })
    .await;
    let status = setup.engine.status();
    assert_eq!(status.status, SyncStatus::Error);
    assert_eq!(status.detail.unwrap().values.count, 2);

    // The server sends them once. Later syncs work, and still say that something is missing.
    setup.at().stash_reply = Ok(reply(json!([])));
    setup.engine.sync().await;
    let status = setup.engine.status();
    assert_eq!(status.status, SyncStatus::Success);
    assert_eq!(status.detail.unwrap().values.count, 2);

    // With another key they are asked for again, without sending everything as well.
    setup.at().may_open_more = true;
    let readable = json!([
        remote("s1", "", &iso(AT), json!([])),
        remote("s2", "", &iso(AT), json!([])),
    ]);
    setup.at().stash_reply = Ok(reply(readable));
    let queued = setup.at().queued;
    setup.engine.sync().await;
    let last = setup.at().pushed_stashes.last().cloned().unwrap();
    assert_eq!(last["lastSyncAt"], Value::Null);
    assert_eq!(setup.at().queued, queued);
    assert_eq!(setup.engine.status().detail, None);
}

#[tokio::test(start_paused = true)]
async fn a_removed_attachment_is_named_until_the_server_took_it() {
    let removed = |w: &mut World| {
        w.stashes = Ok(vec![stash("s1", "", AT), stash("odd", "", AT)]);
        w.removed = HashMap::from([
            ("s1".to_string(), vec!["gone".to_string()]),
            ("odd".to_string(), vec!["still-there".to_string()]),
        ]);
        w.stash_reply = Ok(json!({
            "synced": [],
            "serverTime": "2026-08-18T12:00:00Z",
            "rejected": [{ "id": "odd", "reason": "unparseable createdAt" }],
        }));
    };
    let setup = Setup::started(removed).await;
    let world = setup.at();
    assert_eq!(
        world.pushed_stashes[0]["stashes"][0]["attachments"],
        json!([{ "id": "gone", "deleted": true }])
    );
    assert_eq!(world.forgotten_removals, ["gone"]);
}

/// Leaving the encryption settings too early used to end syncing for good, with every sync
/// still reported as a success.
#[tokio::test(start_paused = true)]
async fn an_unconfirmed_recovery_code_is_named_as_the_reason() {
    let setup = Setup::started(|w| {
        w.contexts = vec![context("c1", "Work", AT)];
        w.context_reply = Ok(json!({
            "synced": [],
            "serverTime": "2026-08-18T12:00:00Z",
            "rejected": [
                { "id": "c1", "reason": "write down the recovery code before encrypting" },
            ],
        }));
    })
    .await;
    assert_eq!(setup.status(), SyncStatus::Error);
    assert_eq!(setup.engine.status().code, "cloud.recovery_unconfirmed");
}

#[tokio::test(start_paused = true)]
async fn a_large_push_goes_out_in_packets() {
    // In one request it was refused for its size, and sent again as it was with every sync.
    let setup = Setup::started(|w| {
        with_cursor(w);
        let text = "x".repeat(300 * 1024);
        let many = (0..8).map(|i| stash(&format!("s{}", i), &text, AT));
        w.stashes = Ok(many.collect());
        w.positions = serde_json::from_value(
            json!([{ "id": "s1", "position": 3.0, "positionUpdatedAt": AT }]),
        )
        .unwrap();
    })
    .await;
    let world = setup.at();
    let pushed = &world.pushed_stashes;
    assert_eq!(pushed.len(), 3);
    for (i, packet) in pushed.iter().enumerate() {
        let last = i == 2;
        assert!(packet["stashes"].to_string().len() <= PACKET_BYTES + 16);
        assert_eq!(packet["lastSyncAt"], CURSOR);
        assert_eq!(packet["more"].is_null(), last);
        assert_eq!(packet["positions"].is_null(), !last);
    }
    let sent: Vec<String> = world.synced_stashes.concat();
    assert_eq!(sent, ["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7"]);
}

#[test]
fn a_record_larger_than_a_packet_travels_alone() {
    let record = |size: usize| json!({ "id": "x", "content": "x".repeat(size) });
    let packets = packets(vec![record(10), record(PACKET_BYTES * 2), record(10)]);
    let sizes: Vec<_> = packets.iter().map(|(p, last)| (p.len(), *last)).collect();
    assert_eq!(sizes, [(1, false), (1, false), (1, true)]);
    assert_eq!(
        super::packets(vec![]).len(),
        1,
        "asking takes a request too"
    );
}

#[tokio::test(start_paused = true)]
async fn a_first_sync_that_breaks_off_goes_on_instead_of_starting_over() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(vec![stash("s1", "", AT)]);
        w.stash_reply = Err("502 Bad Gateway".into());
    })
    .await;
    setup.engine.sync().await;
    assert_eq!(setup.at().queued, 1);

    setup.at().stash_reply = Ok(reply(json!([])));
    assert!(setup.engine.sync().await);
    assert!(setup.engine.sync().await);
    assert_eq!(setup.at().queued, 1, "a cursor means it is all there");
}

#[tokio::test(start_paused = true)]
async fn an_erased_account_gets_everything_again() {
    let setup = Setup::started(|w| {
        with_cursor(w);
        w.erased = true;
        w.stashes = Ok(vec![stash("s1", "still here", AT)]);
        w.changed_stashes = Some(vec![]);
    })
    .await;
    let world = setup.at();
    assert_eq!(world.queued, 1);
    assert!(world.vanished.is_empty(), "these are the last copies");
    assert_eq!(world.pushed_stashes.len(), 1);
    assert_eq!(world.pushed_stashes[0]["lastSyncAt"], Value::Null);
    assert_eq!(world.pushed_stashes[0]["stashes"][0]["id"], "s1");
    drop(world);
    assert_eq!(setup.status(), SyncStatus::Success);
}

#[tokio::test(start_paused = true)]
async fn what_was_deleted_long_ago_goes_once_the_server_says_so() {
    let setup = Setup::started(|w| {
        with_cursor(w);
        let mut deleted = stash("deleted", "", AT);
        deleted.deleted = true;
        w.stashes = Ok(vec![
            stash("kept", "", AT),
            stash("long-gone", "", AT),
            stash("unreadable", "", AT),
            deleted,
        ]);
        w.changed_stashes = Some(vec![]);
        w.contexts = vec![context("c1", "Gone", AT)];
        w.changed_contexts = Some(vec![]);
        let mut contexts = reply(json!([]));
        contexts["fullResync"] = json!("expired");
        w.context_reply = Ok(contexts);
        let mut stashes = reply(json!([remote("kept", "", &iso(AT), json!([]))]));
        stashes["fullResync"] = json!("expired");
        stashes["unreadable"] = json!([{ "id": "unreadable", "reason": "locked" }]);
        w.stash_reply = Ok(stashes);
    })
    .await;
    let expected = (vec!["long-gone".to_string()], vec!["c1".to_string()]);
    assert_eq!(setup.at().vanished, [expected]);

    // An ordinary answer lists what changed, and what is missing from it is nothing special.
    setup.at().context_reply = Ok(reply(json!([])));
    setup.at().stash_reply = Ok(reply(json!([])));
    setup.engine.sync().await;
    assert_eq!(setup.at().vanished.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_sync_is_tried_again_soon() {
    let setup = Setup::started(|w| w.stash_reply = Err("network unreachable".into())).await;
    sleep(SYNC_RETRY_BASE + TICK).await;
    assert_eq!(setup.syncs(), 2);
    sleep(SYNC_RETRY_BASE + TICK).await;
    assert_eq!(setup.syncs(), 2, "each time a little later");
    setup.at().stash_reply = Ok(reply(json!([])));
    sleep(SYNC_RETRY_BASE + TICK).await;
    assert_eq!(setup.syncs(), 3);
    sleep(SYNC_RETRY_BASE * 10).await;
    assert_eq!(setup.syncs(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_failed_push_acknowledges_nothing() {
    let setup = Setup::started(|w| {
        with_cursor(w);
        w.stashes = Ok(vec![stash("s1", "", AT)]);
        w.stash_reply = Err("502 Bad Gateway".into());
    })
    .await;
    assert!(setup.at().synced_stashes.is_empty());
    assert_eq!(setup.status(), SyncStatus::Error);
    let cursor = setup.at().config.clone().unwrap().last_sync_at;
    assert_eq!(cursor.as_deref(), Some(CURSOR), "nor does the cursor move");
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_database_ends_the_sync() {
    // Reading it as "there are no stashes" would make every record from the server look new.
    let setup = Setup::started(|w| {
        w.changed_stashes = Some(vec![]);
        w.stashes = Err("database is locked".into());
        w.stash_reply = Ok(reply(json!([remote("s1", "theirs", &iso(AT), json!([]))])));
    })
    .await;
    assert_eq!(setup.syncs(), 0);
    assert!(setup.at().imported_stashes.is_empty());
    assert_eq!(setup.status(), SyncStatus::Error);
}

#[tokio::test(start_paused = true)]
async fn orderings_travel_apart_from_the_records() {
    // Riding on the record, a cosmetic move could overwrite text edited on another device.
    let moved = json!([{ "id": "s1", "position": 3.0, "positionUpdatedAt": AT }]);
    let echo = moved.clone();
    let setup = Setup::started(|w| {
        w.positions = serde_json::from_value(moved.clone()).unwrap();
        let mut answer = reply(json!([]));
        answer["positions"] = echo;
        w.stash_reply = Ok(answer);
    })
    .await;
    let world = setup.at();
    assert_eq!(world.pushed_stashes[0]["positions"], moved);
    assert_eq!(world.pushed_stashes[0]["stashes"], json!([]));
    assert_eq!(world.synced_positions, [["s1"]]);
    assert!(world.imported_positions.is_empty(), "our own, coming back");
}

// --- What it takes in -----------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_newer_stash_is_taken_and_the_interface_told() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(vec![stash("s1", "old", AT)]);
        w.stash_reply = Ok(reply(json!([remote(
            "s1",
            "new",
            &iso(AT + 500),
            json!([])
        )])));
    })
    .await;
    let imported = setup.at().imported_stashes[0].clone();
    assert_eq!(imported[0].content, "new");
    assert_eq!(imported[0].updated_at, Some(AT + 500));
    assert_eq!(setup.reloads(), [true]);
    assert!(
        !setup.engine.status().applied_remote_changes,
        "an interface that opens now has loaded it already"
    );
}

#[tokio::test(start_paused = true)]
async fn a_fraction_of_a_second_is_not_newer() {
    // The local column holds whole seconds, so a record looked newer than itself.
    let same = iso(AT).replace(".000000000Z", ".777000000Z");
    let setup = Setup::started(|w| {
        w.stashes = Ok(vec![stash("s1", "same", AT)]);
        w.stash_reply = Ok(reply(json!([remote("s1", "same", &same, json!([]))])));
    })
    .await;
    assert!(setup.at().imported_stashes.is_empty());
    assert_eq!(setup.reloads(), [false], "nothing to reload for");
}

#[tokio::test(start_paused = true)]
async fn of_two_versions_from_the_same_second_the_servers_stays() {
    // Each device kept its own, and both reported success.
    let setup = Setup::started(|w| {
        w.stashes = Ok(vec![stash("s1", "mine", AT)]);
        w.contexts = vec![context("c1", "Mine", AT)];
        w.stash_reply = Ok(reply(json!([remote("s1", "theirs", &iso(AT), json!([]))])));
        w.context_reply = Ok(reply(json!([
            { "id": "c1", "name": "Theirs", "description": null, "rules": [],
              "lastUsed": null, "updatedAt": iso(AT), "deletedAt": null },
        ])));
    })
    .await;
    let world = setup.at();
    assert_eq!(world.imported_stashes[0][0].content, "theirs");
    assert_eq!(world.imported_contexts[0][0].name, "Theirs");
}

#[tokio::test(start_paused = true)]
async fn a_tombstone_deletes() {
    let mut gone = remote("s1", "gone", "2026-08-18T11:00:00Z", json!([]));
    gone["deletedAt"] = json!("2026-08-18T11:00:00Z");
    let setup = Setup::started(|w| w.stash_reply = Ok(reply(json!([gone])))).await;
    assert!(setup.at().imported_stashes[0][0].deleted);
}

#[tokio::test(start_paused = true)]
async fn only_a_removed_description_blanks_ours() {
    // A server from before descriptions were synced does not send one. Taken for the same, a
    // description that was cleared elsewhere stayed here, and went back up with the next edit.
    let setup = Setup::started(|w| {
        let mut mine = context("c1", "Project", AT - 2000);
        mine.description = Some("local notes".into());
        let mut cleared = mine.clone();
        cleared.id = "c3".into();
        w.contexts = vec![mine, cleared];
        w.context_reply = Ok(reply(json!([
            { "id": "c1", "name": "Project", "rules": [],
              "lastUsed": null, "updatedAt": iso(AT), "deletedAt": null },
            { "id": "c3", "name": "Project", "description": null, "rules": [],
              "lastUsed": null, "updatedAt": iso(AT), "deletedAt": null },
            { "id": "c2", "name": "Remote", "description": "from elsewhere", "rules": [],
              "lastUsed": null, "updatedAt": iso(AT), "deletedAt": null },
        ])));
    })
    .await;
    let imported = setup.at().imported_contexts[0].clone();
    assert_eq!(imported[0].description.as_deref(), Some("local notes"));
    assert_eq!(imported[1].description, None);
    assert_eq!(imported[2].description.as_deref(), Some("from elsewhere"));
}

#[tokio::test(start_paused = true)]
async fn orderings_from_elsewhere_are_applied() {
    let setup = Setup::started(|w| {
        let mut answer = reply(json!([]));
        answer["positions"] =
            json!([{ "id": "elsewhere", "position": 7.0, "positionUpdatedAt": AT }]);
        w.stash_reply = Ok(answer);
        w.positions_moved = 1;
    })
    .await;
    assert_eq!(setup.at().imported_positions[0][0].id, "elsewhere");
    assert_eq!(setup.reloads(), [true]);
}

// --- Attachments ----------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn an_attachment_we_have_never_heard_of_is_news_on_its_own() {
    // Confirming an upload does not touch the stash's own time, so by that alone the record
    // is "not newer", and the attachment never arrived.
    let setup = Setup::started(|w| {
        w.stashes = Ok(vec![stash("s1", "same", AT)]);
        w.stash_reply = Ok(reply(json!([remote(
            "s1",
            "same",
            &iso(AT),
            remote_file("a1")
        )])));
    })
    .await;
    assert_eq!(setup.at().imported_stashes[0][0].attachments.len(), 1);
    assert_eq!(
        setup.at().missing,
        [["a1"]],
        "and its bytes are to be fetched"
    );
}

#[tokio::test(start_paused = true)]
async fn an_attachment_the_server_does_not_know_yet_survives() {
    // It withholds what is not confirmed as uploaded. Taking its list as it is destroyed the
    // file the user had just attached.
    let setup = Setup::started(|w| {
        let mine = stash("s1", "note", AT);
        w.stashes = Ok(vec![with_files(
            mine,
            vec![attachment("a1", "/cache/a1.png")],
        )]);
        w.stash_reply = Ok(reply(json!([remote(
            "s1",
            "edited",
            &iso(AT + 500),
            json!([])
        )])));
    })
    .await;
    let imported = setup.at().imported_stashes[0][0].clone();
    assert_eq!(imported.content, "edited");
    assert_eq!(imported.attachments[0].file_path, "/cache/a1.png");
}

#[tokio::test(start_paused = true)]
async fn only_files_that_are_not_here_are_fetched() {
    let setup = Setup::started(|w| {
        let files = vec![
            attachment("here", "/cache/a.png"),
            attachment("not-here", ""),
        ];
        w.stashes = Ok(vec![with_files(stash("s1", "", AT), files)]);
    })
    .await;
    assert_eq!(setup.at().missing, [["not-here"]]);
}

#[tokio::test(start_paused = true)]
async fn files_of_a_deleted_stash_are_left_alone() {
    // Its rows outlive the files, and blank paths looked like files still to be fetched: the
    // next sync brought back everything that had just been removed.
    let setup = Setup::started(|w| {
        let mut mine = with_files(stash("s1", "", AT), vec![attachment("a1", "")]);
        mine.deleted = true;
        w.stashes = Ok(vec![mine]);
        let mut theirs = remote("s2", "", &iso(AT), remote_file("a2"));
        theirs["deletedAt"] = json!(iso(AT));
        w.stash_reply = Ok(reply(json!([theirs])));
    })
    .await;
    assert!(setup.at().missing.is_empty());
}

fn many_files(count: usize) -> Vec<StashItem> {
    let files = (0..count).map(|i| attachment(&format!("a{}", i), "/cache/x.png"));
    vec![with_files(stash("s1", "", AT), files.collect())]
}

#[tokio::test(start_paused = true)]
async fn a_large_file_does_not_hold_up_the_text() {
    // Uploads were part of the sync, so for as long as one took nothing else moved.
    let setup = Setup::started(|w| w.upload = Ok(true)).await;
    setup.at().stashes = Ok(many_files(2));
    setup.at().upload_latency = Duration::from_secs(40 * 60);
    for _ in 0..3 {
        assert!(setup.engine.sync().await);
        assert_eq!(setup.status(), SyncStatus::Success);
    }
    assert_eq!(setup.syncs(), 4);
    assert_eq!(setup.at().uploads.len(), 0, "just about to start");
    transferred(&setup.engine).await;
    // One after the other, and looked for once more because of the syncs in between.
    assert_eq!(setup.at().uploads[..4], ["a0", "a1", "a0", "a1"]);
}

#[tokio::test(start_paused = true)]
async fn older_files_are_converted_round_by_round() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(many_files(1));
        w.convertible = 3;
    })
    .await;
    assert_eq!(setup.at().conversions, 3);
    assert_eq!(
        setup.at().uploads.len(),
        3,
        "new files are not kept waiting"
    );
}

#[tokio::test(start_paused = true)]
async fn nothing_is_uploaded_to_a_stash_that_is_gone() {
    // The list was read before the sync, so the file of a stash it had just deleted went up
    // all the same, and stayed there for good.
    let setup = Setup::started(|w| w.stashes = Ok(many_files(1))).await;
    setup.at().uploads.clear();
    assert!(setup.engine.sync().await);
    let mut deleted = many_files(1);
    deleted[0].deleted = true;
    setup.at().stashes = Ok(deleted);
    transferred(&setup.engine).await;
    assert!(setup.at().uploads.is_empty());
}

#[tokio::test(start_paused = true)]
async fn uploads_end_with_the_account_they_are_for() {
    let setup = Setup::started(|_| {}).await;
    setup.at().stashes = Ok(many_files(3));
    setup.at().upload_latency = Duration::from_secs(10);
    assert!(setup.engine.sync().await);
    sleep(TICK).await;
    setup.at().config.as_mut().unwrap().user_id = Some("user-2".into());
    transferred(&setup.engine).await;
    assert_eq!(setup.at().uploads, ["a0"]);
}

#[tokio::test(start_paused = true)]
async fn a_full_account_is_said_so_and_left_alone_for_a_while() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(many_files(3));
        w.upload = Err(UiError::new("cloud.storage_full", "full"));
    })
    .await;
    let status = setup.engine.status();
    assert_eq!(
        (status.status, status.code.as_str()),
        (SyncStatus::Error, "cloud.storage_full")
    );
    assert!(
        status.detail.is_none(),
        "there is no next attempt to announce"
    );
    assert_eq!(
        setup.at().uploads.len(),
        1,
        "the others would be refused as well"
    );

    // Still so after a sync that uploaded nothing.
    setup.sync().await;
    assert_eq!(setup.at().uploads.len(), 1);
    assert_eq!(setup.engine.status().code, "cloud.storage_full");

    sleep(STORAGE_FULL_PAUSE).await;
    setup.at().upload = Ok(true);
    setup.sync().await;
    assert_eq!(setup.status(), SyncStatus::Success);
}

#[tokio::test(start_paused = true)]
async fn files_already_uploaded_cost_nothing() {
    // Charged to the budget, they made this endless: a sync every two seconds, moving
    // nothing, for anyone with more attachments than the budget.
    let setup = Setup::started(|w| w.stashes = Ok(many_files(25))).await;
    assert_eq!(setup.at().uploads.len(), 25);
    sleep(Duration::from_secs(10)).await;
    assert_eq!(setup.syncs(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_upload_needs_no_second_sync() {
    // The server tells the others once the upload is confirmed.
    let setup = Setup::started(|w| {
        w.stashes = Ok(many_files(1));
        w.upload = Ok(true);
    })
    .await;
    sleep(DEBOUNCE_DELAY * 3).await;
    assert_eq!(setup.syncs(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_attachment_removed_elsewhere_goes_here_too() {
    // Both devices kept what the other one had taken out, and the next edit brought it back.
    let setup = Setup::started(|w| {
        with_cursor(w);
        w.changed_stashes = Some(vec![]);
        let files = vec![
            attachment("a1", "/cache/a1.png"),
            attachment("a2", "/cache/a2.png"),
        ];
        w.stashes = Ok(vec![with_files(stash("s1", "note", AT), files)]);
        let mut theirs = remote("s1", "note, edited", &iso(AT + 5), json!([]));
        theirs["removedAttachments"] = json!(["a1", "never-had-it"]);
        w.stash_reply = Ok(reply(json!([theirs])));
    })
    .await;
    let world = setup.at();
    assert_eq!(world.dropped, ["a1"]);
    let kept: Vec<_> = world.imported_stashes[0][0].attachments.iter().collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, "a2");
    assert_eq!(world.uploads, ["a2"]);
}

#[tokio::test(start_paused = true)]
async fn an_upload_of_a_removed_attachment_is_not_a_failure() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(many_files(1));
        w.upload = Err(UiError::new("cloud.attachment_removed", "removed"));
    })
    .await;
    assert_eq!(setup.at().dropped, ["a0"]);
    assert_eq!(setup.status(), SyncStatus::Success);
}

#[tokio::test(start_paused = true)]
async fn an_account_without_our_files_gets_them() {
    // They had been uploaded, but to the account that was linked before.
    let setup = Setup::started(|w| {
        let files = vec![
            attachment("there", "/cache/a.png"),
            attachment("not-there", "/cache/b.png"),
            attachment("not-here", ""),
        ];
        w.stashes = Ok(vec![with_files(stash("s1", "", AT), files)]);
        w.stash_reply = Ok(reply(json!([remote(
            "s1",
            "",
            &iso(AT),
            remote_file("there")
        )])));
    })
    .await;
    assert_eq!(setup.at().forgotten_uploads, ["not-there"]);

    // With a cursor the server lists only what is confirmed, and that says nothing.
    setup.at().forgotten_uploads.clear();
    setup.sync().await;
    assert!(setup.at().forgotten_uploads.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failing_upload_is_reported_and_tried_again_later() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(many_files(1));
        w.upload = Err("400 Bad Request".into());
    })
    .await;
    let status = setup.engine.status();
    assert_eq!(status.status, SyncStatus::Error);
    let detail = status.detail.unwrap();
    assert_eq!(detail.key, "settings.cloudSync.auth.attachmentUploadFailed");
    assert_eq!((detail.values.minutes, detail.values.count), (1, 0));

    // Not yet: the whole file would go over the wire again on every sync. And still said.
    setup.sync().await;
    assert_eq!(setup.at().uploads.len(), 1);
    assert_eq!(setup.status(), SyncStatus::Error);

    // By itself, when the message says so.
    setup.at().upload = Ok(true);
    sleep(UPLOAD_RETRY_BASE).await;
    assert_eq!(setup.at().uploads.len(), 2);
    assert_eq!(setup.status(), SyncStatus::Success);
}

#[tokio::test(start_paused = true)]
async fn a_failure_is_forgotten_with_the_file_it_was_about() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(many_files(1));
        w.upload = Err("storage unreachable".into());
    })
    .await;
    setup.at().stashes = Ok(many_files(0));
    setup.sync().await;
    assert_eq!(setup.status(), SyncStatus::Success);
}

#[test]
fn retries_back_off_to_a_limit() {
    let minutes = [1, 2, 3, 6, 40].map(|n| upload_retry_delay(n).as_secs() / 60);
    assert_eq!(minutes, [1, 2, 4, 30, 30]);
}

// --- Sessions and subscriptions -------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn an_expired_session_is_not_reported_as_a_success() {
    let setup = Setup::started(|w| {
        w.stashes = Ok(many_files(1));
        w.stash_reply = Err(EXPIRED.into());
        w.context_reply = Err(EXPIRED.into());
    })
    .await;
    assert_eq!(setup.status(), SyncStatus::AuthError);
    assert!(!setup.was(SyncStatus::Success));
    let world = setup.at();
    // Moving it would skip whatever changed while the session was dead.
    assert_eq!(world.config.as_ref().unwrap().last_sync_at, None);
    assert!(world.uploads.is_empty());
}

#[tokio::test(start_paused = true)]
async fn logging_in_again_syncs_at_once_on_a_new_connection() {
    // The account was enabled and entitled all along, so nothing about it changes.
    let setup = Setup::started(|w| {
        w.stash_reply = Err(EXPIRED.into());
        w.context_reply = Err(EXPIRED.into());
    })
    .await;
    setup.at().stash_reply = Ok(reply(json!([])));
    setup.at().context_reply = Ok(reply(json!([])));

    setup.engine.authenticated().await;
    assert_eq!(setup.status(), SyncStatus::Success);
    // The old one still holds the credentials the server refuses.
    let world = setup.at();
    assert_eq!((world.disconnects, world.connects), (1, 2));
}

#[tokio::test(start_paused = true)]
async fn logging_in_without_a_subscription_says_so() {
    let setup = Setup::started(|w| {
        w.config = None;
    })
    .await;
    setup.at().config = Some(config("free"));
    setup.at().account = Ok((Some("free".into()), None));
    setup.engine.authenticated().await;
    assert_eq!(setup.status(), SyncStatus::Error);
    assert_eq!(setup.syncs(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_lapsed_subscription_stops_the_syncing() {
    // The code that says so used to be lost on the way, so this was one more failed sync,
    // repeated for as long as the app was open.
    let setup = Setup::started(|_| {}).await;
    setup.at().account = Ok((Some("free".into()), None));
    setup.at().stash_reply = Err(UiError::new(
        "cloud.subscription_required",
        "Cloud sync needs a subscription.",
    ));
    setup.engine.sync().await;

    let status = setup.engine.status();
    assert_eq!(status.code, "cloud.subscription_required");
    let tier = status.account.unwrap().subscription_tier;
    assert_eq!(
        tier.as_deref(),
        Some("free"),
        "so Settings can offer the upgrade"
    );
    let before = setup.syncs();
    sleep(FALLBACK_SYNC_INTERVAL * 2).await;
    assert_eq!(setup.syncs(), before);
}

#[tokio::test(start_paused = true)]
async fn a_sync_does_not_leave_its_cursor_to_the_next_account() {
    let setup = Setup::started(|w| w.latency = Duration::from_secs(10)).await;
    let engine = setup.engine.clone();
    let running = tokio::spawn(async move { engine.sync().await });
    sleep(TICK).await;
    let mut other = config("pro");
    other.user_id = Some("user-2".into());
    setup.at().config = Some(other);
    running.await.unwrap();
    assert_eq!(setup.at().config.clone().unwrap().last_sync_at, None);
}

#[tokio::test(start_paused = true)]
async fn a_panic_does_not_end_syncing_for_good() {
    let setup = Setup::started(|_| {}).await;
    setup.at().crash = true;
    let engine = setup.engine.clone();
    let crashed = tokio::spawn(async move { engine.sync().await });
    assert!(crashed.await.is_err());
    // The fake was held while it panicked, which says nothing about the engine.
    setup.fake.0.clear_poison();
    setup.at().crash = false;
    assert!(setup.engine.sync().await);
}

// --- Two devices, with the real database ----------------------------------------------

/// The part of the cloud that matters here: keep the newer of two versions, stamp what
/// changed, and hand out what was stamped after the caller's cursor.
#[derive(Default)]
struct Cloud {
    clock: u64,
    stashes: HashMap<String, (u64, Value)>,
    contexts: HashMap<String, (u64, Value)>,
    /// The files whose upload was confirmed. The others are kept from the devices.
    files: HashSet<String>,
    /// The attachments that were taken out, by stash.
    removed: HashMap<String, HashSet<String>>,
}

impl Cloud {
    fn exchange(&mut self, contexts: bool, payload: &Value) -> Value {
        let since = payload["lastSyncAt"]
            .as_str()
            .and_then(seconds_of)
            .unwrap_or(0);
        self.clock += 1;
        let now = self.clock;
        let (table, field) = match contexts {
            true => (&mut self.contexts, "contexts"),
            false => (&mut self.stashes, "stashes"),
        };
        for record in payload[field].as_array().unwrap() {
            let id = record["id"].as_str().unwrap().to_string();
            let removed = self.removed.entry(id.clone()).or_default();
            let files = record["attachments"].as_array().into_iter().flatten();
            let taken_out = files.filter(|f| f["deleted"] == true);
            removed.extend(taken_out.map(|f| f["id"].as_str().unwrap().to_string()));
            let known = table
                .get(&id)
                .map(|(_, r)| r.clone())
                .unwrap_or(Value::Null);
            let is_newer =
                server_seconds(record, "createdAt") > server_seconds(&known, "createdAt");
            let mut merged = if is_newer {
                record.clone()
            } else {
                known.clone()
            };
            // An attachment a device does not list yet is not one it took out.
            if let Some(files) = merged["attachments"].as_array().cloned() {
                let others = known["attachments"].as_array().into_iter().flatten();
                let mut all = files;
                for file in others {
                    if !all.iter().any(|f| f["id"] == file["id"]) {
                        all.push(file.clone());
                    }
                }
                all.retain(|f| !removed.contains(f["id"].as_str().unwrap()));
                merged["attachments"] = json!(all);
            }
            if merged != known {
                table.insert(id, (now, merged));
            }
        }
        let changed = table.values().filter(|(at, _)| *at > since);
        let mut synced: Vec<Value> = changed.map(|(_, r)| r.clone()).collect();
        for file in synced
            .iter_mut()
            .flat_map(|r| r["attachments"].as_array_mut())
            .flatten()
        {
            file["createdAt"] = json!("2026-08-18T10:00:00Z");
        }
        for record in synced.iter_mut() {
            let id = record["id"].as_str().unwrap().to_string();
            if let Some(files) = record["attachments"].as_array_mut() {
                files.retain(|f| self.files.contains(f["id"].as_str().unwrap()));
                record["removedAttachments"] = json!(self.removed.get(&id));
            }
        }
        json!({ "synced": synced, "serverTime": iso(now) })
    }

    /// Confirm an upload, which every device hears of like of a change.
    fn upload(&mut self, id: &str) -> Result<bool, UiError> {
        if self.removed.values().any(|gone| gone.contains(id)) {
            return Err(UiError::new("cloud.attachment_removed", "removed"));
        }
        self.clock += 1;
        let holds = |r: &Value| {
            let mut files = r["attachments"].as_array().into_iter().flatten();
            files.any(|f| f["id"] == id)
        };
        let stash = self.stashes.values_mut().find(|(_, r)| holds(r));
        let (at, _) = stash.expect("the stash has to be there first");
        *at = self.clock;
        Ok(self.files.insert(id.to_string()))
    }
}

struct Device {
    name: &'static str,
    db: Mutex<crate::db::DbManager>,
    config: Mutex<CloudConfig>,
    cloud: Arc<Mutex<Cloud>>,
    latency: Mutex<Duration>,
    _dir: tempfile::TempDir,
}

impl Device {
    fn engine(name: &'static str, cloud: &Arc<Mutex<Cloud>>) -> Arc<SyncEngine<Device>> {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::DbManager::new(&dir.path().join("test.db")).unwrap();
        let device = Device {
            name,
            db: Mutex::new(db),
            config: Mutex::new(config("pro")),
            cloud: cloud.clone(),
            latency: Mutex::new(Duration::ZERO),
            _dir: dir,
        };
        SyncEngine::new(device, Handle::current())
    }

    fn write(&self, id: &str, content: &str) {
        let stash = stash(id, content, 0);
        let origin = crate::db::WriteOrigin::LocalEdit;
        self.db
            .lock()
            .unwrap()
            .save_stash(&stash, None, origin)
            .unwrap();
    }

    /// Pretend the last edit was made a while ago; the column only knows seconds.
    fn backdate(&self, id: &str, seconds: u64) {
        let sql = "UPDATE stashes SET updated_at = updated_at - ?2 WHERE id = ?1";
        let db = self.db.lock().unwrap();
        db.conn
            .execute(sql, rusqlite::params![id, seconds])
            .unwrap();
    }

    fn stash(&self, id: &str) -> Option<StashItem> {
        let stashes = self.db.lock().unwrap().get_stashes().unwrap();
        stashes.into_iter().find(|s| s.id == id)
    }

    fn read(&self, id: &str) -> Option<String> {
        self.stash(id).map(|s| s.content)
    }

    fn files(&self, id: &str) -> Vec<String> {
        let stash = self.stash(id).expect("the stash is gone");
        stash.attachments.into_iter().map(|a| a.id).collect()
    }

    /// Save a stash with exactly these files.
    fn attach(&self, id: &str, content: &str, files: &[&str]) {
        let files = files.iter().map(|id| attachment(id, "/cache/x.png"));
        let stash = with_files(stash(id, content, 0), files.collect());
        let origin = crate::db::WriteOrigin::LocalEdit;
        self.db
            .lock()
            .unwrap()
            .save_stash(&stash, None, origin)
            .unwrap();
    }
}

/// Sync, and wait for the files that go up afterwards.
async fn sync_all(engine: &SyncEngine<Device>) {
    assert!(engine.sync().await, "{:?}", engine.status().message);
    transferred(engine).await;
}

fn sql<T>(result: rusqlite::Result<T>) -> Result<T, UiError> {
    result.map_err(|e| e.to_string().into())
}

impl SyncBackend for Device {
    fn config(&self) -> Option<CloudConfig> {
        Some(self.config.lock().unwrap().clone())
    }
    async fn save_cursor(&self, user_id: Option<String>, cursor: String) {
        self.config.lock().unwrap().advance(&user_id, cursor);
    }
    async fn refresh_account(&self) -> Result<(), UiError> {
        Ok(())
    }
    async fn device_id(&self, _: Option<String>) -> Result<String, UiError> {
        Ok(self.name.into())
    }
    async fn device_name(&self) -> String {
        self.name.into()
    }
    fn queue_everything(&self) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().queue_everything(false))
    }
    fn drop_attachments(&self, ids: &[String]) -> Result<usize, UiError> {
        sql(self.db.lock().unwrap().delete_removed_attachments(ids)).map(|(_, rows)| rows)
    }
    fn forget_uploads(&self, ids: &[String]) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().forget_uploads(ids))
    }
    fn delete_vanished(&self, stashes: &[String], contexts: &[String]) -> Result<usize, UiError> {
        sql(self.db.lock().unwrap().delete_vanished(stashes, contexts)).map(|gone| gone.len())
    }
    fn may_open_more(&self) -> bool {
        false
    }
    fn note_records(&self, unreadable: &[String], _: &[String], _: bool) -> usize {
        unreadable.len()
    }
    fn load_stashes(&self) -> Result<Vec<StashItem>, UiError> {
        sql(self.db.lock().unwrap().get_stashes_for_sync())
    }
    fn load_contexts(&self) -> Result<Vec<Context>, UiError> {
        sql(self.db.lock().unwrap().get_contexts_for_sync())
    }
    fn claim_stashes(&self) -> Result<Vec<StashItem>, UiError> {
        sql(self.db.lock().unwrap().claim_pending_stashes())
    }
    fn claim_contexts(&self) -> Result<Vec<Context>, UiError> {
        sql(self.db.lock().unwrap().claim_pending_contexts())
    }
    fn claim_positions(&self) -> Result<Vec<StashPosition>, UiError> {
        sql(self.db.lock().unwrap().claim_pending_positions())
    }
    fn removed_attachments(&self) -> Result<HashMap<String, Vec<String>>, UiError> {
        sql(self.db.lock().unwrap().removed_attachments())
    }
    fn forget_removed_attachments(&self, ids: &[String]) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().forget_removed_attachments(ids))
    }
    fn mark_stashes_synced(&self, ids: &[String]) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().mark_synced("stashes", ids))
    }
    fn mark_contexts_synced(&self, ids: &[String]) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().mark_synced("contexts", ids))
    }
    fn mark_positions_synced(&self, ids: &[String], latest: u64) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().mark_positions_synced(ids, latest))
    }
    fn import_stashes(&self, stashes: Vec<StashItem>) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().import_stashes(&stashes)).map(|_| ())
    }
    fn import_contexts(&self, contexts: Vec<Context>) -> Result<(), UiError> {
        sql(self.db.lock().unwrap().import_contexts(&contexts)).map(|_| ())
    }
    fn import_positions(
        &self,
        positions: Vec<StashPosition>,
        latest: u64,
    ) -> Result<usize, UiError> {
        sql(self.db.lock().unwrap().import_positions(&positions, latest))
    }
    async fn push_stashes(&self, payload: Value) -> Reply {
        let answer = self.cloud.lock().unwrap().exchange(false, &payload);
        let latency = *self.latency.lock().unwrap();
        sleep(latency).await;
        Ok(answer)
    }
    async fn push_contexts(&self, payload: Value) -> Reply {
        Ok(self.cloud.lock().unwrap().exchange(true, &payload))
    }
    async fn upload_attachment(&self, id: String) -> Result<bool, UiError> {
        self.cloud.lock().unwrap().upload(&id)
    }
    async fn convert_attachments(&self) -> Result<bool, UiError> {
        Ok(false)
    }
    fn connect(&self, _: RemoteListener) -> Result<(), UiError> {
        Ok(())
    }
    fn disconnect(&self) {}
    fn emit(&self, _: SyncEvent) {}
}

const NOTE: &str = "00000000-0000-4000-8000-00000000000a";

#[tokio::test(start_paused = true)]
async fn two_devices_end_up_with_the_same_stash() {
    let cloud = Arc::new(Mutex::new(Cloud::default()));
    let (a, b) = (Device::engine("a", &cloud), Device::engine("b", &cloud));

    a.backend.write(NOTE, "from a");
    a.backend.backdate(NOTE, 60);
    a.start(None).await;
    b.start(None).await;
    assert_eq!(b.backend.read(NOTE).as_deref(), Some("from a"));

    b.backend.write(NOTE, "edited on b");
    assert!(b.sync().await);
    assert!(a.sync().await);
    assert_eq!(a.backend.read(NOTE).as_deref(), Some("edited on b"));
    assert!(
        a.backend.claim_stashes().unwrap().is_empty(),
        "nothing bounces back"
    );

    b.backend
        .db
        .lock()
        .unwrap()
        .delete_stashes(&[NOTE.to_string()])
        .unwrap();
    // Within the same second as the edit, and still newer than it.
    b.sync().await;
    a.sync().await;
    assert_eq!(a.backend.read(NOTE), None);
}

const FILES: [&str; 2] = [
    "00000000-0000-4000-8000-0000000000f1",
    "00000000-0000-4000-8000-0000000000f2",
];

#[tokio::test(start_paused = true)]
async fn an_edit_made_before_a_file_arrives_does_not_take_it_out() {
    let cloud = Arc::new(Mutex::new(Cloud::default()));
    let (a, b) = (Device::engine("a", &cloud), Device::engine("b", &cloud));
    a.start(None).await;
    b.start(None).await;
    a.backend.attach(NOTE, "from a", &FILES[..1]);
    a.backend.backdate(NOTE, 60);

    // The text is there before the file is.
    assert!(a.sync().await);
    sync_all(&b).await;
    assert!(b.backend.files(NOTE).is_empty());
    b.backend.write(NOTE, "edited on b");
    transferred(&a).await;
    sync_all(&b).await;
    sync_all(&a).await;
    sync_all(&b).await;
    for device in [&a.backend, &b.backend] {
        assert_eq!(device.read(NOTE).as_deref(), Some("edited on b"));
        assert_eq!(device.files(NOTE), FILES[..1]);
    }
}

#[tokio::test(start_paused = true)]
async fn files_removed_on_two_devices_are_gone_on_both() {
    let cloud = Arc::new(Mutex::new(Cloud::default()));
    let (a, b) = (Device::engine("a", &cloud), Device::engine("b", &cloud));
    a.start(None).await;
    b.start(None).await;
    a.backend.attach(NOTE, "two files", &FILES);
    a.backend.backdate(NOTE, 60);
    sync_all(&a).await;
    sync_all(&b).await;
    assert_eq!(b.backend.files(NOTE).len(), 2);

    let remove = |device: &Device, id: &str| {
        let db = device.db.lock().unwrap();
        crate::stash_ops::remove_attachment(&db.conn, id).unwrap();
    };
    remove(&a.backend, FILES[0]);
    remove(&b.backend, FILES[1]);
    for _ in 0..2 {
        sync_all(&a).await;
        sync_all(&b).await;
    }
    assert!(a.backend.files(NOTE).is_empty());
    assert!(b.backend.files(NOTE).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_second_device_changes_nothing_by_being_linked() {
    // It sent its own empty default context as the newest there is, and its two notes.
    let cloud = Arc::new(Mutex::new(Cloud::default()));
    let a = Device::engine("a", &cloud);
    let described = |device: &Device| {
        let contexts = device.db.lock().unwrap().get_contexts().unwrap();
        let default = contexts.into_iter().find(|c| c.id == "default").unwrap();
        default.description
    };
    {
        let mut db = a.backend.db.lock().unwrap();
        let mut context = db.get_contexts().unwrap().remove(0);
        context.description = Some("Read this first".into());
        db.save_context(&context, crate::db::WriteOrigin::LocalEdit)
            .unwrap();
    }
    a.start(None).await;

    let b = Device::engine("b", &cloud);
    b.start(None).await;
    assert!(cloud.lock().unwrap().stashes.is_empty());
    assert_eq!(described(&b.backend).as_deref(), Some("Read this first"));
    a.sync().await;
    assert_eq!(described(&a.backend).as_deref(), Some("Read this first"));
}

#[tokio::test(start_paused = true)]
async fn typing_during_a_sync_is_neither_lost_nor_left_behind() {
    let cloud = Arc::new(Mutex::new(Cloud::default()));
    let (a, b) = (Device::engine("a", &cloud), Device::engine("b", &cloud));
    a.backend.write(NOTE, "first");
    a.backend.backdate(NOTE, 60);
    a.start(None).await;
    b.start(None).await;

    // b's edit is on its way to a when the user types on a.
    b.backend.write(NOTE, "from b");
    b.backend.backdate(NOTE, 30);
    b.sync().await;
    *a.backend.latency.lock().unwrap() = Duration::from_secs(5);
    let engine = a.clone();
    let running = tokio::spawn(async move { engine.sync().await });
    sleep(TICK).await;
    a.backend.write(NOTE, "typed on a");
    a.trigger();
    assert!(running.await.unwrap());
    assert_eq!(a.backend.read(NOTE).as_deref(), Some("typed on a"));

    // No further change, no notification: it goes out by itself.
    sleep(DEBOUNCE_DELAY + Duration::from_secs(6)).await;
    b.sync().await;
    assert_eq!(b.backend.read(NOTE).as_deref(), Some("typed on a"));
}
