package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.content.Context;
import android.view.ViewGroup;
import java.lang.Runnable;
import org.levimc.launcher.core.mods.inbuilt.UnifiedMod;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ModConfigView {
    public static void render(Context context, ViewGroup container, UnifiedMod mod, Runnable onConfigChanged) {
    }

    public static void render(Context source, ViewGroup container, UnifiedMod mod, boolean compact, Runnable onConfigChanged) {
    }
}
