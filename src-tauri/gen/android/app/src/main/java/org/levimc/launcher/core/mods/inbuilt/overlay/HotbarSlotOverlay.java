package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.content.Context;
import android.view.View;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class HotbarSlotOverlay extends BaseOverlayButton {
    public HotbarSlotOverlay() { super(null); }
    public HotbarSlotOverlay(android.app.Activity activity) { super(activity); }
    public static void preloadArtwork(android.content.Context context) {
    }

    public int getSlot() {
        return 0;
    }

    protected String getModId() {
        return null;
    }

    public String getOverlayConfigKey() {
        return null;
    }

    protected int getIconResource() {
        return 0;
    }

    protected long getShowDelayMillis() {
        return 0L;
    }

    protected void configureOverlayView(View view) {
    }

    protected void onOverlayGeometryChanged(int x, int y, int width, int height) {
    }

    protected void onButtonPressStart() {
    }

    protected void onButtonPressEnd() {
    }

    protected void onButtonClick() {
    }

    public void updateItemCount(int currentCount) {
    }

    public void setRenderVisible(boolean visible) {
    }

    public void hide() {
    }

    public void applyConfigurationChanges() {
    }
}
