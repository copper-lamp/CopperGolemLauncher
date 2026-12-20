package com.copperlamp.coppergolem

import android.content.Intent
import android.os.Bundle
import android.os.Build
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.util.Log
import androidx.activity.enableEdgeToEdge
import com.copperlamp.coppergolem.game.CopperApkPickerActivity
import com.copperlamp.coppergolem.game.CopperGameInstance
import com.copperlamp.coppergolem.game.CopperGameExitHistory
import com.copperlamp.coppergolem.game.CopperGamePrepareActivity
import com.copperlamp.coppergolem.game.CopperGameHostBridge
import com.copperlamp.coppergolem.network.CopperNetworkBridge

/**
 * 启动器主界面（Tauri WebView 宿主）。
 *
 * 把 Rust 内核或深链下发的启动请求转交给 [CopperGamePrepareActivity]；
 * 不观测或管理游戏进程。
 *
 * 游戏运行时的全部逻辑都在 `com.copperlamp.coppergolem.game` 包内，
 * 主界面不感知原生库与资源挂载细节。
 */
class MainActivity : TauriActivity() {
    companion object {
        /** Rust/前端直接唤起准备界面的显式 Action。 */
        const val ACTION_PREPARE_GAME = "com.copperlamp.coppergolem.PREPARE_GAME"

        private const val TAG = "CopperMainActivity"
        private const val DEEP_LINK_HOST = "game"
        private const val DEEP_LINK_HOST_IMPORT = "import-apk"
        private const val DEEP_LINK_HOST_NATIVE_SCOPE = "native-select-scope"
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        hideLauncherSystemUi()
        CopperGameHostBridge.attach(this)
        NativeSavePicker.attach(this)
        // 原生库此时已由 TauriActivity 加载；把系统/Wi-Fi 代理推给内核。
        CopperNetworkBridge.publishSystemProxy()
        if (savedInstanceState == null) dispatchLauncherIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        dispatchLauncherIntent(intent)
    }

    /** Internal commands are not file imports, even when delivered with ACTION_VIEW. */
    private fun dispatchLauncherIntent(intent: Intent?) {
        if (intent == null) return
        val data = intent.data
        if (data?.scheme.equals("coppergolem", ignoreCase = true)) {
            when (data?.host) {
                "import-resource" -> ResourceInbox.pick(this)
                DEEP_LINK_HOST_NATIVE_SCOPE -> NativeScopeInbox.pick(this)
                DEEP_LINK_HOST, DEEP_LINK_HOST_IMPORT -> handleGameIntent(intent)
            }
        } else if (intent.action == ACTION_PREPARE_GAME) {
            handleGameIntent(intent)
        } else {
            ResourceInbox.receive(this, intent)
        }
    }

    @Deprecated("Activity result bridge retained for native SAF picker")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        when (requestCode) {
            NativeSavePicker.REQUEST -> NativeSavePicker.receive(resultCode, data)
            ResourceInbox.REQUEST -> {
                // 取消也要有明确反馈：写入 .cancelled 标记，内核扫描后回传 cancelled=true。
                if (resultCode == RESULT_OK) ResourceInbox.receive(this, data)
                else if (resultCode == RESULT_CANCELED) ResourceInbox.cancel(this)
            }
            NativeScopeInbox.REQUEST -> {
                if (resultCode == RESULT_OK) NativeScopeInbox.receive(this, data)
                else if (resultCode == RESULT_CANCELED) NativeScopeInbox.cancel(this)
            }
        }
    }

    /**
     * 解析启动请求。
     *
     * 三条入口都只携带**实例名**，实际路径由 [CopperGameLayout] 在应用私有
     * 目录内推导，从根本上杜绝外部传入任意路径。
     *
     * 版本号（深链 query 的 `version_name` / Intent extra）只作为**诊断提示**
     * 透传：深链是 `exported="true"` 的，任何应用都能构造请求，版本号必须由
     * 宿主从实例目录的 `version.json` 重新读取（见
     * [CopperGameInstance.fromIntent]）。此前这里是「Intent extra 优先、深链
     * 兜底」，等于让外部应用决定原生库加载顺序。
     */
    private fun handleGameIntent(intent: Intent?) {
        if (intent == null) return
        val data = intent.data
        if (data?.scheme.equals("coppergolem", ignoreCase = true) && data?.host == DEEP_LINK_HOST_IMPORT) {
            startActivity(
                Intent(this, CopperApkPickerActivity::class.java).putExtra(
                    CopperApkPickerActivity.EXTRA_REQUEST_ID,
                    data.getQueryParameter("request_id").orEmpty()
                ).putExtra(CopperApkPickerActivity.EXTRA_ALLOW_BACKUPS, data.getQueryParameter("allow_backups") == "1")
            )
            return
        }

        val instance = when {
            intent.action == ACTION_PREPARE_GAME ->
                intent.getStringExtra(CopperGameInstance.EXTRA_INSTANCE)
            data?.scheme.equals("coppergolem", ignoreCase = true) && data?.host == DEEP_LINK_HOST ->
                data.getQueryParameter("instance_name")
            else -> null
        } ?: return

        if (instance.isNullOrBlank()) {
            Log.w(TAG, "启动请求缺少实例名，已忽略")
            return
        }
        val versionHint = intent.getStringExtra(CopperGameInstance.EXTRA_VERSION_HINT)
            ?: data?.getQueryParameter("version_name")
        startActivity(
            Intent(this, CopperGamePrepareActivity::class.java)
                .putExtra(CopperGameInstance.EXTRA_INSTANCE, instance)
                .putExtra(CopperGameInstance.EXTRA_VERSION_HINT, versionHint.orEmpty())
                // 与 CopperGameHostBridge 保持一致：游戏必须落在独立任务栈，
                // 避免 XAL 授权或 singleTask 启动器清栈时把游戏 Activity 带走。
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }

    override fun onResume() {
        super.onResume()
        hideLauncherSystemUi()
        CopperGameExitHistory.capture(applicationContext)
    }

    private fun hideLauncherSystemUi() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let { controller ->
                controller.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                controller.hide(WindowInsets.Type.statusBars() or WindowInsets.Type.navigationBars())
            }
        }
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility =
            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or
                View.SYSTEM_UI_FLAG_FULLSCREEN or
                View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE
    }

    override fun onDestroy() {
        NativeSavePicker.detach(this)
        CopperGameHostBridge.detach(this)
        Log.d(TAG, "MainActivity onDestroy")
        super.onDestroy()
    }
}
