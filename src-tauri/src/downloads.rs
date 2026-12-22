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

//! Fetches the bytes of attachments this device only knows by name.
//!
//! An attachment synced from another device arrives with an empty `file_path`: the row is
//! real, the file is not. Rather than hold up the sync for what could be many large
//! downloads, it hands their ids over here and they are fetched in the background.
//!
//! What the user is actually looking at should not wait behind a backlog, so asking for an
//! attachment moves it to the front. Like the sync engine this knows nothing of Tauri; what
//! it needs from outside goes through [`Fetcher`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde::Serialize;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::state::lock_or_recover;
use crate::uierror::UiError;

/// How many downloads run at once. Small, so one that was asked for starts promptly.
const MAX_CONCURRENT: usize = 2;

/// First retry delay after a failed download; doubles with each further failure.
const RETRY_BASE: Duration = Duration::from_secs(30);

/// Ceiling on the retry delay, so a broken attachment settles into a slow poll.
const RETRY_MAX: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Queued,
    Downloading,
    Error,
    Ready,
}

/// Where one attachment is at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadUpdate {
    pub id: String,
    pub state: DownloadState,
    /// Where the file is, once it is `ready`.
    pub path: Option<String>,
}

impl DownloadUpdate {
    fn new(id: &str, state: DownloadState) -> Self {
        Self {
            id: id.to_string(),
            state,
            path: None,
        }
    }
}

pub trait Fetcher: Send + Sync + 'static {
    /// Bring the file here and return its path. Returns at once for one that already is.
    fn fetch(&self, id: String) -> impl Future<Output = Result<String, UiError>> + Send;
    fn report(&self, update: DownloadUpdate);
}

type Answer = Result<String, UiError>;

struct Failure {
    count: u32,
    retry_at: Instant,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<String>,
    active: HashSet<String>,
    /// Attachments whose last download failed.
    failed: HashMap<String, Failure>,
    /// Who is waiting for an attachment they asked for.
    requests: HashMap<String, Vec<oneshot::Sender<Answer>>>,
}

pub struct Downloads<F: Fetcher> {
    fetcher: F,
    runtime: Handle,
    me: Weak<Self>,
    queue: Mutex<Queue>,
}

impl<F: Fetcher> Downloads<F> {
    pub fn new(fetcher: F, runtime: Handle) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            fetcher,
            runtime,
            me: me.clone(),
            queue: Mutex::new(Queue::default()),
        })
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        lock_or_recover(&self.queue)
    }

    /// Everything that is not simply done, for an interface that has just opened.
    pub fn snapshot(&self) -> Vec<DownloadUpdate> {
        let queue = self.queue();
        let of = |state| move |id: &String| DownloadUpdate::new(id, state);
        let waiting = queue.waiting.iter().map(of(DownloadState::Queued));
        let active = queue.active.iter().map(of(DownloadState::Downloading));
        let failed = queue
            .failed
            .keys()
            .filter(|id| !queue.active.contains(*id) && !queue.waiting.contains(id))
            .map(of(DownloadState::Error));
        waiting.chain(active).chain(failed).collect()
    }

    /// Fetch these when there is time. Ignores what is already on its way.
    pub fn enqueue(&self, ids: Vec<String>) {
        let now = Instant::now();
        let mut added = Vec::new();
        {
            let mut queue = self.queue();
            for id in ids {
                // A failure is not permanent, or one offline moment would leave these
                // attachments missing until the app restarts. It only has to wait its turn,
                // longer each time, so a broken one is not hammered.
                let too_soon = queue.failed.get(&id).is_some_and(|f| now < f.retry_at);
                if too_soon || queue.active.contains(&id) || queue.waiting.contains(&id) {
                    continue;
                }
                queue.waiting.push_back(id.clone());
                added.push(id);
            }
        }
        for id in added {
            self.fetcher
                .report(DownloadUpdate::new(&id, DownloadState::Queued));
        }
        self.drain();
    }

    /// Fetch this one next, and return its path once it is here.
    pub async fn request(&self, id: String) -> Answer {
        let (tell, told) = oneshot::channel();
        let is_new = {
            let mut queue = self.queue();
            // The user is waiting for it, so neither the delay nor its history count.
            queue.failed.remove(&id);
            queue.requests.entry(id.clone()).or_default().push(tell);

            let place = queue.waiting.iter().position(|waiting| *waiting == id);
            if let Some(place) = place {
                queue.waiting.remove(place);
            }
            let active = queue.active.contains(&id);
            if !active {
                queue.waiting.push_front(id.clone());
            }
            place.is_none() && !active
        };
        if is_new {
            self.fetcher
                .report(DownloadUpdate::new(&id, DownloadState::Queued));
        }
        self.drain();
        told.await
            .unwrap_or_else(|_| Err("The download was abandoned".into()))
    }

    /// Start downloads up to the limit.
    fn drain(&self) {
        loop {
            let id = {
                let mut queue = self.queue();
                if queue.active.len() >= MAX_CONCURRENT {
                    return;
                }
                let Some(id) = queue.waiting.pop_front() else {
                    return;
                };
                queue.active.insert(id.clone());
                id
            };
            self.fetcher
                .report(DownloadUpdate::new(&id, DownloadState::Downloading));
            if let Some(me) = self.me.upgrade() {
                self.runtime.spawn(async move { me.run(id).await });
            }
        }
    }

    async fn run(self: Arc<Self>, id: String) {
        // In a task of its own, so that a panic in there is an error here. Left to unwind, it
        // would keep its place among the two that may run for good.
        let fetching = {
            let (me, id) = (self.clone(), id.clone());
            self.runtime
                .spawn(async move { me.fetcher.fetch(id).await })
        };
        let answer = fetching
            .await
            .unwrap_or_else(|e| Err(format!("The download failed: {}", e).into()));

        let mut update = DownloadUpdate::new(&id, DownloadState::Ready);
        let waiting = {
            let mut queue = self.queue();
            queue.active.remove(&id);
            match &answer {
                Ok(path) => {
                    queue.failed.remove(&id);
                    update.path = Some(path.clone());
                }
                Err(e) => {
                    log::warn!("[Attachment] Download failed for {}: {}", id, e);
                    let count = queue.failed.get(&id).map_or(0, |f| f.count) + 1;
                    let retry_at = Instant::now() + retry_delay(count);
                    queue.failed.insert(id.clone(), Failure { count, retry_at });
                    update.state = DownloadState::Error;
                }
            }
            queue.requests.remove(&id).unwrap_or_default()
        };
        self.fetcher.report(update);
        for tell in waiting {
            // Whoever asked may have stopped listening.
            let _ = tell.send(answer.clone());
        }
        self.drain();
    }
}

