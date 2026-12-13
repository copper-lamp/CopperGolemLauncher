package org.levimc.launcher.core.mods.inbuilt.manager;

import android.content.Context;
import java.util.List;
import org.levimc.launcher.core.mods.inbuilt.model.MoreButtonConfig;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class MoreButtonsManager {
    public static MoreButtonsManager getInstance(Context context) {
        return null;
    }

    public List<MoreButtonConfig> getButtons() {
        return null;
    }

    public MoreButtonConfig getButton(String id) {
        return null;
    }

    public boolean saveButton(MoreButtonConfig button) {
        return false;
    }

    public void deleteButton(String id) {
    }

    public static String recolorSvg(String svg, String color) {
        return null;
    }

    public static boolean looksLikeSvg(String svg) {
        return false;
    }
}
