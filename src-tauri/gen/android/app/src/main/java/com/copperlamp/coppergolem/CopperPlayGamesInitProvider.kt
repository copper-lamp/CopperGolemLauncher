package com.copperlamp.coppergolem

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.util.Log
import com.google.android.gms.games.PlayGamesSdk

/**
 * 在任意进程（含 :game）启动时初始化 Google Play Games SDK。
 *
 * 背景：游戏原生代码会通过 JNI 调用 Play Games。SDK 未初始化时它抛
 * IllegalStateException: PlayGamesSdk has not been initialized，异常留在 JNI 上
 * 没被清掉，原生层再调 JNI 就触发 CheckJNI abort，整个游戏进程被杀。
 *
 * 官方 PlayGamesInitProvider 只在主进程生效，游戏却跑在独立 :game 进程，
 * 因此这里自己实现一个：ContentProvider 会在每个声明它的进程启动时被实例化。
 * 初始化失败只记录，不影响启动。
 */
class CopperPlayGamesInitProvider : ContentProvider() {
    override fun onCreate(): Boolean {
        val ctx = context ?: return false
        return try {
            PlayGamesSdk.initialize(ctx)
            Log.i(TAG, "Play Games SDK initialized")
            true
        } catch (error: Throwable) {
            // 没有 Play 服务/商店时可能失败；记录后继续，不让启动挂掉。
            Log.w(TAG, "Play Games SDK init failed: " + error.javaClass.simpleName, error)
            false
        }
    }

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?, sortOrder: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0

    private companion object { const val TAG = "CopperPlayGames" }
}
