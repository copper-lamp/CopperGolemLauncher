package com.copperlamp.coppergolem.game

/**
 * One native runtime per dedicated process. All transitions run on the Activity main thread.
 *
 * 交接令牌**可以重复认领**：浏览器授权期间游戏 Activity 可能被系统销毁（内存压力），
 * 用户回来时系统会用原 Intent 重建它。若此时认领失败，旧实现会直接 `exitProcess(0)`
 * 把整个 `:game` 进程杀掉——用户看到的就是「游戏退出、回到启动器」。
 */
object CopperGameSession {
    const val EXTRA_HANDOFF = "com.copperlamp.coppergolem.extra.GAME_HANDOFF"
    data class Prepared(val instance: CopperGameInstance, val manager: CopperGamePackageManager)

    private var started = false
    private var pending: Pair<String, Prepared>? = null

    /** 已交给某个游戏 Activity 的会话；Activity 被销毁后仍要能被重建的实例认领。 */
    private var active: Pair<String, Prepared>? = null

    /** 当前是否有游戏 Activity 持有会话。用于区分「重建」与「重复启动」。 */
    private var activityAlive = false

    fun beginPreparation(): Boolean {
        if (started) return false
        started = true
        return true
    }

    fun publish(token: String, prepared: Prepared) {
        pending = token to prepared
    }

    /**
     * 认领交接令牌。
     *
     * - 首次认领：消费准备阶段发布的令牌。
     * - 重建认领：同一个令牌在没有存活 Activity 时可以再次认领，返回同一份 [Prepared]。
     * - 重复启动：已有存活 Activity 持有该令牌时返回 null，由调用方只关闭自己，
     *   **不得**退出进程，否则会把正在运行的游戏一起杀掉。
     */
    fun claim(token: String?): Prepared? {
        if (token.isNullOrEmpty()) return null

        val handoff = pending
        if (handoff != null && token == handoff.first) {
            pending = null
            active = handoff
            activityAlive = true
            return handoff.second
        }

        val current = active
        if (current != null && token == current.first && !activityAlive) {
            activityAlive = true
            return current.second
        }
        return null
    }

    /** 游戏 Activity 销毁时调用；会话本身可能还要被重建的 Activity 继续使用。 */
    fun activityDestroyed() {
        activityAlive = false
    }

    /**
     * 当前会话的交接令牌。
     *
     * 通知栏、授权回前台等外部入口需要它才能重建游戏 Activity：没有令牌的启动会在
     * `onCreate` 里认领失败。
     */
    fun activeToken(): String? = active?.first ?: pending?.first
}
