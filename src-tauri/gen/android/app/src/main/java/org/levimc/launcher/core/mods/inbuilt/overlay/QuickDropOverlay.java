package org.levimc.launcher.core.mods.inbuilt.overlay;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class QuickDropOverlay extends BaseOverlayButton {
    public QuickDropOverlay() { super(null); }
    public QuickDropOverlay(android.app.Activity activity) { super(activity); }
    protected String getModId() {
        return null;
    }

    protected int getIconResource() {
        return 0;
    }

    protected void onButtonPressStart() {
    }

    protected void onButtonPressEnd() {
    }

    protected void onButtonClick() {
    }

    public void hide() {
    }
}
