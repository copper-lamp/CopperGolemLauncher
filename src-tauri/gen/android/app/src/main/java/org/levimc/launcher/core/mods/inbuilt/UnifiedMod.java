package org.levimc.launcher.core.mods.inbuilt;

import java.util.List;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class UnifiedMod {
    public String getId() {
        return null;
    }

    public String getName() {
        return null;
    }

    public String getDescription() {
        return null;
    }

    public String getModId() {
        return null;
    }

    public String getGroupId() {
        return null;
    }

    public String getGroupName() {
        return null;
    }

    public Source getSource() {
        return null;
    }

    public String getStableKey() {
        return null;
    }

    public boolean isEnabled() {
        return false;
    }

    public List<ConfigEntry> getConfigEntries() {
        return null;
    }

    public boolean hasConfig() {
        return false;
    }

    public RuntimeConfigSchema getLocalConfigSchema() {
        return null;
    }

    public void setLocalConfigSchema(RuntimeConfigSchema schema) {
    }

    public long getRuntimeConfigSchemaRevision() {
        return 0L;
    }

    public void setRuntimeConfigSchemaRevision(long revision) {
    }

    public boolean openCustomConfig() {
        return false;
    }

    public void applyEnabled(boolean enabled) {
    }

    public void updateConfig(ConfigEntry config, String value) {
    }

    public void updateConfig(String key, String value) {
    }

    public ConfigEntry findConfigEntry(String key) {
        return null;
    }

    public void setRuntimeConfigValue(String key, String value) {
    }

    public String getConfigValue(String key, String fallback) {
        return null;
    }







        public static enum Source {
        INBUILT, EXTERNAL;
    }

    public static enum ConfigType {
        TOGGLE, SLIDER_INT, SLIDER_FLOAT, RADIO, COLOR, KEYBIND, TEXT, BUTTON;
    }

    public static interface EnabledHandler {
    }

    public static interface ConfigHandler {
    }

    public static interface ConfigOpenHandler {
    }

    public static class ConfigEntry {
        public String key;
        public String displayName;
        public ConfigType type;
        public String defaultValue;
        public String minValue;
        public String maxValue;
        public String currentValue;
        public String dependsOn;
        public ConfigEntry(String key, String displayName, ConfigType type, String defaultValue, String minValue, String maxValue, String currentValue, String dependsOn) {
            this.key = key;
            this.displayName = displayName;
            this.type = type;
            this.defaultValue = defaultValue;
            this.minValue = minValue;
            this.maxValue = maxValue;
            this.currentValue = currentValue;
            this.dependsOn = dependsOn;
        }
    }
}