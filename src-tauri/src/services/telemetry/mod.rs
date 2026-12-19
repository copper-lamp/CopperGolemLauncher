//! Internal launcher telemetry. Producers never perform disk or network I/O.
mod outbox;
mod posthog;

use outbox::Outbox;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub(crate) const ENABLED: &str = "privacy.usage_analytics_enabled";
pub(crate) const NOTICE: &str = "privacy.usage_analytics_notice_seen";
pub(crate) const EPOCH: &str = "internal.telemetry_epoch";
const CHECKPOINT: Duration = Duration::from_secs(60);
const FIRST_UPLOAD: Duration = Duration::from_secs(120);
const NEXT_UPLOAD: Duration = Duration::from_secs(6 * 3600);
const HOUR_MS: i64 = 3_600_000;
const ERROR_BUFFER: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Policy {
    pub epoch: Option<String>,
    pub changed_at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum ErrorCode {
    GameDownloadFailed,
    GameInstallFailed,
    GameLaunchFailed,
    GameLaunchNetwork,
    GameLaunchIo,
    AccountLoginFailed,
    AccountLoginNetwork,
}

#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    timestamp_ms: i64,
    platform: String,
    app_version: String,
    #[serde(flatten)]
    kind: Kind,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Kind {
    Runtime {
        duration_ms: i64,
    },
    Error {
        code: ErrorCode,
        #[serde(default = "one")]
        count: u64,
    },
}

fn one() -> u64 {
    1
}

impl Kind {
    fn merge(&mut self, other: Self) -> bool {
        match (self, other) {
            (Self::Runtime { duration_ms }, Self::Runtime { duration_ms: next }) => {
                *duration_ms = duration_ms.saturating_add(next).min(HOUR_MS);
                true
            }
            (
                Self::Error { code, count },
                Self::Error {
                    code: next,
                    count: extra,
                },
            ) if *code == next => {
                *count = count.saturating_add(extra);
                true
            }
            _ => false,
        }
    }
}

struct Input {
    enabled: AtomicBool,
    errors: mpsc::Sender<(Instant, ErrorCode)>,
    policy: watch::Sender<Policy>,
    exit: watch::Sender<Option<Instant>>,
}

static INPUT: OnceLock<Input> = OnceLock::new();

pub(crate) fn update_policy(policy: Policy) {
    if let Some(input) = INPUT.get() {
        if input.exit.borrow().is_some() {
            return;
        }
        input.enabled.store(false, Ordering::Release);
        let enabled = policy.epoch.is_some();
        input.policy.send_if_modified(|previous| {
            if previous.epoch == policy.epoch {
                return false;
            }
            *previous = policy;
            true
        });
        input.enabled.store(enabled, Ordering::Release);
    }
}

pub(crate) fn try_report_error(code: ErrorCode) {
    if let Some(input) = INPUT.get() {
        if input.enabled.load(Ordering::Acquire) {
            let _ = input.errors.try_send((Instant::now(), code));
        }
    }
}

pub(crate) fn stop() {
    if let Some(input) = INPUT.get() {
        input.enabled.store(false, Ordering::Release);
        input.exit.send_replace(Some(Instant::now()));
    }
}

fn android_production_telemetry() -> bool {
    cfg!(target_os = "android")
        && option_env!("COPPER_ANDROID_PRODUCTION_TELEMETRY") == Some("true")
}

pub(crate) fn start(dir: PathBuf, boot: Instant, wall_ms: i64, current: Policy) {
    if cfg!(test) || (cfg!(debug_assertions) && !android_production_telemetry()) {
        return;
    }
    let Some(transport) = posthog::Transport::new() else {
        return;
    };
    let (errors_tx, errors) = mpsc::channel(ERROR_BUFFER);
    let enabled = current.epoch.is_some();
    let (policy_tx, policy) = watch::channel(current);
    let (exit_tx, exit) = watch::channel(None);
    if INPUT
        .set(Input {
            enabled: AtomicBool::new(enabled),
            errors: errors_tx,
            policy: policy_tx,
            exit: exit_tx,
        })
        .is_ok()
    {
        tauri::async_runtime::spawn(async move {
            Worker {
                db: None,
                path: dir.join("telemetry.sqlite3"),
                transport,
                boot,
                wall_ms,
            }
            .run(policy, exit, errors)
            .await;
        });
    }
}

pub(crate) fn wall_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn record(timestamp_ms: i64, kind: Kind) -> Record {
    Record {
        id: Uuid::new_v4().to_string(),
        timestamp_ms,
        platform: std::env::consts::OS.into(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        kind,
    }
}

fn split_runtime(mut from: i64, until: i64) -> impl Iterator<Item = (i64, i64)> {
    std::iter::from_fn(move || {
        if from >= until {
            return None;
        }
        let end = until.min((from.div_euclid(HOUR_MS) + 1) * HOUR_MS);
        let segment = (from, end - from);
        from = end;
        Some(segment)
    })
}

struct Worker {
    db: Option<Outbox>,
    path: PathBuf,
    transport: posthog::Transport,
    boot: Instant,
    wall_ms: i64,
}

impl Worker {
    fn stamp(&self, at: Instant) -> i64 {
        self.wall_ms + at.saturating_duration_since(self.boot).as_millis() as i64
    }

    async fn db<T: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut Outbox) -> rusqlite::Result<T> + Send + 'static,
    ) -> Option<T> {
        let path = self.path.clone();
        let db = self.db.take();
        let (db, result) = tokio::task::spawn_blocking(move || {
            let mut db = db.or_else(|| Outbox::open(&path).ok());
            let result = db.as_mut().and_then(|db| f(db).ok());
            (db, result)
        })
        .await
        .ok()?;
        self.db = db;
        result
    }

    async fn checkpoint(
        &mut self,
        epoch: &str,
        from: Instant,
        until: Instant,
        errors: &mut BTreeMap<(i64, ErrorCode), u64>,
    ) {
        let (start, end) = (self.stamp(from), self.stamp(until));
        let epoch = epoch.to_owned();
        let errors = std::mem::take(errors);
        let _ = self
            .db(move |db| {
                db.push_batch(
                    &epoch,
                    split_runtime(start, end)
                        .map(|(at, duration_ms)| record(at, Kind::Runtime { duration_ms }))
                        .chain(
                            errors
                                .into_iter()
                                .map(|((at, code), count)| record(at, Kind::Error { code, count })),
                        ),
                )
            })
            .await;
    }

    fn accumulate_error(
        &self,
        captured: &mut BTreeMap<(i64, ErrorCode), u64>,
        changed_at: Instant,
        at: Instant,
        code: ErrorCode,
    ) {
        if at >= changed_at {
            let hour = self.stamp(at).div_euclid(HOUR_MS) * HOUR_MS;
            let count = captured.entry((hour, code)).or_default();
            *count = count.saturating_add(1);
        }
    }

    async fn run(
        mut self,
        mut policy: watch::Receiver<Policy>,
        mut exit: watch::Receiver<Option<Instant>>,
        mut errors: mpsc::Receiver<(Instant, ErrorCode)>,
    ) {
        let mut next_upload = tokio::time::Instant::now() + FIRST_UPLOAD;
        loop {
            let current = policy.borrow_and_update().clone();
            if exit.borrow().is_some() {
                return;
            }
            let Some(epoch) = current.epoch else {
                // Don't create an outbox for an install that has never been enabled.
                if self.db.is_some() || tokio::fs::try_exists(&self.path).await.unwrap_or(false) {
                    let _ = self.db(|db| db.purge(None)).await;
                }
                if exit.has_changed().unwrap_or(true) {
                    return;
                }
                tokio::select! { _ = policy.changed() => continue, _ = exit.changed() => return }
            };
            let epoch_for_purge = epoch.clone();
            let _ = self.db(move |db| db.purge(Some(&epoch_for_purge))).await;
            let mut from = current.changed_at;
            let mut captured = BTreeMap::new();
            let mut next_checkpoint = tokio::time::Instant::now() + CHECKPOINT;
            loop {
                tokio::select! {
                    biased;
                    _ = policy.changed() => break,
                    _ = exit.changed() => {
                        let stop = *exit.borrow();
                        if let Some(at) = stop { self.checkpoint(&epoch, from, at, &mut captured).await; }
                        return;
                    }
                    _ = tokio::time::sleep_until(next_checkpoint) => {
                        let at = Instant::now();
                        self.checkpoint(&epoch, from, at, &mut captured).await;
                        from = at;
                        next_checkpoint = tokio::time::Instant::now() + CHECKPOINT;
                    }
                    _ = tokio::time::sleep_until(next_upload) => {
                        next_upload = tokio::time::Instant::now() + NEXT_UPLOAD;
                        let at = Instant::now();
                        for _ in 0..ERROR_BUFFER {
                            let Ok((reported_at, code)) = errors.try_recv() else { break };
                            self.accumulate_error(&mut captured, current.changed_at, reported_at, code);
                        }
                        self.checkpoint(&epoch, from, at, &mut captured).await;
                        from = at;
                        self.upload(&epoch, &mut policy, &mut exit).await;
                    }
                    Some((at, code)) = errors.recv() => {
                        self.accumulate_error(&mut captured, current.changed_at, at, code);
                    }
                }
                // Upload may have received a changes notification while the request was in-flight.
                if policy.borrow().epoch.as_deref() != Some(&epoch) {
                    break;
                }
                let stopped = *exit.borrow();
                if let Some(at) = stopped {
                    self.checkpoint(&epoch, from, at, &mut captured).await;
                    return;
                }
            }
        }
    }

    async fn upload(
        &mut self,
        epoch: &str,
        policy: &mut watch::Receiver<Policy>,
        exit: &mut watch::Receiver<Option<Instant>>,
    ) {
        let key = epoch.to_owned();
        let reserved_at = wall_now();
        let Some(Some(mut batch)) = self.db(move |db| db.take_batch(&key, reserved_at)).await
        else {
            return;
        };
        if policy.borrow().epoch.as_deref() != Some(epoch)
            || exit.borrow().is_some()
            || outbox::beijing_day(reserved_at) != outbox::beijing_day(wall_now())
        {
            return;
        }
        let result = tokio::select! {
            biased;
            _ = policy.changed() => return,
            _ = exit.changed() => return,
            result = self.transport.send(&mut batch) => result,
        };
        let _ = self.db(move |db| db.complete(&batch, result)).await;
    }
}

#[cfg(test)]
mod tests;
