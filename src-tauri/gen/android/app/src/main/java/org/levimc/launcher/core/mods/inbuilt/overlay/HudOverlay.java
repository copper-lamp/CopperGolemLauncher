package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.graphics.Canvas;
import android.view.MotionEvent;
import android.view.View;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class HudOverlay  {
    public void setRuntimeActive(boolean active) {
    }

    protected void onVisibilityChanged(View changedView, int visibility) {
    }

    protected void onWindowVisibilityChanged(int visibility) {
    }

    protected void onDetachedFromWindow() {
    }

    public void show() {
    }

    public void hide() {
    }

    public void setHudEditorMode(boolean active) {
    }

    public boolean isHudEditorMode() {
        return false;
    }

    protected void onSizeChanged(int w, int h, int oldw, int oldh) {
    }

    public boolean onTouchEvent(android.view.MotionEvent event) {
        return false;
    }

    protected void onDraw(Canvas canvas) {
    }



        public static class SnapPosition {
        public float x = 0f;
        public float y = 0f;
    }

    public static class ModuleBounds {
        public float left = 0f;
        public float top = 0f;
        public float right = 0f;
        public float bottom = 0f;
        public void include(ModuleBounds other) {  }
        public boolean contains(float x, float y) { return false; }
        public float width() { return 0f; }
        public float height() { return 0f; }
        public float centerX() { return 0f; }
        public float centerY() { return 0f; }
    }
}