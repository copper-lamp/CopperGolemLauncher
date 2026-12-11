package com.copperlamp.coppergolem.game

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/**
 * Signature rules used by the preloader to locate game functions.
 *
 * The Android build ships a snapshot of the upstream public rule table. When
 * that snapshot does not cover the running Minecraft version yet, the launcher
 * tries to refresh it from the pinned upstream raw URL and falls back to the
 * embedded snapshot on any failure. A missing or unmatched rule set never
 * blocks launching: native mods still load, only game-menu hooks stay off.
 */
object CopperPreloaderRules {
    private const val ASSET_PATH = "preloader/preloader_signature_rules_source.json"
    private const val CACHE_FILE = "signature_rules.json"
    private const val ATTEMPT_FILE = "signature_rules.attempt"
    private const val CACHE_DIR = "cache/preloader"
    private const val REMOTE_RULES_URL =
        "https://raw.githubusercontent.com/LiteLDev/LeviLauncher-Android/refs/heads/main/resources/preloader/preloader_signature_rules_source.json"
    private const val MAX_RULES_BYTES = 1024 * 1024
    private const val REFRESH_INTERVAL_MS = 6L * 60L * 60L * 1000L

    /**
     * Returns an absolute path to a usable rules file, or an empty string when
     * no rule file is available. [onLog] receives human readable diagnostics.
     */
    fun prepare(context: Context, minecraftVersion: String, onLog: (String) -> Unit): String {
        val dir = File(context.filesDir, CACHE_DIR)
        if (!dir.isDirectory && !dir.mkdirs()) {
            onLog("无法创建 Preloader 规则缓存目录")
            return ""
        }
        val cache = File(dir, CACHE_FILE)

        // The embedded snapshot ships with the APK. A cache left by an older
        // build must be replaced even when it "matches" the game version:
        // stale rule tables match new versions through rules that only declare
        // `min` (no `max`), and those signatures can resolve to wrong addresses
        // on a rebuilt libminecraftpe.so — crashing the game mid-launch.
        val assetRevision = readRevision { context.assets.open(ASSET_PATH).use { it.readBytes() } }
        val cacheRevision = readRevision { cache.takeIf { it.isFile }?.readBytes() }
        if (!cache.isFile || cacheRevision < assetRevision) {
            if (!copyAsset(context, cache)) {
                if (!cache.isFile) {
                    onLog("内置 Preloader 兼容规则不可用")
                    return ""
                }
            }
        }

        if (matches(cache, minecraftVersion)) {
            return cache.absolutePath
        }
        if (shouldAttemptRefresh(dir, minecraftVersion) && download(REMOTE_RULES_URL, cache) &&
            matches(cache, minecraftVersion)
        ) {
            onLog("已更新 Preloader 兼容规则以适配 $minecraftVersion")
            return cache.absolutePath
        }
        onLog("Preloader 兼容规则暂未覆盖 $minecraftVersion，部分界面钩子可能不可用（模组仍会加载）")
        return cache.absolutePath
    }

    /** Best-effort `revision` reader; unreadable rule sets count as revision 0. */
    private inline fun readRevision(bytes: () -> ByteArray?): Int {
        return try {
            val raw = bytes() ?: return 0
            JSONObject(String(raw, Charsets.UTF_8)).optInt("revision", 0)
        } catch (error: Throwable) {
            0
        }
    }

    private fun copyAsset(context: Context, target: File): Boolean {
        val temp = File(target.parentFile, "${target.name}.tmp")
        return try {
            context.assets.open(ASSET_PATH).use { input ->
                temp.outputStream().use { output -> input.copyTo(output) }
            }
            replace(temp, target)
        } catch (error: Throwable) {
            temp.delete()
            false
        }
    }

