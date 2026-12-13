package org.levimc.launcher.core.mods.inbuilt;

import java.util.List;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class RuntimeConfigSchema {
    public static RuntimeConfigSchema parse(String json) {
        return null;
    }





        public static class Category {
        public final String id = null;
        public final String title = null;
        public final String description = null;
    }

    public static class Option {
        public final String value = null;
        public final String label = null;
        public final String description = null;
        public final String key = null;
        public final boolean disabled = false;
        public final String currentValue = null;
        public final boolean hasCurrentValue = false;
    }

    public static class Condition {
        public final String key = null;
        public final String op = null;
        public final String value = null;
    }

    public static class Node {
        public final String id = null;
        public final String key = null;
        public final String category = null;
        public final String section = null;
        public final String title = null;
        public final String description = null;
        public final String type = null;
        public final String style = null;
        public final String defaultValue = null;
        public final String currentValue = null;
        public final boolean hasCurrentValue = false;
        public final String minValue = null;
        public final String maxValue = null;
        public final String step = null;
        public final String unit = null;
        public final String placeholder = null;
        public final String actionValue = null;
        public final int maxLength = 0;
        public final boolean advanced = false;
        public final boolean disabled = false;
        public final boolean searchable = false;
        public final boolean allowReorder = false;
        public final boolean colorAlpha = false;
        public final boolean collapsible = false;
        public final List<Option> options = null;
        public final List<Condition> visibleWhen = null;
        public final List<Condition> enabledWhen = null;
        public final String signature = null;
    }
}