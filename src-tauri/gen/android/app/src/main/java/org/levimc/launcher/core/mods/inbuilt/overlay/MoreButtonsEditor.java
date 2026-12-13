package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.content.Intent;
import org.levimc.launcher.core.mods.inbuilt.manager.InbuiltModManager;
import org.levimc.launcher.core.mods.inbuilt.manager.MoreButtonsManager;
import org.levimc.launcher.core.mods.inbuilt.model.MoreButtonConfig;
import android.widget.TextView;
import android.widget.ImageView;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.EditText;
import android.view.View;
import android.graphics.Bitmap;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class MoreButtonsEditor {
    public static void show(Activity activity) {
    }

    public static void onResume() {
    }

    public static boolean closeEditor() {
        return false;
    }

    public static boolean onActivityResult(int requestCode, int resultCode, Intent data) {
        return false;
    }




        public static class EditorHost {
        private final Activity activity = null;
        private final MoreButtonsManager manager = null;
        private Runnable backAction = null;
        private EditPage currentEdit = null;
        public void handleBack() {  }
        public void close() {  }
        public void dispose() {  }
        public void showMain() {  }
        public void showEdit(MoreButtonConfig config, boolean isNew) {  }
        public void showEditPage(EditPage page) {  }
        public void showKeyPicker(EditPage page) {  }
        public void showHardwareCapture(EditPage page) {  }
        public void showTutorial() {  }
        private LinearLayout toolbar(String titleText, String backText, Runnable action) { return null; }
        private void replace(View view) {  }
    }

    public static class EditPage {
        private final EditorHost host = null;
        private final Activity activity = null;
        private final MoreButtonsManager manager = null;
        private final InbuiltModManager inbuilt = null;
        private final MoreButtonConfig working = null;
        private final boolean isNew = false;
        private ImageView preview = null;
        private Bitmap previewBitmap = null;
        private TextView normalFile = null;
        private TextView pressedFile = null;
        private Button keyButton = null;
        private EditText nameInput = null;
        private boolean previewPressed = false;
        private int buttonSize = 0;
        private int opacity = 0;
        private boolean locked = false;
        private boolean showEverywhere = false;
        public View build() { return null; }
        public void syncName() {  }
        public void acceptSvg(android.net.Uri uri, boolean pressed) { }
        public void dispose() {  }
        private void pickSvg(boolean pressed) {  }
        private void save() {  }
        private void updatePreview() {  }
    }

    public static interface IntConsumer {
    }
}