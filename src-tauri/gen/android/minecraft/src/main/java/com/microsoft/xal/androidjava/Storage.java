package com.microsoft.xal.androidjava;

import android.content.Context;
import android.content.SharedPreferences;
import android.util.AtomicFile;
import android.util.Base64;

import org.jetbrains.annotations.NotNull;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.nio.charset.StandardCharsets;

public class Storage {
    /**
     * 是否由启动器接管登录。
     *
     * 优先看启动器写入的标记文件：它只在凭证确实导出成功后才出现，比设置开关
     * 更接近事实。旧版的 feature_settings 判定保留为兼容回退。
     */
    private static boolean isLauncherManaged(@NotNull Context context) {
        try {
            File marker = new File(
                    context.getApplicationContext().getFilesDir(), "xal/.copper-managed.json");
            if (marker.isFile()) return true;
        } catch (Throwable ignored) {
        }
        try {
            SharedPreferences sp = context.getSharedPreferences("feature_settings", Context.MODE_PRIVATE);
            String json = sp.getString("settings_json", null);
            if (json != null) {
                JSONObject obj = new JSONObject(json);
                return obj.optBoolean("launcherManagedMcLoginEnabled", false);
            }
        } catch (Throwable ignored) {
        }
        return false;
    }

    @NotNull
    public static String getStoragePath(@NotNull Context context) {
        if (isLauncherManaged(context)) {
            // 原生 XAL 会把该返回值当作根目录，再自行拼 "xal" 作为
            // 账号/令牌缓存目录。这里必须返回应用级 filesDir，而不是
            // 实例级 getFilesDir()（会被 CopperGameActivity 重定向到
            // <instance>/game/files），否则游戏读不到 Rust 导出到
            // <app filesDir>/xal 的凭证。
            return context.getApplicationContext().getFilesDir().getAbsolutePath();
        }
        return context.getFilesDir().getPath();
    }
}
