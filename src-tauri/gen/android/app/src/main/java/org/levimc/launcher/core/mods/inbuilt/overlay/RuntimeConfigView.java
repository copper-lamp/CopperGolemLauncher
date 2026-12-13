package org.levimc.launcher.core.mods.inbuilt.overlay;

import org.levimc.launcher.core.mods.inbuilt.RuntimeConfigSchema;
import android.widget.TextView;
import android.widget.Button;
import android.widget.FrameLayout;
import android.view.ViewGroup;
import java.util.List;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class RuntimeConfigView {







        public static class CategoryAdapter {
        public void submit(List<RuntimeConfigSchema.Category> next) {  }
        public long getItemId(int position) { return 0L; }
        public CategoryHolder onCreateViewHolder(ViewGroup parent, int viewType) { return null; }
        public void onBindViewHolder(CategoryHolder holder, int position) {  }
        public int getItemCount() { return 0; }
    }

    public static class CategoryHolder {
        public TextView label = null;
    }

    public static class NodeAdapter {
        public void submit(List<RuntimeConfigSchema.Node> next) {  }
        public long getItemId(int position) { return 0L; }
        public NodeHolder onCreateViewHolder(ViewGroup parent, int viewType) { return null; }
        public void onBindViewHolder(NodeHolder holder, int position) {  }
        public int getItemCount() { return 0; }
    }

    public static class NodeHolder {
        public FrameLayout frame = null;
    }

    public static class OrderedAdapter {
        private final List<String> values = null;
        private final RuntimeConfigSchema.Node node = null;
        private final Runnable onListChanged = null;
        public long getItemId(int position) { return 0L; }
        public OrderedHolder onCreateViewHolder(ViewGroup parent, int viewType) { return null; }
        public void onBindViewHolder(OrderedHolder holder, int position) {  }
        public int getItemCount() { return 0; }
    }

    public static class OrderedHolder {
        public TextView label = null;
        public Button remove = null;
    }
}