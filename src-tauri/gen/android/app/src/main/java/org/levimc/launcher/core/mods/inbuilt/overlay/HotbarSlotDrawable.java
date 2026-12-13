package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.graphics.Canvas;
import android.graphics.drawable.Drawable;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class HotbarSlotDrawable extends Drawable {
    public void setColorFilter(android.graphics.ColorFilter filter) {}
    public void setAlpha(int alpha) {}
    public int getOpacity() { return android.graphics.PixelFormat.TRANSLUCENT; }
    public void draw(Canvas canvas) {
    }
}
