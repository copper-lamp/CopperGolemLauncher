package com.copperlamp.coppergolem.game

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.util.Log
import com.microsoft.xal.browser.BrowserLaunchActivity

/**
 * XAL 授权重定向入口。
 *
 * 浏览器完成 Microsoft 账号授权后会回调 `ms-xal-<clientId>://auth`。这个回调必须
 * 在 `:game` 进程内处理，才能命中游戏已经加载的 XAL native 会话；同时入口本身使用
 * `standard` 启动模式与独立任务栈，不会像 `singleTask` 那样把游戏 Activity 从栈里清掉。
 *
 * 处理方式：把回调 data 原样转交给 XAL 的 [BrowserLaunchActivity]。后者以
 * `CLEAR_TOP | SINGLE_TOP` 复用正在等待结果的实例，`onNewIntent` 收到 data 后
 * 由 `onResume` 完成授权，并在结束时通过 `GameRedirectBridge` 把游戏任务带回前台。
 *
 * 注意：这里刻意**不加** `FLAG_ACTIVITY_NEW_TASK`。加了会按 affinity 重新寻找任务，
 * 可能创建新的 [BrowserLaunchActivity] 实例并丢失 `mOperationId`，导致授权被判定失败。
 */
class CopperXalRedirectActivity : Activity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val data = intent?.data
        CopperGameLifecycleLog.record(this, "xal-redirect-received", "data=${data != null}")
        if (data == null) {
            Log.w(TAG, "授权回调缺少 data，忽略")
            finish()
            return
        }
        try {
            val forward = Intent(this, BrowserLaunchActivity::class.java)
                .setData(data)
                .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            startActivity(forward)
            Log.i(TAG, "已转交 XAL 授权回调")
            CopperGameLifecycleLog.record(this, "xal-redirect-forwarded")
        } catch (error: Throwable) {
            Log.e(TAG, "无法转交 XAL 授权回调", error)
            CopperGameLifecycleLog.record(this, "xal-redirect-forward-failed", error.javaClass.simpleName)
        } finally {
            finish()
        }
    }

    private companion object {
        private const val TAG = "CopperXalRedirect"
    }
}