    private fun download(url: String, target: File): Boolean {
        val temp = File(target.parentFile, "${target.name}.download")
        return try {
            val connection = (URL(url).openConnection() as HttpURLConnection).apply {
                connectTimeout = 4000
                readTimeout = 4000
                requestMethod = "GET"
                setRequestProperty("Accept", "application/json")
            }
            try {
                if (connection.responseCode != HttpURLConnection.HTTP_OK) return false
                val bytes = connection.inputStream.use { stream ->
                    val buffer = ByteArray(16 * 1024)
                    val out = java.io.ByteArrayOutputStream()
                    var total = 0
                    while (true) {
                        val count = stream.read(buffer)
                        if (count <= 0) break
                        total += count
                        if (total > MAX_RULES_BYTES) return false
                        out.write(buffer, 0, count)
                    }
                    out.toByteArray()
                }
                val text = String(bytes, Charsets.UTF_8)
                if ((parseRules(text)?.length() ?: 0) <= 0) return false
                temp.writeText(text)
                return replace(temp, target)
            } finally {
                connection.disconnect()
            }
        } catch (error: Throwable) {
            temp.delete()
            false
        }
    }

    private fun replace(temp: File, target: File): Boolean {
        if (!temp.isFile) return false
        if (target.exists() && !target.delete()) {
            temp.delete()
            return false
        }
        if (!temp.renameTo(target)) {
            temp.delete()
            return false
        }
        return true
    }

    private fun parseRules(raw: String): JSONArray? = try {
        JSONObject(raw).optJSONArray("rules")
    } catch (error: Throwable) {
        null
    }

    private fun matches(file: File, minecraftVersion: String): Boolean {
        val rules = try {
            parseRules(file.readText())
        } catch (error: Throwable) {
            null
        } ?: return false
        for (index in 0 until rules.length()) {
            val rule = rules.optJSONObject(index) ?: continue
            if (!matchesVersion(rule, minecraftVersion)) continue
            val sigs = rule.optJSONObject("sigs") ?: rule
            val complete = requiredKeys.all { !sigs.optString(it).trim().isEmpty() } &&
                (rule.has("isShowingMenuVtableIndex") || !sigs.optString("isShowingMenuSig").trim().isEmpty())
            if (complete) return true
        }
        return false
    }

    private val requiredKeys = listOf(
        "pauseMenuDtorSig",
        "pauseMenuOpenSig",
        "hudScreenDtorSig",
        "hudScreenOpenSig"
    )

    private fun matchesVersion(rule: JSONObject, minecraftVersion: String): Boolean {
        val min = rule.optString("min").trim()
        val max = rule.optString("max").trim()
        if (minecraftVersion.isEmpty()) {
            return min.isEmpty() && max.isEmpty()
        }
        if (min.isNotEmpty() && compareVersions(minecraftVersion, min) < 0) return false
        if (max.isNotEmpty() && compareVersions(minecraftVersion, max) > 0) return false
        return true
    }

    private fun compareVersions(left: String, right: String): Int {
        val leftParts = versionParts(left)
        val rightParts = versionParts(right)
        val size = maxOf(leftParts.size, rightParts.size)
        for (index in 0 until size) {
            val a = leftParts.getOrElse(index) { 0 }
            val b = rightParts.getOrElse(index) { 0 }
            if (a != b) return a.compareTo(b)
        }
        return 0
    }

    private fun versionParts(value: String): List<Int> {
        val parts = mutableListOf<Int>()
        var current = 0L
        var inNumber = false
        for (ch in value) {
            if (ch.isDigit()) {
                current = minOf(current * 10L + (ch - '0'), Int.MAX_VALUE.toLong())
                inNumber = true
            } else if (inNumber) {
                parts.add(current.toInt())
                current = 0L
                inNumber = false
            }
        }
        if (inNumber) parts.add(current.toInt())
        return parts
    }

    /**
     * Avoid a network round trip on every launch when upstream has no rule for
     * this game version yet. The marker is keyed by version so a newly installed
     * Minecraft release triggers one immediate refresh.
     */
    private fun shouldAttemptRefresh(dir: File, minecraftVersion: String): Boolean {
        val marker = File(dir, ATTEMPT_FILE)
        val raw = try {
            marker.takeIf { it.isFile }?.readText().orEmpty()
        } catch (error: Throwable) {
            ""
        }
        val parts = raw.split('|')
        if (parts.size == 2 && parts[0] == minecraftVersion) {
            val last = parts[1].toLongOrNull() ?: 0L
            if (System.currentTimeMillis() - last < REFRESH_INTERVAL_MS) return false
        }
        return try {
            marker.writeText("$minecraftVersion|${System.currentTimeMillis()}")
            true
        } catch (error: Throwable) {
            false
        }
    }
}
