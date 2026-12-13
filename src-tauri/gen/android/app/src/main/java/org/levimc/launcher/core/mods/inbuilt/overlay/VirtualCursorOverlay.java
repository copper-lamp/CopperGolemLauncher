package org.levimc.launcher.core.mods.inbuilt.overlay;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class VirtualCursorOverlay extends BaseOverlayButton {
    public VirtualCursorOverlay() { super(null); }
    public VirtualCursorOverlay(android.app.Activity activity) { super(activity); }
    protected boolean attachInsideActivityWindow() {
        return false;
    }

    protected String getModId() {
        return null;
    }

    protected int getIconResource() {
        return 0;
    }

    protected int getLayoutResource() {
        return 0;
    }

    protected float getWidthScale() {
        return 0f;
    }

    protected float getHeightScale() {
        return 0f;
    }

    protected void onButtonClick() {
    }

    public void hide() {
    }
}
