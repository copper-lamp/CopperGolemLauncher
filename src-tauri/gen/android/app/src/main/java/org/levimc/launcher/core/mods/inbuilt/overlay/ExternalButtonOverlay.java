package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.util.Log;

/**
 * 兼容层：模组会在 PLMod_Load 期间用 FindClass 反射查找这个类来创建 HUD 按钮。
 *
 * 找不到时 ClassNotFoundException 留在 JNI 上，CheckJNI 直接 abort 整个 :game
 * 进程——levi freecam / bedrocktools 的闪退就是这条路径。
 *
 * 这里保留 LL 的类名与构造签名，但**不用 Android View 画悬浮按钮**：
 * 按钮本身的创建/绘制/命中由铜傀儡 C++ 面板负责（数据源同为 preloader 的
 * 按钮注册表）。本类只保留模组可能调用的方法，行为转发到 ExternalModBridge。
 */
public class ExternalButtonOverlay {
    private static final String TAG = "CopperExtButton";

    /** 与 LL 的 ExternalModBridge.ExternalButton 同名字段，供反射读取。 */
    public String buttonId;
    public String moduleId;
    public String displayName;
    public String modId;
    public String label;
    public int androidKeyCode;
    public int behavior;
    public boolean defaultVisible = true;
    public boolean moduleEnabled = true;

    protected final Activity activity;
    protected boolean hudEditorMode;
    protected boolean active;

    public ExternalButtonOverlay(Activity activity) {
        this.activity = activity;
    }

    /** 兼容 LL 的构造：第二个参数是 ExternalModBridge.ExternalButton。 */
    public ExternalButtonOverlay(Activity activity, Object button) {
        this.activity = activity;
        if (button != null) {
            try {
                Class<?> type = button.getClass();
                buttonId = readString(type, button, "buttonId");
                moduleId = readString(type, button, "moduleId");
                displayName = readString(type, button, "displayName");
                modId = readString(type, button, "modId");
                label = readString(type, button, "label");
                androidKeyCode = readInt(type, button, "androidKeyCode");
                behavior = readInt(type, button, "behavior");
            } catch (Throwable error) {
                Log.w(TAG, "cannot read button fields: " + error.getClass().getSimpleName());
            }
        }
    }

    private static String readString(Class<?> type, Object target, String field) {
        try {
            return (String) type.getField(field).get(target);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static int readInt(Class<?> type, Object target, String field) {
        try {
            return type.getField(field).getInt(target);
        } catch (Throwable ignored) {
            return 0;
        }
    }

    public String getButtonId() {
        return buttonId;
    }

    public String getModuleId() {
        return moduleId;
    }

    /** 按钮的显示与命中由 C++ 面板处理，这些调用保持无副作用、不崩。 */
    public void show(int startX, int startY) {
    }

    public void hide() {
    }

    public void tick() {
    }

    public void setHudEditorMode(boolean mode) {
        hudEditorMode = mode;
    }

    public void setHudEditorSelected(boolean selected) {
    }

    public void applyConfigurationChanges() {
    }

    public void updatePosition(int x, int y) {
    }

    public void pauseInput() {
    }

    public int getCurrentButtonSizeDp() {
        return 0;
    }

    public String getOverlayConfigKey() {
        return buttonId == null ? "" : buttonId;
    }
}
