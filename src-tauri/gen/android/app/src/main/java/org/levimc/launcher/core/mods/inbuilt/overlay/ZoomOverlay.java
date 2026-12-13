package org.levimc.launcher.core.mods.inbuilt.overlay;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ZoomOverlay extends BaseOverlayButton {
    public ZoomOverlay() { super(null); }
    public ZoomOverlay(android.app.Activity activity) { super(activity); }
    protected String getModId() {
        return null;
    }

    protected int getIconResource() {
        return 0;
    }

    public void show(int startX, int startY) {
    }

    public void initializeForKeyboard() {
    }

    protected void onButtonClick() {
    }

    public void onKeyDown() {
    }

    public void onKeyUp() {
    }

    public void onScroll(float delta) {
    }

    public void hide() {
    }

    public boolean isZooming() {
        return false;
    }

    public void applyConfigurationChanges() {
    }

    public boolean isInitialized() {
        return false;
    }
}
