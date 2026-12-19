//! Shared loader workspace recovery and error mapping.

use std::path::Path;

use crate::error::KernelError;

use super::lip_engine::{self as lip, LipError};

pub(crate) fn map_lip(error: LipError) -> KernelError {
    match error {
        LipError::WorkspaceLocked => {
            KernelError::Conflict("loader_workspace_busy: 实例加载器正被其它操作占用".into())
        }
        LipError::InvalidWorkspace => {
            KernelError::InvalidArgument("loader_workspace_invalid: 实例目录不可用".into())
        }
        LipError::Cancelled => KernelError::Cancelled("加载器操作已取消".into()),
        LipError::Unsupported(message) => KernelError::InvalidArgument(message),
        other => KernelError::Module(format!("loader: {other}")),
    }
}

/// 启动前恢复：未完成的 journal 不处理会让游戏加载到一半的文件。
///
/// 失败必须阻止启动：这时的 `mods/` 可能是半套文件，继续只会得到更难诊断的崩溃。
pub(crate) fn recover_before_launch(dir: &Path) -> Result<(), KernelError> {
    if !lip::workspace::has_pending(dir) {
        return Ok(());
    }
    lip::workspace::recover_pending(dir).map_err(map_lip)?;
    log::info!("[loader] 实例 `{}` 已恢复中断的加载器操作", dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_recovery_leaves_clean_workspaces_alone_and_clears_pending_journal() {
        let root = tempfile::tempdir().unwrap();
        let lip_dir = root.path().join(".lip");
        recover_before_launch(root.path()).unwrap();
        assert!(!lip_dir.exists());

        std::fs::create_dir(&lip_dir).unwrap();
        let journal = lip_dir.join("journal");
        std::fs::write(&journal, b"").unwrap();
        let retained = root.path().join("untouched.txt");
        std::fs::write(&retained, b"keep").unwrap();
        assert!(lip::workspace::has_pending(root.path()));
        recover_before_launch(root.path()).unwrap();
        assert!(!journal.exists());
        assert_eq!(std::fs::read(retained).unwrap(), b"keep");
    }
}
