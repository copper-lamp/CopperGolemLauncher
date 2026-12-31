package com.copperlamp.coppergolem.game

import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.nio.file.Files

/** Host-side regression; compile with CopperBundledModPacks and a JVM org.json implementation. */
object CopperBundledModPacksTest {
    private const val ModPack = "e2c7d334-1b48-4f61-a6eb-4bb33a9da0da"
    private const val UserPack = "7b1846fb-188c-4fda-a26a-e18bbfb2ff89"

    @JvmStatic
    fun main(args: Array<String>) {
        val fixture = Files.createTempDirectory("copper-bundled-mod-packs").toFile()
        try {
            val mojang = File(fixture, "game/files/games/com.mojang")
            val mods = File(fixture, "mods/example")
            val source = File(mods, "resources/minecraft_resource_packs/ui")
            makePack(source, ModPack, 0)
            val user = File(mojang, "resource_packs/user")
            makePack(user, UserPack, 1)
            val global = File(mojang, "minecraftpe/global_resource_packs.json")
            check(global.parentFile.mkdirs())
            val userEntry = JSONObject().put("pack_id", UserPack).put("version", JSONArray(listOf(1, 0, 0)))
                .put("user_metadata", true)
            global.writeText(JSONArray().put(userEntry).toString())

            CopperBundledModPacks.sync(mojang, listOf(mods))
            val installed = File(mojang, "resource_packs/copper_$ModPack")
            check(File(installed, "ui/start_screen.json").isFile)
            check(active(global, ModPack)?.getJSONArray("version")?.getInt(0) == 0)
            check(active(global, UserPack)?.getBoolean("user_metadata") == true)

            makePack(source, ModPack, 2)
            CopperBundledModPacks.sync(mojang, listOf(mods))
            check(active(global, ModPack)?.getJSONArray("version")?.getInt(0) == 2)
            check(File(installed, "ui/start_screen.json").readText() == "2")
            check(active(global, UserPack)?.getBoolean("user_metadata") == true)

            CopperBundledModPacks.sync(mojang, emptyList())
            check(!installed.exists())
            check(active(global, ModPack) == null)
            check(user.isDirectory && active(global, UserPack) != null)

            // Same UUID in a manual pack: neither overwrite it nor inject a duplicate entry.
            val manual = File(mojang, "resource_packs/manual")
            makePack(manual, ModPack, 9)
            val manualEntry = JSONObject().put("pack_id", ModPack).put("version", JSONArray(listOf(9, 0, 0)))
            global.writeText(JSONArray().put(userEntry).put(manualEntry).toString())
            CopperBundledModPacks.sync(mojang, listOf(mods))
            check(!installed.exists() && File(manual, "ui/start_screen.json").readText() == "9")
            check(active(global, ModPack)?.getJSONArray("version")?.getInt(0) == 9)

            // Bad activation JSON is never overwritten by automatic sync.
            global.writeText("{invalid")
            CopperBundledModPacks.sync(mojang, listOf(mods))
            check(global.readText() == "{invalid")

            val isolated = File(fixture, "isolated/games/com.mojang")
            CopperBundledModPacks.sync(isolated, listOf(mods))
            val isolatedPack = File(isolated, "resource_packs/copper_$ModPack")
            File(isolatedPack, "ui/start_screen.json").writeText("user-edited")
            CopperBundledModPacks.sync(isolated, emptyList())
            check(File(isolatedPack, "ui/start_screen.json").readText() == "user-edited")
            check(active(File(isolated, "minecraftpe/global_resource_packs.json"), ModPack) != null)

            // Optional: exercise the exact Playback UI resource tree from the local upstream checkout.
            args.firstOrNull()?.let { path ->
                val playback = File(fixture, "mods/Playback")
                File(path).copyRecursively(File(playback, "resources/minecraft_resource_packs/playback-ui"))
                val playbackGame = File(fixture, "playback/games/com.mojang")
                CopperBundledModPacks.sync(playbackGame, listOf(playback))
                check(File(playbackGame, "resource_packs/copper_$ModPack/ui/start_screen.json").isFile)
                val exact = active(File(playbackGame, "minecraftpe/global_resource_packs.json"), ModPack)
                check(exact?.getJSONArray("version")?.toString() == "[0,3,0]")
            }
        } finally {
            fixture.deleteRecursively()
        }
    }

    private fun active(global: File, uuid: String): JSONObject? {
        val entries = JSONArray(global.readText())
        return (0 until entries.length()).mapNotNull(entries::optJSONObject).singleOrNull {
            it.optString("pack_id") == uuid
        }
    }

    private fun makePack(directory: File, uuid: String, version: Int) {
        File(directory, "ui").mkdirs()
        val manifest = JSONObject().put("format_version", 2)
            .put("header", JSONObject().put("uuid", uuid).put("version", JSONArray(listOf(version, 0, 0))))
            .put("modules", JSONArray().put(JSONObject().put("type", "resources")))
        File(directory, "manifest.json").writeText(manifest.toString())
        File(directory, "ui/start_screen.json").writeText(version.toString())
    }
}
