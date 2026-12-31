package com.copperlamp.coppergolem.game

import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import java.io.File
import java.nio.file.Files
import java.nio.file.LinkOption.NOFOLLOW_LINKS
import java.nio.file.NoSuchFileException
import java.nio.file.Path
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import java.nio.file.attribute.BasicFileAttributes
import java.security.MessageDigest
import java.util.UUID

/** Only packs installed by this instance and still matching their recorded content are ours. */
internal object CopperBundledModPacks {
    private const val marker = ".copper-bundled.json"
    private data class Pack(val path: Path, val id: String, val version: String, val hash: String)
    private data class Swap(val target: Path, val backup: Path?)

    @Synchronized
    fun sync(mojang: File, modules: List<File>, log: (String) -> Unit = {}) {
        try {
            reconcile(mojang.toPath(), modules, log)
        } catch (e: Exception) {
            log("模组资源包同步失败: ${e.message}")
        }
    }

    // Check every component, including dangling links, before descending or creating directories.
    private fun attributes(path: Path): BasicFileAttributes? = try {
        Files.readAttributes(path, BasicFileAttributes::class.java, NOFOLLOW_LINKS).also {
            require(it.isDirectory || it.isRegularFile) { "非法路径: $path" }
        }
    } catch (_: NoSuchFileException) {
        null
    }

    private fun directory(path: Path, create: Boolean = false): Boolean {
        val absolute = path.toAbsolutePath()
        var current = requireNotNull(absolute.root)
        for (part in absolute) {
            require(part.toString() != "..")
            current = current.resolve(part)
            val info = attributes(current)
            if (info == null) {
                if (!create) return false
                Files.createDirectory(current)
            } else require(info.isDirectory) { "不是目录: $current" }
        }
        return true
    }

    private fun children(path: Path): List<Path> =
        Files.newDirectoryStream(path).use { it.toList().sortedBy { child -> child.fileName.toString() } }

    private fun json(path: Path): Any {
        require(attributes(path)?.isRegularFile == true) { "缺少文件: $path" }
        val reader = JSONTokener(String(Files.readAllBytes(path), Charsets.UTF_8).removePrefix("\uFEFF"))
        val value = reader.nextValue()
        require(reader.nextClean() == '\u0000') { "JSON 尾部无效: $path" }
        return value
    }

    private fun id(text: String): String = UUID.fromString(text).toString().also {
        require(it.equals(text, ignoreCase = true)) { "UUID 无效" }
    }

    private fun version(array: JSONArray): String {
        require(array.length() == 3) { "版本无效" }
        return (0..2).map {
            val number = array.get(it) as Number
            number.toInt().also { n -> require(n >= 0 && n.toDouble() == number.toDouble()) }
        }.joinToString(",", "[", "]")
    }

    private fun manifest(path: Path): JSONObject = json(path.resolve("manifest.json")) as JSONObject

    private fun pack(path: Path, manifest: JSONObject, owned: Boolean): Pack {
        val header = manifest.getJSONObject("header")
        val modules = manifest.getJSONArray("modules")
        require(modules.length() > 0 && (0 until modules.length()).all {
            modules.getJSONObject(it).optString("type") == "resources"
        }) { "不是资源包" }
        val hash = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(65536)
        fun walk(parent: Path) {
            for (child in children(parent)) {
                val info = requireNotNull(attributes(child))
                if (child == path.resolve(marker)) {
                    require(owned && info.isRegularFile) { "保留文件名" }
                    continue
                }
                hash.update((path.relativize(child).toString() + "\u0000${if (info.isDirectory) -1 else info.size()}\u0000").toByteArray())
                if (info.isDirectory) walk(child) else Files.newInputStream(child, NOFOLLOW_LINKS).use { input ->
                    while (true) {
                        val length = input.read(buffer)
                        if (length < 0) break
                        hash.update(buffer, 0, length)
                    }
                }
            }
        }
        walk(path)
        return Pack(path, id(header.getString("uuid")), version(header.getJSONArray("version")),
            hash.digest().joinToString("") { "%02x".format(it) })
    }

    private fun discover(modules: List<File>, log: (String) -> Unit): Map<String, Pack> {
        val result = linkedMapOf<String, Pack>()
        for (module in modules) {
            val root = module.toPath().resolve("resources/minecraft_resource_packs")
            try {
                if (!directory(root)) continue
                for (path in children(root)) {
                    try {
                        if (attributes(path)?.isDirectory != true) continue
                        val pack = pack(path, manifest(path), false)
                        if (result.putIfAbsent(pack.id, pack) != null) log("重复模组资源包: ${pack.id}")
                    } catch (e: Exception) {
                        log("跳过资源包 ${path.fileName}: ${e.message}")
                    }
                }
            } catch (e: Exception) {
                log("跳过模组资源目录 ${module.name}: ${e.message}")
            }
        }
        return result
    }

