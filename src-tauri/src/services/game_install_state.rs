//! Per-kernel coordination for Windows game installation and Play APK import.

use std::collections::{HashMap, HashSet};
use std::sync::{atomic::AtomicBool, Arc, Mutex};

use super::lip_engine::Cancel;

#[derive(Default)]
pub(crate) struct GameInstallState {
    pub(crate) batch: tokio::sync::Mutex<()>,
    pub(crate) play: tokio::sync::Mutex<()>,
    /// Created only when installation actually needs online Store authorization.
    pub(crate) store_http: tokio::sync::OnceCell<reqwest::Client>,
    pub(crate) pack_cancels: Mutex<HashMap<i64, Arc<AtomicBool>>>,
    pub(crate) loader_cancels: Mutex<HashMap<i64, Cancel>>,
    aborted: Mutex<HashSet<String>>,
    progress: Mutex<HashMap<String, Progress>>,
}

#[derive(Default)]
struct Progress {
    stage: usize,
    fraction: f64,
    detail: Option<String>,
}

impl GameInstallState {
    pub(crate) fn abort(&self, instance: &str) {
        self.aborted.lock().unwrap_or_else(|e| e.into_inner()).insert(instance.to_owned());
    }

    pub(crate) fn is_aborted(&self, instance: &str) -> bool {
        self.aborted.lock().unwrap_or_else(|e| e.into_inner()).contains(instance)
    }

    pub(crate) fn clear_abort(&self, instance: &str) {
        self.aborted.lock().unwrap_or_else(|e| e.into_inner()).remove(instance);
    }

    pub(crate) fn report(&self, instance: &str, stage: usize, fraction: f64, detail: Option<&str>) {
        let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let current = progress.entry(instance.to_owned()).or_default();
        current.stage = stage;
        current.fraction = fraction;
        if let Some(detail) = detail {
            current.detail = Some(detail.to_owned());
        }
    }

    pub(crate) fn progress(&self, instance: &str) -> Option<(usize, f64, Option<String>)> {
        let progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let current = progress.get(instance)?;
        Some((current.stage, current.fraction, current.detail.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordination_is_shared_within_one_kernel_and_isolated_between_kernels() {
        let first = Arc::new(GameInstallState::default());
        let same = Arc::clone(&first);
        let other = GameInstallState::default();
        assert!(first.store_http.get().is_none());
        assert!(std::ptr::eq(&first.store_http, &same.store_http));
        assert!(!std::ptr::eq(&first.store_http, &other.store_http));
        let _batch = first.batch.try_lock().unwrap();
        assert!(same.batch.try_lock().is_err());
        assert!(other.batch.try_lock().is_ok());
        let _play = first.play.try_lock().unwrap();
        assert!(same.play.try_lock().is_err());
        assert!(other.play.try_lock().is_ok());

        first.abort("same-name");
        first.report("same-name", 4, 0.25, Some("loader"));
        same.report("same-name", 4, 0.5, None);
        assert!(same.is_aborted("same-name"));
        assert!(!other.is_aborted("same-name"));
        assert_eq!(same.progress("same-name"), Some((4, 0.5, Some("loader".into()))));
        assert_eq!(other.progress("same-name"), None);
        same.clear_abort("same-name");
        assert!(!first.is_aborted("same-name"));
    }
}
