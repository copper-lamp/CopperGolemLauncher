package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.view.MotionEvent;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class CpsDisplayOverlay {
    public void registerClick() {
    }

    public boolean handleTouchEvent(MotionEvent event) {
        return false;
    }

    public boolean handleMouseEvent(MotionEvent event) {
        return false;
    }

    public void show(int startX, int startY) {
    }

    public void setHudEditorMode(boolean active) {
    }

    public void updatePosition(int x, int y) {
    }

    public void hide() {
    }

    public void applyConfigurationChanges() {
    }

    public void setVisibility(int visibility) {
    }

    public void setRuntimeActive(boolean active) {
    }
}
