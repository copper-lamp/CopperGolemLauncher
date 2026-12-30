package org.levimc.launcher.core.mods.inbuilt.manager;

import android.content.Context;
import android.content.SharedPreferences;
import android.view.KeyEvent;

import com.copperlamp.coppergolem.game.CopperPanelBridge;

import java.util.Collections;
import java.util.HashSet;
import java.util.Set;
import java.lang.Math;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public final class InbuiltModManager {
    private static final String PREFS_NAME = "inbuilt_mods_prefs";
    private static final String KEY_AUTOSPRINT_KEY = "autosprint_key";
    private static final String KEY_INBUILT_KEYBIND_PREFIX = "inbuilt_keybind_";
    private static final String KEY_OVERLAY_BUTTON_SIZE_PREFIX = "overlay_button_size_";
    private static final String KEY_OVERLAY_OPACITY_PREFIX = "overlay_opacity_";
    private static final String KEY_NOTIFICATIONS_ENABLED = "notifications_enabled";
    private static final String KEY_MOD_MENU_OPACITY = "mod_menu_opacity";
    private static final String KEY_MOD_MENU_BUTTON_OPACITY = "mod_menu_button_opacity";
    private static final String KEY_MOD_MENU_COMPACT = "mod_menu_compact";
    private static final String KEY_MOD_MENU_KEYBIND = "mod_menu_keybind";
    private static final String KEY_PAUSE_MENU_ONLY = "pause_menu_only";
    private static final String KEY_HIDE_LAUNCHER_HUD = "hide_launcher_hud_with_minecraft";
    private static final String KEY_FAVORITE_MOD_KEYS = "favorite_mod_keys";
    private static final String KEY_INBUILT_MOD_ENABLED_PREFIX = "inbuilt_mod_enabled_";
    private static final String KEY_EXTERNAL_MODULE_ENABLED_PREFIX = "external_module_enabled_";
    private static final String KEY_FPS_UNLOCKER_TARGET = "fps_unlocker_target";
    private static final String KEY_ZOOM_LEVEL = "zoom_level";
    private static final String KEY_ZOOM_KEYBIND = "zoom_keybind";
    private static final String KEY_ZOOM_TRANSITION_DURATION = "zoom_transition_duration";
    private static final String KEY_CURSOR_SENSITIVITY = "cursor_sensitivity";

    public static final int MAX_TARGET_FPS = 1000;

    private static volatile InbuiltModManager instance;

    private final SharedPreferences prefs;

    private InbuiltModManager(Context context) {
        prefs = context.getApplicationContext().getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
    }

    public static InbuiltModManager getInstance(Context context) {
        if (instance == null) {
            synchronized (InbuiltModManager.class) {
                if (instance == null) instance = new InbuiltModManager(context);
            }
        }
        return instance;
    }

    public int getAutoSprintKeybind() {
        return prefs.getInt(KEY_AUTOSPRINT_KEY, KeyEvent.KEYCODE_UNKNOWN);
    }

    public void setAutoSprintKeybind(int keyCode) {
        prefs.edit().putInt(KEY_AUTOSPRINT_KEY, keyCode).apply();
    }

    public int getDefaultInbuiltModKeybind(String modId) {
        return KeyEvent.KEYCODE_UNKNOWN;
    }

    public int getInbuiltModKeybind(String modId) {
        return prefs.getInt(KEY_INBUILT_KEYBIND_PREFIX + modId, KeyEvent.KEYCODE_UNKNOWN);
    }

    public void setInbuiltModKeybind(String modId, int keyCode) {
        prefs.edit().putInt(KEY_INBUILT_KEYBIND_PREFIX + modId, keyCode).apply();
    }

    public int getOverlayButtonSize(String modId) {
        return prefs.getInt(KEY_OVERLAY_BUTTON_SIZE_PREFIX + modId, 0);
    }

    public void setOverlayButtonSize(String modId, int sizeDp) {
        prefs.edit().putInt(KEY_OVERLAY_BUTTON_SIZE_PREFIX + modId, sizeDp).apply();
    }

    public int getOverlayOpacity(String modId) {
        return prefs.getInt(KEY_OVERLAY_OPACITY_PREFIX + modId, 100);
    }

    public void setOverlayOpacity(String modId, int opacity) {
        prefs.edit().putInt(KEY_OVERLAY_OPACITY_PREFIX + modId, opacity).apply();
    }

    public boolean isLauncherHudHideEnabled() {
        return prefs.getBoolean(KEY_HIDE_LAUNCHER_HUD, false);
    }

    public void setLauncherHudHideEnabled(boolean enabled) {
        prefs.edit().putBoolean(KEY_HIDE_LAUNCHER_HUD, enabled).apply();
    }

    public boolean isNotificationsEnabled() {
        return prefs.getBoolean(KEY_NOTIFICATIONS_ENABLED, true);
    }

    public void setNotificationsEnabled(boolean enabled) {
        prefs.edit().putBoolean(KEY_NOTIFICATIONS_ENABLED, enabled).apply();
    }

    public int getModMenuOpacity() {
        return prefs.getInt(KEY_MOD_MENU_OPACITY, 100);
    }

    public void setModMenuOpacity(int opacity) {
        prefs.edit().putInt(KEY_MOD_MENU_OPACITY, opacity).apply();
    }

    public int getModMenuButtonOpacity() {
        return prefs.getInt(KEY_MOD_MENU_BUTTON_OPACITY, 100);
    }

    public void setModMenuButtonOpacity(int opacity) {
        prefs.edit().putInt(KEY_MOD_MENU_BUTTON_OPACITY, opacity).apply();
    }

    public boolean isModMenuCompact() {
        return prefs.getBoolean(KEY_MOD_MENU_COMPACT, false);
    }

    public void setModMenuCompact(boolean compact) {
        prefs.edit().putBoolean(KEY_MOD_MENU_COMPACT, compact).apply();
    }

    public int getModMenuKeybind() {
        return prefs.getInt(KEY_MOD_MENU_KEYBIND, KeyEvent.KEYCODE_UNKNOWN);
    }

    public void setModMenuKeybind(int keyCode) {
        prefs.edit().putInt(KEY_MOD_MENU_KEYBIND, keyCode).apply();
    }

    public boolean isPauseMenuOnly() {
        return prefs.getBoolean(KEY_PAUSE_MENU_ONLY, false);
    }

    public void setPauseMenuOnly(boolean enabled) {
        prefs.edit().putBoolean(KEY_PAUSE_MENU_ONLY, enabled).apply();
    }

    public Set<String> getFavoriteModKeys() {
        Set<String> stored = prefs.getStringSet(KEY_FAVORITE_MOD_KEYS, null);
        return stored == null ? Collections.emptySet() : new HashSet<>(stored);
    }

    public void setModFavorite(String favoriteKey, boolean favorite) {
        Set<String> next = new HashSet<>(getFavoriteModKeys());
        if (favorite) next.add(favoriteKey);
        else next.remove(favoriteKey);
        prefs.edit().putStringSet(KEY_FAVORITE_MOD_KEYS, next).apply();
    }

    public boolean resolveInbuiltModEnabled(String modId, boolean defaultEnabled) {
        return prefs.getBoolean(KEY_INBUILT_MOD_ENABLED_PREFIX + modId, defaultEnabled);
    }

    public void setInbuiltModEnabled(String modId, boolean enabled) {
        prefs.edit().putBoolean(KEY_INBUILT_MOD_ENABLED_PREFIX + modId, enabled).apply();
    }

    public boolean resolveExternalModuleEnabled(String moduleId, boolean defaultEnabled) {
        boolean fallback = prefs.getBoolean(KEY_EXTERNAL_MODULE_ENABLED_PREFIX + moduleId, defaultEnabled);
        return CopperPanelBridge.INSTANCE.compatModuleEnabled(moduleId, fallback);
    }

    public void setExternalModuleEnabled(String moduleId, boolean enabled) {
        prefs.edit().putBoolean(KEY_EXTERNAL_MODULE_ENABLED_PREFIX + moduleId, enabled).apply();
        CopperPanelBridge.INSTANCE.compatButtonCommand(moduleId, 5, enabled ? 1 : 0, 0, 0);
    }

    public int getOverlayPositionX(String key, int fallback) {
        int[] position = CopperPanelBridge.INSTANCE.compatPosition(buttonId(key));
        return position == null ? fallback : position[0];
    }

    public int getOverlayPositionY(String key, int fallback) {
        int[] position = CopperPanelBridge.INSTANCE.compatPosition(buttonId(key));
        return position == null ? fallback : position[1];
    }

    public void setOverlayPosition(String key, int x, int y) {
        CopperPanelBridge.INSTANCE.compatButtonCommand(buttonId(key), 1, x, y, 0);
    }

    private static String buttonId(String key) {
        String prefix = "external_button:";
        return key.startsWith(prefix) ? key.substring(prefix.length()) : key;
    }

    public int getFpsUnlockerTarget() {
        return prefs.getInt(KEY_FPS_UNLOCKER_TARGET, 60);
    }

    public void setFpsUnlockerTarget(int target) {
        prefs.edit().putInt(KEY_FPS_UNLOCKER_TARGET, Math.min(target, MAX_TARGET_FPS)).apply();
    }

    public int getZoomLevel() {
        return prefs.getInt(KEY_ZOOM_LEVEL, 0);
    }

    public void setZoomLevel(int level) {
        prefs.edit().putInt(KEY_ZOOM_LEVEL, level).apply();
    }

    public int getZoomKeybind() {
        return prefs.getInt(KEY_ZOOM_KEYBIND, KeyEvent.KEYCODE_UNKNOWN);
    }

    public void setZoomKeybind(int keyCode) {
        prefs.edit().putInt(KEY_ZOOM_KEYBIND, keyCode).apply();
    }

    public int getZoomTransitionDuration() {
        return prefs.getInt(KEY_ZOOM_TRANSITION_DURATION, 0);
    }

    public void setZoomTransitionDuration(int duration) {
        prefs.edit().putInt(KEY_ZOOM_TRANSITION_DURATION, duration).apply();
    }

    public int getCursorSensitivity() {
        return prefs.getInt(KEY_CURSOR_SENSITIVITY, 100);
    }

    public void setCursorSensitivity(int sensitivity) {
        prefs.edit().putInt(KEY_CURSOR_SENSITIVITY, sensitivity).apply();
    }
}
