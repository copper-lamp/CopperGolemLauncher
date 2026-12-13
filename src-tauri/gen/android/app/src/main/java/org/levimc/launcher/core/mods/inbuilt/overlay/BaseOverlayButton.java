package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.util.Log;
import android.view.View;
import android.view.WindowManager;
import android.view.WindowManager.LayoutParams;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public abstract class BaseOverlayButton {
    private static final String TAG = "CopperOverlayButton";

    protected final Activity activity;
    protected View overlayView;
    protected WindowManager windowManager;
    protected WindowManager.LayoutParams wmParams;

    public BaseOverlayButton(Activity activity) {
        this.activity = activity;
    }

    protected int getButtonSizePx() {
        return 0;
    }

    protected int getButtonWidthPx() {
        return getButtonSizePx();
    }

    protected int getButtonHeightPx() {
        return getButtonSizePx();
    }

    protected float getWidthScale() {
        return 1.0f;
    }

    protected float getHeightScale() {
        return 1.0f;
    }

    protected float getButtonOpacity() {
        return 1.0f;
    }

    protected void applyOpacity() {
    }

    protected void updateLockState() {
    }

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
    protected abstract String getModId();

    protected int getLayoutResource() {
        return 0;
    }

    public void tick() {
    }

    public void pauseInput() {
    }

    protected void onOverlayGeometryChanged(int x, int y, int width, int height) {
    }

    protected long getShowDelayMillis() {
        return 0L;
    }

    protected boolean attachInsideActivityWindow() {
        return false;
    }

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
    public void show(int startX, int startY) {
        Log.i(TAG, "show() delegated to panel: " + getModId());
    }

    public void hide() {
    }

    public void setHudEditorMode(boolean active) {
    }

    public void setHudEditorSelected(boolean selected) {
    }

    public String getOverlayConfigKey() {
        String id = getModId();
        return id == null ? "" : id;
    }

    public int getCurrentButtonSizeDp() {
        return 0;
    }

    public void updatePosition(int x, int y) {
    }

    protected void savePosition(int x, int y) {
    }

    protected void sendKey(int keyCode) {
    }

    protected void sendKeyDown(int keyCode) {
    }

    protected void sendKeyUp(int keyCode) {
    }

    protected abstract int getIconResource();

    protected abstract void onButtonClick();

    protected void configureOverlayView(View view) {
    }

    protected void onButtonPressStart() {
    }

    protected void onButtonPressEnd() {
    }

    public void applyConfigurationChanges() {
    }

    protected void onButtonSizeChanged() {
    }
}
