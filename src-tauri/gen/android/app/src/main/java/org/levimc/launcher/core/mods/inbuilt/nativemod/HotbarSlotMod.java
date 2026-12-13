package org.levimc.launcher.core.mods.inbuilt.nativemod;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class HotbarSlotMod {
    public static boolean initialize() {
        return false;
    }

    public static void setEnabled(boolean enabled) {
    }

    public static void setItemIconsEnabled(boolean enabled) {
    }

    public static boolean areItemIconsAvailable() {
        return false;
    }

    public static void setOverlayEnabled(boolean enabled) {
    }

    public static int getGameplayVisibilityState() {
        return 0;
    }

    public static void setSlotState(int slot, float x, float y, float width, float height, float surfaceWidth, float surfaceHeight, float alpha, boolean visible, boolean pressed) {
    }

    public static boolean hasItem(int slot) {
        return false;
    }

    public static int getItemCount(int slot) {
        return 0;
    }

    public static void copyItemCounts(int[] destination) {
    }

    public static void clearSlot(int slot) {
    }
}
