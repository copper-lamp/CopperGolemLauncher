package com.copperlamp.coppergolem

import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.content.FileProvider
import java.io.File

/**
 * 系统安装器桥：把内核下载并校验过的 APK 交给 PackageInstaller 覆盖安装。
 *
 * 存在的理由：Android 不允许应用替换自身 APK。唯一的更新通道是把文件交给系统
 * 安装器，由用户在系统界面确认；覆盖安装会保留应用数据（实例、设置、存档都在
 * files/ 下，不随 APK 替换丢失）。
 *
 * content URI 必须由 FileProvider 生成：直接传 file:// 在 targetSdk 24+ 会抛
 * FileUriExposedException，安装器也拿不到读权限。authority 与 AndroidManifest 的
 * FileProvider 声明一致，路径必须落在 file_paths.xml 声明的专用更新目录下。
 */
object CopperApkInstaller {
    private const val TAG = "CopperApkInstaller"
    private const val MIME_APK = "application/vnd.android.package-archive"

    /** 应用上下文。内核在 Rust 工作线程触发安装，拿不到 Activity，只能用 Application。 */
    @Volatile
    private var appContext: Context? = null

    /** 由 CopperCoreApplication.onCreate 注入；早于任何更新请求。 */
    @JvmStatic
    fun attach(context: Context) {
        appContext = context.applicationContext
    }

    /**
     * 打开系统安装界面。返回值只表示「系统接受并拉起了安装界面」，
     * 真正装成与否由用户在系统界面决定，应用侧拿不到结果。
     */
    @JvmStatic
    fun install(path: String): Boolean {
        val context = appContext
        if (context == null) {
            Log.e(TAG, "应用上下文尚未注入，无法安装更新包")
            return false
        }
        return try {
            val root = File(context.filesDir, "copper-update-packages").canonicalFile
            val file = File(path).canonicalFile
            if (!file.toPath().startsWith(root.toPath()) || !file.isFile || file.extension.lowercase() != "apk") {
                Log.e(TAG, "更新包不存在: $path")
                return false
            }
            val authority = context.packageName + ".fileprovider"
            val uri = FileProvider.getUriForFile(context, authority, file)
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, MIME_APK)
                clipData = android.content.ClipData.newRawUri("launcher-update", uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                // 用 Application 上下文启动必须带 NEW_TASK，否则抛 AndroidRuntimeException。
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
            true
        } catch (error: Exception) {
            Log.e(TAG, "打开系统安装器失败: " + (error.message ?: error.javaClass.simpleName))
            false
        }
    }
}
