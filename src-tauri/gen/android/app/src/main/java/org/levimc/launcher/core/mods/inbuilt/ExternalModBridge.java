package org.levimc.launcher.core.mods.inbuilt;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ExternalModBridge {
    public static int getExternalModCount() {
        return 0;
    }

    public static boolean isFloatingModMenuButtonHidden() {
        return false;
    }

    public static String getExternalModInfo(int index) {
        return null;
    }

    public static String getExternalModsInfo() {
        return null;
    }

    public static String getExternalModConfigSchema(String moduleId) {
        return null;
    }

    public static long getExternalModConfigSchemaRevision(String moduleId) {
        return 0L;
    }

    public static void toggleExternalMod(String moduleId, boolean enabled) {
    }

    public static void setExternalModConfig(String moduleId, String key, String value) {
    }

    public static int getExternalButtonCount() {
        return 0;
    }

    public static String getExternalButtonInfo(int index) {
        return null;
    }

    public static void dispatchExternalButtonEvent(String buttonId, int event, float value) {
    }

    public static byte[] getExternalButtonIconBytes(String buttonId, int width, int height, boolean active) {
        return null;
    }

    public static ExternalButton getExternalButton(int index) {
        return null;
    }

    public static HudEditorElement[] getHudEditorElements() {
        return null;
    }

    public static void setHudSurfaceSize(float width, float height) {
    }

    public static long getDrawCommandsRevision() {
        return 0L;
    }

    public static DrawCommand[] getDrawCommands() {
        return null;
    }

    public static DrawCommand[] getHudDrawCommands(DrawCommand[] previous) {
        return null;
    }




        public static class ExternalButton {
        public static final int BEHAVIOR_CLICK = 0;
        public static final int BEHAVIOR_HOLD = 0;
        public static final int BEHAVIOR_TOGGLE = 0;
        public static final int EVENT_CLICK = 0;
        public static final int EVENT_DOWN = 0;
        public static final int EVENT_UP = 0;
        public static final int EVENT_STATE_CHANGED = 0;
        public static final int EVENT_SCROLL = 0;
        public static final int STYLE_KEYCAP = 0;
        public static final int STYLE_ACCENT = 0;
        public static final int ICON_AUTO = 0;
        public static final int ICON_PNG = 0;
        public static final int ICON_WEBP = 0;
        public static final int ICON_SVG = 0;
        public static final int ICON_RESOURCE = 0;
        public String buttonId = null;
        public String moduleId = null;
        public String displayName = null;
        public String modId = null;
        public String label = null;
        public int androidKeyCode = 0;
        public int behavior = 0;
        public boolean defaultVisible = false;
        public boolean moduleEnabled = false;
        public int stylePreset = 0;
        public int normalBgColor = 0;
        public int activeBgColor = 0;
        public int borderColor = 0;
        public int textColor = 0;
        public int activeTextColor = 0;
        public float widthScale = 0f;
        public float heightScale = 0f;
        public boolean hasIcon = false;
        public int iconFormat = 0;
        public boolean hideLabelWhenIconPresent = false;
        public String positionKey() { return null; }
    }

    public static class DrawCommand {
        public static final int TYPE_TEXT = 0;
        public static final int TYPE_RECT = 0;
        public static final int TYPE_LINE = 0;
        public static final int TYPE_RECT_FILLED = 0;
        public static final int TYPE_CIRCLE_FILLED = 0;
        public static final int TYPE_TRIANGLE_FILLED = 0;
        public static final int TYPE_IMAGE = 0;
        public int type = 0;
        public float x = 0f; public float y = 0f; public float w = 0f; public float h = 0f;
        public float x3 = 0f; public float y3 = 0f;
        public int color = 0;
        public float size = 0f;
        public String text = null;
        public String moduleId = null;
        public String fontId = null;
        public String imageId = null;
    }

    public static class HudEditorElement {
        public static final int SNAP_GRID = 0;
        public static final int SNAP_ELEMENTS = 0;
        public static final int SNAP_SCREEN_CENTER = 0;
        public String moduleId = null;
        public String elementId = null;
        public String displayName = null;
        public String positionKeyX = null;
        public String positionKeyY = null;
        public String snapGroup = null;
        public float x = 0f; public float y = 0f; public float width = 0f; public float height = 0f;
        public float gridSize = 0f;
        public float snapThreshold = 0f;
        public float gridGap = 0f;
        public int snapFlags = 0;
    }
}