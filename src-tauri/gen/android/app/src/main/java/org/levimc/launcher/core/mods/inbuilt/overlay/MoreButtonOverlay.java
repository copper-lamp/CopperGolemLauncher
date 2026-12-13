package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.graphics.Bitmap;
import android.view.View;
import org.levimc.launcher.core.mods.inbuilt.model.MoreButtonConfig;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class MoreButtonOverlay extends BaseOverlayButton {
    public MoreButtonOverlay() { super(null); }
    public MoreButtonOverlay(android.app.Activity activity) { super(activity); }
    public String getButtonId() {
        return null;
    }

    protected String getModId() {
        return null;
    }

    protected int getIconResource() {
        return 0;
    }

    protected void configureOverlayView(android.view.View view) {
    }

    protected void onButtonPressStart() {
    }

    protected void onButtonPressEnd() {
    }

    protected void onButtonClick() {
    }

    public void hide() {
    }

    public void applyConfigurationChanges() {
    }

    public static Bitmap createButtonBitmap(Activity activity, MoreButtonConfig config, boolean pressed) {
        return null;
    }
}
