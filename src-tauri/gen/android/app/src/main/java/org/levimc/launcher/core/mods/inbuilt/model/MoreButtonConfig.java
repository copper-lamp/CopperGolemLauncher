package org.levimc.launcher.core.mods.inbuilt.model;

import org.json.JSONObject;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class MoreButtonConfig {
    public String overlayKey() {
        return null;
    }

    public MoreButtonConfig copy() {
        return null;
    }

    public JSONObject toJson() {
        return null;
    }

    public static MoreButtonConfig fromJson(JSONObject json) {
        return null;
    }

    public static boolean isSupportedMapping(int code) {
        return false;
    }
}
