package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.view.ViewGroup;
import androidx.recyclerview.widget.RecyclerView;
import java.util.List;
import java.util.Set;
import org.levimc.launcher.core.mods.inbuilt.UnifiedMod;
import android.widget.TextView;
import android.widget.ImageView;
import android.widget.ImageButton;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public class ModMenuAdapter  {
    public void refreshTheme() {
    }

    public void setOnModActionListener(OnModActionListener listener) {
    }

    public void setCompactMode(boolean compactMode) {
    }

    public void updateMods(List<UnifiedMod> mods, Set<String> favoriteKeys) {
    }

    public boolean isGroupHeader(int position) {
        return false;
    }

    public RecyclerView.ViewHolder onCreateViewHolder(ViewGroup parent, int viewType) {
        return null;
    }

    public void onBindViewHolder(RecyclerView.ViewHolder holder, int position) {
    }

    public int getItemViewType(int position) {
        return 0;
    }

    public long getItemId(int position) {
        return 0L;
    }

    public int getItemCount() {
        return 0;
    }





        public static interface OnModActionListener {
    }

    public static class MenuItem {
        public String groupId = null;
        public String groupName = null;
        public UnifiedMod mod = null;
        public boolean showGroupLabel = false;
        private MenuItem(String groupId, String groupName, UnifiedMod mod, boolean showGroupLabel) { this.groupId = groupId; this.groupName = groupName; this.mod = mod; this.showGroupLabel = showGroupLabel; }
        public static MenuItem group(String groupId, String groupName) { return null; }
        public static MenuItem mod(UnifiedMod mod, boolean showGroupLabel) { return null; }
        public boolean isGroup() { return false; }
        public String stableKey() { return null; }
    }

    public static class GroupViewHolder {
        public TextView title = null;
    }

    public static class ModViewHolder {
        public ImageView icon = null;
        public TextView name = null;
        public TextView description = null;
        public ModMenuToggle toggle = null;
        public TextView statusText = null;
        public TextView groupText = null;
        public ImageButton favoriteBtn = null;
        public ImageButton configBtn = null;
    }
}