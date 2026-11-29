package com.copperlamp.coppergolem.game

import android.app.Application
import android.content.Context
import android.os.Build
import android.webkit.WebView
import java.io.File
import kotlin.system.exitProcess

/** The native runtime owns only its private process; the launcher never manages its PID. */
object CopperGameProcess {
    private const val SUFFIX = "game"

    fun isCurrent(context: Context): Boolean {
        val name = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            Application.getProcessName()
        } else {
            runCatching { File("/proc/self/cmdline").readText().substringBefore('\u0000') }.getOrNull()
        }
        return name == "${context.packageName}:$SUFFIX"
    }

    fun configureWebView() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) WebView.setDataDirectorySuffix(SUFFIX)
    }

    fun retire(context: Context): Nothing {
        check(isCurrent(context)) { "Refusing to retire a process other than the game host" }
        exitProcess(0)
    }
}
