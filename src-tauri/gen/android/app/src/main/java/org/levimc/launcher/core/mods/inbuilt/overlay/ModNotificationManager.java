package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.widget.TextView;
import android.view.WindowManager;
import android.view.View;
import android.widget.ProgressBar;
import android.animation.ObjectAnimator;
import android.view.WindowManager.LayoutParams;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ModNotificationManager {
    public void show(String modName, String modId) {
    }

    public void show(String modName, String modId, boolean enabled) {
    }

    public void hideAll() {
    }


        public static class NotificationEntry {
        public String id = null;
        public View view = null;
        public WindowManager.LayoutParams params = null;
        public Runnable dismiss = null;
        public ObjectAnimator progress = null;
        public int height = 0;
        public int position = 0;
        public boolean removed = false;
        public long shownAt = 0L;
        public ProgressBar bar = null;
        public TextView message = null;
    }
}