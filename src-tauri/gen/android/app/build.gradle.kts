import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// Native mod loading requires libpreloader.so. Local builds compile it from the
// `native/preloader-android` submodule. CI builds it once and copies
// libpreloader-arm64-v8a.so into jniLibs; when that file is already present the
// CMake build is skipped so the two paths never build the same artifact twice.
val prebuiltPreloader = file("src/main/jniLibs/arm64-v8a/libpreloader.so").isFile
val preloaderEnabled = (findProperty("copper.preloader") as? String)?.toBoolean() ?: !prebuiltPreloader

android {
    compileSdk = 36
    namespace = "com.copperlamp.coppergolem"
    ndkVersion = "27.3.13750724"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "com.copperlamp.coppergolem"
        minSdk = 26
        targetSdk = 36
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
        ndk {
            // The preloader currently ships arm64-v8a only; keep the APK aligned.
            abiFilters += "arm64-v8a"
        }
    }
    if (preloaderEnabled) {
        externalNativeBuild {
            cmake {
                path = file("src/main/cpp/CMakeLists.txt")
                version = "3.22.1"
            }
        }
    }
    // 固定 debug 签名：CI 与本地共用仓库内的 copper-debug.keystore。
    // 不固定的后果是每次 CI runner 用随机生成的 debug key 重新签名，
    // 覆盖安装会报 INSTALL_FAILED_UPDATE_INCOMPATIBLE，自动更新永远装不上。
    signingConfigs {
        getByName("debug") {
            storeFile = file("copper-debug.keystore")
            storePassword = "android"
            keyAlias = "androiddebugkey"
            keyPassword = "android"
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            signingConfig = signingConfigs.getByName("debug")
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            // Do not embed native debug symbols in the APK. Keep the debug build
            // debuggable while producing a package that is practical to install.
            packaging {
                jniLibs.keepDebugSymbols.clear()
            }
        }
        getByName("release") {
            // 保留已分发 APK 的签名证书，确保存量用户可覆盖安装。
            signingConfig = signingConfigs.getByName("debug")
            isDebuggable = false
            isJniDebuggable = false
            isMinifyEnabled = true
            proguardFiles(
                *fileTree(".") { include("**/*.pro") }
                    .plus(getDefaultProguardFile("proguard-android-optimize.txt"))
                    .toList().toTypedArray()
            )
        }
    }
    kotlinOptions {
        jvmTarget = "21"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }
    buildFeatures {
        buildConfig = true
    }
    packaging {
        jniLibs {
            // Keep the packaged libpreloader.so mapped by the standard Android
            // linker (no compressed/renamed native libraries).
            useLegacyPackaging = true
        }
        resources {
            // :minecraft 拉入的 httpclient / httpcore / spongycastle 等 jar 各自带一份
            // META-INF 元数据，不去重时 :app:mergeJavaResource 会因重复条目直接失败。
            // 这些文件只是各库的许可证清单，与运行时行为无关，保留任意一份即可。
            excludes += setOf(
                "META-INF/DEPENDENCIES",
                "META-INF/LICENSE",
                "META-INF/LICENSE.txt",
                "META-INF/license.txt",
                "META-INF/NOTICE",
                "META-INF/NOTICE.txt",
                "META-INF/notice.txt",
                "META-INF/AL2.0",
                "META-INF/LGPL2.1",
                "META-INF/INDEX.LIST",
                "META-INF/ASL2.0",
                "META-INF/versions/9/OSGI-INF/MANIFEST.MF",
                "META-INF/*.kotlin_module"
            )
        }
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation(project(":minecraft"))
    implementation("androidx.browser:browser:1.9.0")
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("androidx.games:games-activity:4.4.2")
    // 游戏原生代码经 JNI 反射查找此包（Realms/静默登录路径）；
    // 原版 APK 自带它，宿主不打包会报 ClassNotFoundException。
    implementation("com.google.android.gms:play-services-games-v2:21.0.0")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    implementation("androidx.core:core-splashscreen:1.2.0")
    implementation("org.conscrypt:conscrypt-android:2.5.3")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.4.0")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.7.0")
}

apply(from = "tauri.build.gradle.kts")