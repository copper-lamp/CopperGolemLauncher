package com.copperlamp.coppergolem.kotlin

import java.io.File
import java.util.zip.ZipFile
import java.util.zip.ZipInputStream
import org.gradle.api.DefaultTask
import org.gradle.api.file.ConfigurableFileCollection
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.tasks.CacheableTask
import org.gradle.api.tasks.InputFiles
import org.gradle.api.tasks.OutputFile
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction

@CacheableTask
abstract class GameKeepRules : DefaultTask() {
    @get:InputFiles
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val gameArtifacts: ConfigurableFileCollection

    @get:OutputFile
    abstract val rules: RegularFileProperty

    @TaskAction
    fun generate() {
        val classes = sortedSetOf<String>()
        fun add(path: String) {
            if (!path.endsWith(".class") || path.startsWith("META-INF/")) return
            val name = path.removeSuffix(".class").replace('/', '.')
            if (name.substringAfterLast('.') in setOf("module-info", "package-info")) return
            // These are test-only or optional adapters for APIs absent on Android.
            // Leave them to normal R8 reachability instead of making them entry points.
            if (name in setOf(
                    "com.google.firebase.installations.ktx.InstallationsKt",
                    "org.apache.commons.logging.impl.ServletContextCleaner",
                    "org.apache.commons.logging.impl.AvalonLogger",
                    "org.apache.commons.logging.impl.LogKitLogger",
                    "org.apache.commons.logging.impl.Log4JLogger",
                )) return
            classes.add(name)
        }
        for (artifact in gameArtifacts) {
            when {
                artifact.isDirectory -> artifact.walkTopDown().filter(File::isFile)
                    .forEach { add(it.relativeTo(artifact).invariantSeparatorsPath) }
                artifact.extension == "jar" -> ZipFile(artifact).use { jar ->
                    jar.entries().asSequence().forEach { add(it.name) }
                }
                artifact.extension == "aar" -> ZipFile(artifact).use { aar ->
                    aar.entries().asSequence().filter {
                        !it.isDirectory && (it.name == "classes.jar" ||
                            (it.name.startsWith("libs/") && it.name.endsWith(".jar")))
                    }.forEach { nested ->
                        ZipInputStream(aar.getInputStream(nested)).use { jar ->
                            while (true) add((jar.nextEntry ?: break).name)
                        }
                    }
                }
                else -> error("Unsupported game runtime artifact: $artifact")
            }
        }
        check("com.mojang.minecraftpe.MainActivity" in classes) { "Missing :minecraft classes" }
        check("com.google.android.gms.games.PlayGames" in classes) { "Missing Play Games v2 classes" }
        val output = rules.get().asFile
        output.parentFile.mkdirs()
        output.writeText(classes.joinToString(separator = "\n", postfix = "\n") {
            "-keep class $it { *; }"
        })
        logger.lifecycle("Keeping {} Android game runtime classes", classes.size)
    }
}
