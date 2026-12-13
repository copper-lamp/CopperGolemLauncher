package org.levimc.launcher.core.mods.inbuilt.overlay;

import org.levimc.launcher.core.mods.inbuilt.UnifiedMod;
import java.util.List;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ModMenuOverlay {
    public void setCallback(ModMenuCallback callback) {
    }

    public void show() {
    }

    public void refreshMods() {
    }

    public void hide() {
    }

    public boolean isShowing() {
        return false;
    }





        public static enum ModuleFilter {
        ALL, FAVORITES, ENABLED, INBUILT, EXTERNAL;
    }

    public static enum MenuSection {
        MODULES, SETTINGS, CONFIG, HUD_EDITOR;
    }

    public static interface ModMenuCallback {
    }

    public static class GroupedMods {
        public void add(UnifiedMod mod, boolean favorite) {  }
        public void appendTo(List<UnifiedMod> target) {  }
        private void sort(List<UnifiedMod> mods) {  }
    }
}