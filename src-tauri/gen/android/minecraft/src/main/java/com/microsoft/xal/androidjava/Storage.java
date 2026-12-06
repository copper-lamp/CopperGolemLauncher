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
        boolean takeover = isLauncherManaged(context);

        File xalRoot;
        if (takeover) {
            File internalXal = new File(context.getApplicationContext().getFilesDir(), "xal");

            if (!internalXal.exists()) internalXal.mkdirs();
            xalRoot = internalXal;

            String activeMsUserId = null;
            File accountsFile = new File(xalRoot, "Xal.Accounts.json");
            if (accountsFile.exists() || new File(accountsFile.getPath() + ".bak").exists()) {
                try (FileInputStream fis = new AtomicFile(accountsFile).openRead();
                     ByteArrayOutputStream body = new ByteArrayOutputStream()) {
                    byte[] buffer = new byte[8192];
                    int count;
                    while ((count = fis.read(buffer)) != -1) {
                        body.write(buffer, 0, count);
                    }
                    JSONArray arr = new JSONArray(body.toString(StandardCharsets.UTF_8.name()));
                    for (int i = 0; i < arr.length(); i++) {
                        JSONObject account = arr.optJSONObject(i);
                        // 只认 active 账户：导出器保证有且只有一个 active，
                        // 兜底取第一个会让游戏读到别的账户的凭证目录。
                        if (account == null || !account.optBoolean("active", false)) continue;
                        String userId = account.optString("msUserId", "");
                        if (!userId.isEmpty()) {
                            activeMsUserId = userId;
                            break;
                        }
                    }
                } catch (Exception ignored) {}
            }

            if (activeMsUserId != null && !activeMsUserId.isEmpty()) {
                String b64 = Base64.encodeToString(
                        activeMsUserId.getBytes(StandardCharsets.UTF_8),
                       Base64.URL_SAFE | Base64.NO_PADDING | Base64.NO_WRAP
                );
                File userDir = new File(xalRoot, b64);
                if (!userDir.exists()) userDir.mkdirs();
                return userDir.getAbsolutePath();
            }
            return xalRoot.getAbsolutePath();
        }

        return context.getApplicationContext().getFilesDir().getPath();
    }
}
