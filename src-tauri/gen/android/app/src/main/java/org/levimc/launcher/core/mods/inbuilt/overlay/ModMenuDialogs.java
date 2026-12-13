package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.widget.LinearLayout;
import android.widget.FrameLayout;
import android.view.View;
import android.view.ViewGroup;
import android.view.KeyEvent;
import java.lang.ref.WeakReference;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ModMenuDialogs {





        public static interface Selection {
    }

    public static interface ColorSelection {
    }

    public static class Popover {
        public ViewGroup host = null;
        public View anchor = null;
        public PopupRoot root = null;
        private final LinearLayout body = null;
        private final int widthDp = 0;
        private final FrameLayout layer = null;
        private final WeakReference<View> previousFocus = null;
        private final int previousAccessibility = 0;
        private final android.view.ViewTreeObserver.OnGlobalLayoutListener layoutListener = null;
        private boolean showing = false;
        public void show() {  }
        private void position() {  }
        public View getContentView() { return null; }
        public boolean isShowing() { return false; }
        public void dismiss() {  }
    }

    public static class PopupRoot {
        public View.OnKeyListener capture = null;
        public boolean dispatchKeyEvent(KeyEvent event) { return false; }
    }
}