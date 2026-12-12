package com.microsoft.xal.androidjava;

import android.content.Context;
import android.util.Base64;

import org.jetbrains.annotations.NotNull;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;

public class Storage {
    private static final String XAL_TITLE = "Xal.1739947436.Production.";

    // Rust 原子写入账号列表，最后发布接管标记。标记和唯一活动账号必须一致，
    // 否则不能使用上一个账号的目录或切换到启动器设备密钥。
    private static File getManagedAccountDirectory(@NotNull Context context) {
        File xalRoot = new File(context.getApplicationContext().getFilesDir(), "xal");
        File marker = new File(xalRoot, ".copper-managed.json");
        if (!marker.isFile()) return null;
        try {
            String managedAccount = new JSONObject(readJson(marker)).getString("accountId");
            JSONArray accounts = new JSONArray(readJson(new File(xalRoot, "Xal.Accounts.json")));
            JSONObject active = null;
            for (int i = 0; i < accounts.length(); i++) {
                JSONObject account = accounts.getJSONObject(i);
                if (!account.optBoolean("active", false)) continue;
                if (active != null) return null;
                active = account;
            }
            if (active == null || managedAccount.trim().isEmpty()
                    || !managedAccount.equals(active.getString("id"))) return null;

            String userId = active.getString("msUserId");
            if (userId.trim().isEmpty()) return null;
            String accountKey = Base64.encodeToString(userId.getBytes(StandardCharsets.UTF_8),
                    Base64.URL_SAFE | Base64.NO_PADDING | Base64.NO_WRAP);
            File directory = new File(xalRoot, accountKey);
            if (!new File(directory, XAL_TITLE + "Default.json").isFile()
                    || !new File(directory, XAL_TITLE + "Msa." + accountKey + ".json").isFile()
                    || !new File(directory, XAL_TITLE + "RETAIL.User." + accountKey + ".json").isFile()
                    || !new File(directory, "Xal.Production.RETAIL.DeviceIdentity.json").isFile()) {
                return null;
            }
            return directory;
        } catch (IOException | org.json.JSONException e) {
            // 无可用导出：保留游戏自己的登录流程，不创建受管目录。
            return null;
        }
    }

    private static String readJson(File file) throws IOException {
        try (FileInputStream input = new FileInputStream(file);
             ByteArrayOutputStream output = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[4096];
            int count;
            while ((count = input.read(buffer)) != -1) {
                output.write(buffer, 0, count);
            }
            return output.toString(StandardCharsets.UTF_8.name());
        }
    }

    public static boolean isLauncherManaged(@NotNull Context context) {
        return getManagedAccountDirectory(context) != null;
    }

    @NotNull
    public static String getStoragePath(@NotNull Context context) {
        File managedDirectory = getManagedAccountDirectory(context);
        // XAL 在受管模式下直接从账号子目录找缓存；普通模式保留实例隔离。
        return managedDirectory != null ? managedDirectory.getAbsolutePath() : context.getFilesDir().getPath();
    }
}
