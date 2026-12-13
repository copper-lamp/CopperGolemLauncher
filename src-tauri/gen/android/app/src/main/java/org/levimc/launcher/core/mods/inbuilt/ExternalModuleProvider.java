package org.levimc.launcher.core.mods.inbuilt;

import android.app.Activity;
import java.util.List;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ExternalModuleProvider {
    public static List<UnifiedMod> load(Activity activity) {
        return null;
    }
}
