package com.copperlamp.coppergolem.game

/** One native runtime per dedicated process. All transitions run on the Activity main thread. */
object CopperGameSession {
    const val EXTRA_HANDOFF = "com.copperlamp.coppergolem.extra.GAME_HANDOFF"
    data class Prepared(val instance: CopperGameInstance, val manager: CopperGamePackageManager)

    private var started = false
    private var pending: Pair<String, Prepared>? = null

    fun beginPreparation(): Boolean {
        if (started) return false
        started = true
        return true
    }

    fun publish(token: String, prepared: Prepared) {
        pending = token to prepared
    }

    fun claim(token: String?): Prepared? {
        val handoff = pending ?: return null
        if (token != handoff.first) return null
        pending = null
        return handoff.second
    }
}
