package com.copperlamp.coppergolem.game

import android.content.Context
import android.util.Log
import com.google.android.gms.games.PlayGamesSdk

/**
 * 进程内幂等的 Google Play Games 初始化。
 *
 * 游戏原生代码会通过 JNI 取 Play Games 客户端；SDK 未初始化时抛
 * IllegalStateException，异常留在 JNI 上，CheckJNI 随即 abort 整个进程。
 * ContentProvider 可能早于/晚于游戏初始化，这里再补一次，保证调用前已完成。
 */
object CopperPlayGames {
    private const val TAG = "CopperPlayGames"
    @Volatile private var ready = false

    fun initialize(context: Context) {
        if (ready) return
        synchronized(this) {
            if (ready) return
            try {
                PlayGamesSdk.initialize(context)
                ready = true
                Log.i(TAG, "Play Games SDK initialized before game runtime")
            } catch (error: Throwable) {
                // 没有 Play 服务时可能失败；记录后继续，不让启动挂掉。
                Log.w(TAG, "Play Games SDK init failed: " + error.javaClass.simpleName, error)
            }
        }
    }
}
