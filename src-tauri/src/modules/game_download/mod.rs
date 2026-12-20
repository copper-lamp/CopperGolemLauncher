//! 游戏下载模块（`game-download`）：拉取 MCBE 版本清单，下载版本包并安装进开始页。
//!
//! 两个渠道：
//! - **GDK**：社区维护的版本清单（多镜像 CDN），整包是 `.msixvc`（加密 XVC），
//!   需要商店 content key 才能解包；
//! - **UWP**：内嵌版本目录 + Windows Update 临时直链，整包是 `.appx`（明文 ZIP），
//!   解密无关、但安装完的实例必须由启动链做系统松散注册才能启动。
//!
//! MSIXVC 原生格式校验与解包能力在 `msixvc` 中逐步替代旧兼容后端；UWP 的解包/注册/
//! 激活分别在 `platform::uwp::package` / `platform::uwp::deploy` / `home::uwp_launch`，跨模块说明见
//! `docs/uwp-install.md`。安装完成写 `version.json`，使版本进入「开始页」可启动项，
//! 并经事件总线广播 `version.installed`。
//!
//! 联动（经内核中介）：
//! - 订阅 `download.status`（内核全局下载队列）驱动 下载完成→安装；
//! - 持久化 `module:game-download`（下载任务→版本，支持重启续装）；
//! - 复用 `services::instance_metadata` 写版本元数据；发布 `version.installed` / `version.download_failed`。

use std::sync::Mutex;

use crate::error::KernelError;
use crate::registry::events::Subscription;
use crate::registry::modules::Module;
use crate::state::KernelContext;

pub mod import;
pub mod extractor;
pub mod installer;
pub(crate) mod install_api;
pub mod manifest;
pub mod play;
pub mod meta_bridge;
pub mod uwp_catalog;
pub mod uwp_source;
#[cfg(test)]
mod real_package_check;
#[cfg(test)]
mod uwp_live;

use installer::Ctx;

/// 模块唯一标识。
pub const MODULE_ID: &str = "game-download";

/// 游戏下载模块实例。
pub struct GameDownloadModule {
    /// 事件订阅句柄（stop 时退订）。
    subs: Mutex<Vec<Subscription>>,

}

impl Default for GameDownloadModule {
    fn default() -> Self {
        Self::new()
    }
}

impl GameDownloadModule {
    pub fn new() -> Self {
        Self {
            subs: Mutex::new(Vec::new()),
        }
    }
}

impl Module for GameDownloadModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    /// 内置模块无独立版本事实源，跟随内核 crate 版本发布（见 cgl-libs.md 3.5 G2）。
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn init(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        // 数据库 schema（下载任务→版本）。
        kernel
            .db()
            .migrate_scope("module:game-download", installer::MIGRATIONS)?;

        // i18n：注册模块语言包（源在前端同模块目录）。
        kernel.i18n().register_module_pack(
            "game-download",
            "zh-CN",
            serde_json::from_str(include_str!(
                "../../../../frontend/src/modules/game-download/locales/zh-CN.json"
            ))?,
        )?;
        kernel.i18n().register_module_pack(
            "game-download",
            "en-US",
            serde_json::from_str(include_str!(
                "../../../../frontend/src/modules/game-download/locales/en-US.json"
            ))?,
        )?;

        // 订阅：全局下载队列状态 → 驱动 下载完成→安装 / 失败落库。
        let ctx = Ctx::from_kernel(kernel);
        let sub = kernel.events().subscribe("download.status", move |_name, payload| {
            installer::handle_status(&ctx, payload);
        });
        *self.subs.lock().unwrap() = vec![sub];

        Ok(())
    }

    fn start(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        let ctx = Ctx::from_kernel(kernel);

        // 缓存目录（下载 / Store 授权缓存）。用带路径的探测而不是裸 `create_dir_all(..)?`：
        // 后者在「目录存在但不可写」时会直接成功，把故障推迟到首次落盘，并以不带任何
        // 路径的 `os error 5` 暴露在下载界面上。
        crate::services::paths::ensure_writable_dir(&ctx.cache_home(), "下载缓存")?;
        crate::services::paths::ensure_writable_dir(&ctx.store_key_dir(), "商店授权缓存")?;

        // 生效中的版本根（可能是 `game.directory` 自定义根）。这里**只探测不中断启动**：
        // 版本根不可用不该让整个启动器打不开，但必须留痕——否则它会以一句裸
        // `os error 5` 出现在下载按钮上，用户既看不到路径也不知道去哪改。
        match kernel.paths().ensure_versions_root(kernel.settings()) {
            Ok(root) => {
                let downloads = root.join(installer::DOWNLOAD_SUBDIR);
                if let Err(e) = crate::services::paths::ensure_writable_dir(&downloads, "下载暂存") {
                    log::warn!("[game-download] 整包暂存目录不可用: {e}");
                }
            }
            Err(e) => log::warn!("[game-download] 版本根目录不可用: {e}"),
        }

        // 续装/续传不再随启动自动执行：GB 级包的校验与续传会阻塞启动，
        // 改为用户在下载中心手动点「重试/安装」触发。
        log::info!("[game-download] 自动续装已关闭，等待用户手动触发");
        // 只做过期整包清理：纯目录 mtime 扫描，不做哈希，开销可忽略。
        installer::cleanup_expired_packages(&ctx);
        Ok(())
    }

    fn stop(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        for sub in self.subs.lock().unwrap().drain(..) {
            kernel.events().unsubscribe(sub);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_id_stable() {
        assert_eq!(GameDownloadModule::new().id(), "game-download");
    }
}
#[cfg(any(target_os = "android", test))]
pub mod android_instance_backup;
