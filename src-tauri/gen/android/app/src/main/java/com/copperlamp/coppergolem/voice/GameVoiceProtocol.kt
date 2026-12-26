package com.copperlamp.coppergolem.voice

/** Private, same-UID Binder protocol. No audio or relay configuration crosses this interface. */
object GameVoiceProtocol {
    const val ACTION_BIND = "com.copperlamp.coppergolem.voice.GAME_CONTROL"
    const val ATTACH = 1
    const val DETACH = 2
    const val STATUS = 3
    const val MUTE = 4
    const val STOP = 5
    const val RESULT = 6
    const val KEY_LEASE = "lease"
    const val KEY_STATE = "state"
    const val KEY_MUTED = "muted"
}
