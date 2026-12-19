//! Artifact selection used by the desktop Helper loader.

use std::path::{Path, PathBuf};

use crate::error::KernelError;
use super::manifest::ModuleManifest;

/// 在模块目录的 `backend/` 子目录定位当前平台的动态库。
///
/// 匹配策略：优先命中清单声明的产物主干（`BackendSpec::artifact_stem`），
/// 否则回退到该目录下第一个扩展名匹配的文件。找不到则报错，不做猜测。
pub(crate) fn resolve_artifact(
    module_dir: &Path,
    manifest: &ModuleManifest,
) -> Result<PathBuf, KernelError> {
    let backend_dir = module_dir.join("backend");
    let ext = std::env::consts::DLL_EXTENSION;

    let entries = std::fs::read_dir(&backend_dir).map_err(|e| {
        KernelError::Module(format!("模块后端目录不可读 {}: {e}", backend_dir.display()))
    })?;

    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some(ext))
        .collect();

    if candidates.is_empty() {
        return Err(KernelError::Module(format!(
            "模块后端目录中找不到 .{ext} 动态库: {}",
            backend_dir.display()
        )));
    }
    candidates.sort();

    // 优先用清单声明的主干定位产物（跨平台构建产物扩展名不同，主干稳定）。
    if let Some(stem) = manifest.backend.as_ref().and_then(|backend| backend.artifact_stem()) {
        if let Some(hit) = candidates.iter().find(|p| {
            p.file_stem().and_then(|s| s.to_str()) == Some(stem.as_str())
        }) {
            return Ok(hit.clone());
        }
    }

    Ok(candidates.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::manifest::ModuleManifest;

    const SAMPLE: &str = r#"{
      "schema_version": "1",
      "id": "copper-lamp.demo-tools",
      "i18n_namespace": "demo-tools",
      "display_name": "示例工具",
      "description": "示例模块",
      "author": { "name": "copper-lamp", "url": "https://github.com/copper-lamp" },
      "license": "MIT",
      "version": "0.1.0",
      "platforms": ["windows-x86_64", "android-arm64", "linux-x86_64", "windows-aarch64"],
      "launcher": { "min": "0.1.0", "max": null },
      "api_version": 1,
      "backend": {
        "crate": "copper-module-demo",
        "entry": "copper_module_demo::DemoModule",
        "artifact_glob": "target/release/copper_module_demo.dll"
      },
      "frontend": { "dist": "frontend/dist", "register": "register.js" },
      "permissions": [],
      "icon": "assets/icon.svg",
      "category": "utility"
    }"#;

    fn temp_module_dir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cgl-dylib-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("backend")).unwrap();
        dir
    }

    fn manifest() -> ModuleManifest {
        ModuleManifest::parse(SAMPLE.as_bytes()).unwrap()
    }

    #[test]
    fn resolve_artifact_prefers_declared_stem() {
        let dir = temp_module_dir("stem");
        let ext = std::env::consts::DLL_EXTENSION;
        // 放一个"干扰"产物与一个清单声明的主干产物。
        std::fs::write(dir.join("backend").join(format!("other.{ext}")), b"x").unwrap();
        let declared = dir
            .join("backend")
            .join(format!("copper_module_demo.{ext}"));
        std::fs::write(&declared, b"y").unwrap();

        let found = resolve_artifact(&dir, &manifest()).unwrap();
        assert_eq!(found, declared, "必须命中清单声明的主干");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_artifact_falls_back_and_errors_cleanly() {
        let dir = temp_module_dir("fallback");
        let ext = std::env::consts::DLL_EXTENSION;

        // 未命中声明主干时回退到唯一候选。
        let only = dir.join("backend").join(format!("whatever.{ext}"));
        std::fs::write(&only, b"z").unwrap();
        assert_eq!(resolve_artifact(&dir, &manifest()).unwrap(), only);

        // 无任何候选时明确报错。
        let empty = temp_module_dir("empty");
        assert!(resolve_artifact(&empty, &manifest()).is_err());

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }
}
