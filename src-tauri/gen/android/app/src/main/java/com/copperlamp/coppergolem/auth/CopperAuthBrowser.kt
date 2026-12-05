package com.copperlamp.coppergolem.auth

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.util.Log
import androidx.browser.customtabs.CustomTabsClient
import androidx.browser.customtabs.CustomTabsIntent

/**
 * Microsoft 设备码授权页的打开策略。
 *
 * 依次尝试：
 * 1. Custom Tabs（附带临时会话标记，避免复用浏览器里已有的 Microsoft 登录态）；
 * 2. 系统默认浏览器（普通 `ACTION_VIEW`）；
 * 3. 应用内 WebView（[CopperAuthWebActivity]）。
 *
 * 前两级都由系统浏览器承载，授权完成后回到启动器即可；第三级保证在没有任何
 * 可用浏览器的设备上流程仍然能走完。
 */
object CopperAuthBrowser {
    private const val TAG = "CopperAuthBrowser"

    /** Chrome 自定义标签的临时会话开关（没有公开常量，浏览器按字符串识别）。 */
    private const val EXTRA_EPHEMERAL_BROWSING =
        "androidx.browser.customtabs.extra.EPHEMERAL_BROWSING"

    /** 允许 Custom Tabs 内的即时应用跳转，避免部分页面在标签页里被拦截。 */
    private const val EXTRA_ENABLE_INSTANT_APPS =
        "android.support.customtabs.extra.EXTRA_ENABLE_INSTANT_APPS"

    fun open(host: Activity, url: String) {
        if (openCustomTab(host, url)) return
        if (openSystemBrowser(host, url)) return
        openInApp(host, url)
    }

    fun openInApp(
        host: Activity,
        url: String,
        redirectUri: String? = null,
        resultFile: String? = null,
    ) {
        val intent = Intent(host, CopperAuthWebActivity::class.java)
            .putExtra(CopperAuthWebActivity.EXTRA_URL, url)
        if (!redirectUri.isNullOrBlank()) {
            intent.putExtra(CopperAuthWebActivity.EXTRA_REDIRECT_URI, redirectUri)
        }
        if (!resultFile.isNullOrBlank()) {
            intent.putExtra(CopperAuthWebActivity.EXTRA_RESULT_FILE, resultFile)
        }
        host.startActivity(intent)
    }

    private fun openCustomTab(host: Activity, url: String): Boolean {
        val packageName = try {
            CustomTabsClient.getPackageName(host, null)
        } catch (error: Throwable) {
            Log.w(TAG, "读取 Custom Tabs 浏览器失败", error)
            null
        } ?: return false

        return try {
            val intent = CustomTabsIntent.Builder().build()
            intent.intent.putExtra(EXTRA_EPHEMERAL_BROWSING, true)
            intent.intent.putExtra(EXTRA_ENABLE_INSTANT_APPS, true)
            intent.intent.setPackage(packageName)
            intent.launchUrl(host, Uri.parse(url))
            true
        } catch (error: Throwable) {
            // 部分设备声明了 Custom Tabs 服务却无法启动（被厂商裁剪、被禁用）。
            Log.w(TAG, "Custom Tabs 打开失败，回退系统浏览器", error)
            false
        }
    }

    private fun openSystemBrowser(host: Activity, url: String): Boolean {
        return try {
            host.startActivity(
                Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                    addCategory(Intent.CATEGORY_BROWSABLE)
                }
            )
            true
        } catch (error: ActivityNotFoundException) {
            Log.w(TAG, "没有可用的系统浏览器，回退应用内页面", error)
            false
        } catch (error: Throwable) {
            Log.w(TAG, "系统浏览器打开失败，回退应用内页面", error)
            false
        }
    }
}