    private fun installed(root: Path, foreign: MutableSet<String>): Map<String, Pack> {
        val result = mutableMapOf<String, Pack>()
        for (path in children(root)) {
            val name = path.fileName.toString()
            if (name.startsWith(".copper-stage-") || name.startsWith(".copper-backup-")) continue
            val manifest = try {
                if (attributes(path)?.isDirectory != true) continue
                manifest(path)
            } catch (_: Exception) { continue }
            val uuid = try {
                id(manifest.getJSONObject("header").getString("uuid"))
            } catch (_: Exception) { continue }
            val owned = try {
                require(path.fileName.toString() == "copper_$uuid")
                val record = json(path.resolve(marker)) as JSONObject
                val pack = pack(path, manifest, true)
                require(record.getString("id") == uuid && record.getString("version") == pack.version &&
                    record.getString("hash") == pack.hash)
                pack
            } catch (_: Exception) { null }
            if (owned == null) foreign.add(uuid) else result[uuid] = owned
        }
        return result
    }

    private fun copy(source: Path, target: Path) {
        for (child in children(source)) {
            val dest = target.resolve(child.fileName)
            if (requireNotNull(attributes(child)).isDirectory) {
                Files.createDirectory(dest)
                copy(child, dest)
            } else Files.copy(child, dest, NOFOLLOW_LINKS)
        }
    }

    private fun remove(path: Path) {
        if (attributes(path)?.isDirectory == true) children(path).forEach(::remove)
        Files.deleteIfExists(path)
    }

    private fun publish(root: Path, pack: Pack, old: Pack?): Swap {
        val target = root.resolve("copper_${pack.id}")
        val stage = Files.createTempDirectory(root, ".copper-stage-")
        try {
            copy(pack.path, stage)
            require(pack(stage, manifest(stage), false) == pack.copy(path = stage)) { "资源包已变化" }
            val record = JSONObject().put("id", pack.id).put("version", pack.version).put("hash", pack.hash)
            Files.write(stage.resolve(marker), record.toString().toByteArray())
            val backup = old?.let { root.resolve(".copper-backup-${UUID.randomUUID()}") }
            if (backup != null) Files.move(target, backup, ATOMIC_MOVE)
            try {
                Files.move(stage, target)
            } catch (e: Exception) {
                if (backup != null) Files.move(backup, target)
                throw e
            }
            return Swap(target, backup)
        } finally {
            if (Files.exists(stage, NOFOLLOW_LINKS)) remove(stage)
        }
    }

    private fun reconcile(mojang: Path, modules: List<File>, log: (String) -> Unit) {
        val wanted = discover(modules, log)
        val root = mojang.resolve("resource_packs")
        if (!directory(root, wanted.isNotEmpty())) return
        val foreign = mutableSetOf<String>()
        val owned = installed(root, foreign)
        if (wanted.isEmpty() && owned.isEmpty()) return

        val settings = mojang.resolve("minecraftpe")
        directory(settings, true)
        val global = settings.resolve("global_resource_packs.json")
        val current = if (attributes(global) == null) JSONArray() else json(global) as JSONArray
        val entries = JSONArray()
        val active = mutableSetOf<String>()
        val seen = mutableSetOf<String>()
        for (i in 0 until current.length()) {
            val uuid = current.optJSONObject(i)?.optString("pack_id")?.lowercase() ?: continue
            if (!seen.add(uuid)) foreign.add(uuid)
        }
        for (i in 0 until current.length()) {
            val item = current.get(i)
            val obj = item as? JSONObject
            val uuid = obj?.optString("pack_id")?.lowercase()
            val old = owned[uuid]
            if (old != null && obj != null && uuid != null && uuid !in foreign && obj.length() == 2 &&
                obj.optJSONArray("version")?.toString() == old.version && active.add(uuid)) continue
            if (uuid != null) foreign.add(uuid)
            entries.put(item)
        }

        val swaps = mutableListOf<Swap>()
        val keep = mutableSetOf<String>()
        try {
            for (pack in wanted.values) {
                val old = owned[pack.id]
                val target = root.resolve("copper_${pack.id}")
                try {
                    require(pack.id !in foreign && (old != null || attributes(target) == null)) { "与已有资源包冲突" }
                    if (old != pack.copy(path = target)) swaps.add(publish(root, pack, old))
                    entries.put(JSONObject().put("pack_id", pack.id).put("version", JSONArray(pack.version)))
                    keep.add(pack.id)
                } catch (e: Exception) {
                    log("跳过资源包 ${pack.id}: ${e.message}")
                    if (old != null && pack.id in active) {
                        entries.put(JSONObject().put("pack_id", old.id).put("version", JSONArray(old.version)))
                        keep.add(old.id)
                    }
                }
            }
            if (entries.toString() != current.toString()) {
                val temp = Files.createTempFile(settings, ".copper-global-", ".tmp")
                try {
                    Files.write(temp, entries.toString().toByteArray())
                    Files.move(temp, global, ATOMIC_MOVE, REPLACE_EXISTING)
                } finally {
                    Files.deleteIfExists(temp)
                }
            }
        } catch (e: Exception) {
            for (swap in swaps.asReversed()) {
                try {
                    remove(swap.target)
                    swap.backup?.let { Files.move(it, swap.target) }
                } catch (rollback: Exception) {
                    log("资源包回滚失败: ${rollback.message}")
                }
            }
            throw e
        }
        val stale = owned.values.filter { it.id !in keep && it.id !in foreign }
        for (path in swaps.mapNotNull { it.backup } + stale.map { it.path }) {
            try {
                remove(path)
            } catch (e: Exception) {
                log("资源包清理失败: ${e.message}")
            }
        }
        log("模组资源包: 已启用 ${keep.size}，更新 ${swaps.size}，清理 ${stale.size}")
    }
}
