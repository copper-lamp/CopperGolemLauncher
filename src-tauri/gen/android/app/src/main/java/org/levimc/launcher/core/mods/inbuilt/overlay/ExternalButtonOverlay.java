package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.util.Log;
import android.view.View;

import com.copperlamp.coppergolem.game.CopperPanelBridge;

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
    private boolean iconVisible;
    private View overlayView;

    static final int VISIBILITY = 0;
    static final int POSITION = 1;
    static final int OPACITY = 2;
    static final int BACKGROUND = 3;
    static final int CLICK = 4;

    static void command(String id, int command, int x, int y, float value) {
        if (id != null && !id.isEmpty()) {
            CopperPanelBridge.INSTANCE.compatButtonCommand(id, command, x, y, value);
        }
    }

    void syncState(String id, String owner, boolean buttonActive, boolean hasIcon) {
        buttonId = id;
        moduleId = owner;
        active = buttonActive;
        iconVisible = hasIcon;
        if (overlayView == null) overlayView = new ButtonStyleView(activity);
    }

    protected void onButtonClick() {
        command(buttonId, CLICK, active ? 1 : 0, 0, 0);
    }

    // Mods call View setters via JNI. The view forwards visual properties to the EGL panel.
    private final class ButtonStyleView extends View {
        ButtonStyleView(Activity context) { super(context); }

        @Override
        public void setAlpha(float alpha) {
            if (getAlpha() == alpha) return;
            super.setAlpha(alpha);
            command(buttonId, OPACITY, 0, 0, alpha);
        }

        @Override
        public void setBackgroundColor(int color) {
            command(buttonId, BACKGROUND, color, 0, 0);
        }
    }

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
        updatePosition(startX, startY);
        command(moduleId, VISIBILITY, 1, 0, 0);
    }

    public void hide() {
        command(moduleId, VISIBILITY, 0, 0, 0);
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
        command(buttonId, POSITION, x, y, 0);
    }

    public void pauseInput() {
    }

    public int getCurrentButtonSizeDp() {
        return 0;
    }

    public String getOverlayConfigKey() {
        return buttonId == null ? "" : "external_button:" + buttonId;
    }
}