fn retry_delay(failures: u32) -> Duration {
    RETRY_BASE
        .saturating_mul(2u32.saturating_pow(failures.saturating_sub(1)))
        .min(RETRY_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::sleep;

    /// Takes a second per file, and fails the first `failures` times.
    #[derive(Default)]
    struct Net {
        failures: u32,
        started: Vec<String>,
        updates: Vec<DownloadUpdate>,
    }

    struct Fake(Arc<Mutex<Net>>);

    impl Fetcher for Fake {
        async fn fetch(&self, id: String) -> Answer {
            let fails = {
                let mut net = self.0.lock().unwrap();
                net.started.push(id.clone());
                let fails = net.failures > 0;
                net.failures = net.failures.saturating_sub(1);
                fails
            };
            sleep(Duration::from_secs(1)).await;
            assert_ne!(id, "panics");
            match fails {
                true => Err("offline".into()),
                false => Ok(format!("/cache/{}", id)),
            }
        }
        fn report(&self, update: DownloadUpdate) {
            self.0.lock().unwrap().updates.push(update);
        }
    }

    fn setup(failures: u32) -> (Arc<Downloads<Fake>>, Arc<Mutex<Net>>) {
        let net = Arc::new(Mutex::new(Net {
            failures,
            ..Net::default()
        }));
        (Downloads::new(Fake(net.clone()), Handle::current()), net)
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    fn started(net: &Mutex<Net>) -> Vec<String> {
        net.lock().unwrap().started.clone()
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_user_opens_goes_before_the_backlog() {
        let (downloads, net) = setup(0);
        downloads.enqueue(ids(&["b0", "b1", "b2", "b3"]));
        let path = downloads.request("b3".into()).await.unwrap();
        assert_eq!(path, "/cache/b3");
        assert_eq!(started(&net)[..3], ids(&["b0", "b1", "b3"]));
    }

    #[tokio::test(start_paused = true)]
    async fn only_two_run_at_once_and_all_get_done() {
        let (downloads, net) = setup(0);
        downloads.enqueue(ids(&["a", "b", "c", "d", "e"]));
        sleep(Duration::from_millis(500)).await;
        assert_eq!(started(&net).len(), 2);
        sleep(Duration::from_secs(3)).await;
        assert_eq!(started(&net).len(), 5);
        assert!(downloads.snapshot().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_one_is_fetched_once() {
        let (downloads, net) = setup(0);
        downloads.enqueue(ids(&["a", "a"]));
        downloads.enqueue(ids(&["a"]));
        let both = tokio::join!(downloads.request("a".into()), downloads.request("a".into()));
        assert!(both.0.is_ok() && both.1.is_ok());
        assert_eq!(started(&net).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_waits_before_the_next_sync_may_retry_it() {
        let (downloads, net) = setup(1);
        downloads.enqueue(ids(&["a"]));
        sleep(Duration::from_secs(2)).await;
        assert_eq!(
            downloads.snapshot(),
            [DownloadUpdate::new("a", DownloadState::Error)]
        );

        downloads.enqueue(ids(&["a"]));
        sleep(Duration::from_secs(2)).await;
        assert_eq!(started(&net).len(), 1, "too soon");

        sleep(RETRY_BASE).await;
        downloads.enqueue(ids(&["a"]));
        sleep(Duration::from_secs(2)).await;
        let last = net.lock().unwrap().updates.last().cloned().unwrap();
        assert_eq!(last.path.as_deref(), Some("/cache/a"));
    }

    #[tokio::test(start_paused = true)]
    async fn asking_for_it_does_not_wait() {
        let (downloads, _) = setup(1);
        let failed = downloads.request("a".into()).await;
        assert_eq!(failed.unwrap_err().message, "offline");
        assert!(downloads.request("a".into()).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_crash_does_not_block_the_queue() {
        let (downloads, _) = setup(0);
        for _ in 0..3 {
            assert!(downloads.request("panics".into()).await.is_err());
        }
        assert!(downloads.request("a".into()).await.is_ok());
    }

    #[test]
    fn retries_back_off_to_a_limit() {
        let seconds = [1, 2, 3, 6, 40].map(|n| retry_delay(n).as_secs());
        assert_eq!(seconds, [30, 60, 120, 900, 900]);
    }
}
