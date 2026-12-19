//! Game installation port for composite workflows (market and file BePack installation).
//!
//! This port submits to the same installation queue as Games. Queue synchronization
//! and installer dependencies stay private to the game download implementation.

use std::path::{Path, PathBuf};

use crate::{error::KernelError, state::KernelContext};

use super::installer;
pub(crate) use super::installer::human_bytes;

pub(crate) struct InstallSession(installer::Ctx);

impl InstallSession {
    pub(crate) fn new(kernel: &KernelContext) -> Self {
        Self(installer::Ctx::from_kernel(kernel))
    }

    pub(crate) fn check_name(&self, raw: &str) -> installer::InstanceCheck {
        installer::check_instance_name(&self.0, raw)
    }

    pub(crate) async fn resolve_version(&self, version: &str) -> Result<String, KernelError> {
        installer::resolve_game_version_id(&self.0, version).await
    }

    pub(crate) fn install_dir(&self, instance: &str) -> PathBuf {
        self.0.install_dir(instance)
    }

    pub(crate) async fn enqueue(&self, version: &str, instance: &str, loader: Option<&str>) -> Result<u64, KernelError> {
        installer::enqueue(&self.0, version, instance, loader).await
    }

    pub(crate) fn instance_state(&self, instance: &str) -> Result<Option<(String, Option<String>)>, KernelError> {
        installer::instance_state(&self.0, instance)
    }

    pub(crate) fn mark_interrupted(&self, instance: &str) -> Result<(), KernelError> {
        installer::mark_instance_failed(&self.0, instance, "retry after interruption")
    }

    pub(crate) fn install_progress(&self, instance: &str) -> Option<(String, f64, Option<String>)> {
        installer::install_progress(&self.0, instance)
    }

    pub(crate) fn download_progress(&self, task: u64) -> Option<f64> {
        installer::task_phase(&self.0, task).map(|(phase, _)| phase.unwrap_or(0.0))
    }

    pub(crate) async fn install_loader(&self, dir: &Path, version: &str, instance: &str) -> Result<(), KernelError> {
        installer::install_bepack_loader(&self.0, dir, version, instance).await
    }
}

pub(crate) fn abort(kernel: &KernelContext, instance: &str) {
    kernel.game_install().abort(instance);
}
