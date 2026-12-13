package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.util.Log;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ExternalButtonOverlay {
    private static final String TAG = "CopperExtButton";

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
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

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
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

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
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
