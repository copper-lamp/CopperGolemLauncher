//! Android 实例启动：复用原有 Java 宿主交接，不进入桌面进程监控。

use crate::error::KernelError;

use super::{LaunchBackend, LaunchRequest, quick_play::android_activation_uri};

pub(super) struct AndroidLauncher;

impl LaunchBackend for AndroidLauncher {
    fn launch(&self, request: LaunchRequest<'_>) -> Result<(), KernelError> {
        // Android 运行状态由宿主处理；不使用 Windows 的路径级重复启动检查。
        let LaunchRequest {
            ctx,
            name,
            dir,
            meta,
            quick_play,
            ..
        } = request;
        if meta.mode.as_deref() == Some("client") {
            return Err(KernelError::InvalidArgument(
                "客户端注入仅支持 Windows".into(),
            ));
        }
        let android = meta.android.as_ref().ok_or_else(|| {
            KernelError::InvalidArgument("Android 不支持启动非 Android 游戏实例".into())
        })?;
        let base = crate::services::android_package::base_apk_path(dir);
        if !base.is_file() {
            return Err(KernelError::InvalidArgument(format!(
                "实例 `{name}` 缺少 {}",
                crate::services::android_package::BASE_APK
            )));
        }
        // 加载器中断恢复：未完成的 journal 会留下半套 mods 文件，必须在进入游戏前处理。
        crate::services::loader_recovery::recover_before_launch(dir)?;
        // 启动器账号登录：先把当前账户的 XAL 凭证写到游戏可读目录。
        // 关闭开关时只移除接管标记，不影响游戏自身的登录数据。
        if let Some(account) = ctx.account.as_ref() {
            let enabled = ctx
                .settings
                .get::<bool>("launch.use_launcher_account")
                .unwrap_or(true);
            ctx.runtime.block_on(account.prepare_launch(enabled))?;
        }

        let activation = quick_play.as_ref().map(android_activation_uri).transpose()?;
        let native_mods = ctx
            .settings
            .get::<bool>("launch.android_native_mods")
            .unwrap_or(true);
        crate::platform::android::request_prepare_with_activation(
            &ctx.events,
            name,
            &android.package_name,
            android.version_name.as_str(),
            activation.as_deref(),
            native_mods,
        )?;
        // 启动请求已交给 Java 宿主，无需广播进程运行状态。
        Ok(())
    }
}
