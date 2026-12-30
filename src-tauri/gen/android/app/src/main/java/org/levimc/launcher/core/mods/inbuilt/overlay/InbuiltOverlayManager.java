package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.util.Log;
import android.view.KeyEvent;
import android.view.MotionEvent;

import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;

import com.copperlamp.coppergolem.game.CopperPanelBridge;

/**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
public final class InbuiltOverlayManager {
    private static final String TAG = "CopperOverlayCompat";

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
    public interface HudEditorSelectionListener {
        void onHudEditorSelectionChanged(int currentSizeDp);
    }

    private static volatile InbuiltOverlayManager instance;

    private final Activity activity;
    private final boolean modMenuEnabled;
    private final Map<String, ExternalButtonOverlay> externalButtonOverlayMap = new HashMap<>();
    private boolean hudEditorMode;
    private volatile HudEditorSelectionListener selectionListener;

    private InbuiltOverlayManager(Activity activity, boolean modMenuEnabled) {
        this.activity = activity;
        this.modMenuEnabled = modMenuEnabled;
    }

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
    public static synchronized InbuiltOverlayManager getInstance() {
        if (instance != null && android.os.Looper.myLooper() == android.os.Looper.getMainLooper()) {
            instance.refreshRuntimeVisibility();
        }
        return instance;
    }

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
    public static synchronized InbuiltOverlayManager attach(Activity activity, boolean modMenuEnabled) {
        if (instance == null || instance.activity != activity) {
            instance = new InbuiltOverlayManager(activity, modMenuEnabled);
            Log.i(TAG, "overlay compat attached");
        }
        return instance;
    }

    public static synchronized void detach() {
        instance = null;
    }

    public static synchronized void detach(Activity activity) {
        if (instance != null && instance.activity == activity) instance = null;
    }


    public void showModMenu() {
        if (!modMenuEnabled) return;
        CopperPanelBridge.INSTANCE.requestOpen();
    }

    public void hideModMenu() {
        CopperPanelBridge.INSTANCE.requestClose();
    }

    public void toggleModMenuFromButton() {
        CopperPanelBridge.INSTANCE.requestToggle();
    }

    public boolean isModMenuShowing() {
        return CopperPanelBridge.INSTANCE.isOpen();
    }


    public boolean handleKeyEvent(KeyEvent event) {
        if (event == null) return false;
        return CopperPanelBridge.INSTANCE.dispatchKeyToMods(
                event.getKeyCode(), event.getUnicodeChar(), event.getAction() == KeyEvent.ACTION_DOWN);
    }

    public boolean handleTouchEvent(MotionEvent event) {
        if (event == null) return false;
        return CopperPanelBridge.INSTANCE.dispatchTouchToMods(
                event.getActionMasked(), event.getPointerId(0), event.getX(), event.getY());
    }

    public boolean handleScrollEvent(float scrollDelta) {
        return CopperPanelBridge.INSTANCE.dispatchMouseToMods(0, true);
    }


    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
    public void handleExternalModuleToggle(String moduleId, boolean enabled) {
        if (android.os.Looper.myLooper() != android.os.Looper.getMainLooper()) {
            activity.runOnUiThread(() -> handleExternalModuleToggle(moduleId, enabled));
            return;
        }
        if (instance != this || activity.isFinishing() || activity.isDestroyed()) return;
        ExternalButtonOverlay.command(moduleId, ExternalButtonOverlay.VISIBILITY, enabled ? 1 : 0, 0, 0);
        refreshRuntimeVisibility();
    }

    public void handleModToggle(String modId, boolean enabled) {
        handleExternalModuleToggle(modId, enabled);
    }

    public boolean isModActive(String modId) {
        return CopperPanelBridge.INSTANCE.compatModuleEnabled(modId, false);
    }

    public void showEnabledOverlays() {
    }

    public void hideAllOverlays() {
        CopperPanelBridge.INSTANCE.requestClose();
    }

    public void refreshMoreButtons() {
    }

    public void refreshHotbarSlots() {
    }

    public void setMoreButtonsEditorOpen(boolean open) {
    }

    public void setLauncherHudHidden(boolean hidden) {
    }

    public void setHudEditorMode(boolean active) {
    }

    public void setHudEditorSelectionListener(HudEditorSelectionListener listener) {
        selectionListener = listener;
    }

    public int getSelectedHudEditorButtonSize() {
        return 0;
    }

    public void setSelectedHudEditorButtonSize(int sizeDp) {
        if (selectionListener != null) {
            selectionListener.onHudEditorSelectionChanged(sizeDp);
        }
    }

    public void applyConfigurationChanges(String modId) {
    }

    public void releaseKeybinds() {
    }

    public void releaseModMenuShortcut() {
    }

    public boolean handleModMenuShortcut(KeyEvent event) {
        return false;
    }

    public void openPojavControlsEditor() {
    }
    public boolean handleMouseEvent(MotionEvent event) {
        if (event == null) return false;
        return CopperPanelBridge.INSTANCE.dispatchMouseToMods(event.getButtonState(), true);
    }

    /**
 * Compat shim: mods reflectively look this class up by LeviLauncher package
 * name. A missing class leaves ClassNotFoundException on the JNI thread and
 * aborts the whole :game process. Public signatures are preserved; rendering
 * is delegated to CopperGolem's own in-game panel.
 */
    public void selectHudEditorOverlay(Object overlay) {
    }

    public void selectHudEditorDisplay(String modId) {
    }

    public void resetAllPositionsToCenter() {
    }

    public void refreshRuntimeVisibility() {
        if (android.os.Looper.myLooper() != android.os.Looper.getMainLooper()) {
            activity.runOnUiThread(this::refreshRuntimeVisibility);
            return;
        }
        if (instance != this || activity.isFinishing() || activity.isDestroyed()) return;
        hudEditorMode = CopperPanelBridge.INSTANCE.compatEditorActive();
        String[] buttons = CopperPanelBridge.INSTANCE.compatButtons();
        Set<String> present = new HashSet<>();
        for (int offset = 0; offset < buttons.length; offset += 3) {
            String id = buttons[offset];
            String module = buttons[offset + 1];
            String flags = buttons[offset + 2];
            if (flags.charAt(2) != '1' || flags.charAt(3) != '1') continue;
            present.add(id);
            ExternalButtonOverlay overlay = externalButtonOverlayMap.computeIfAbsent(id,
                    ignored -> new ExternalButtonOverlay(activity));
            overlay.syncState(id, module, flags.charAt(0) == '1', flags.charAt(1) == '1');
            overlay.setHudEditorMode(hudEditorMode);
        }
        externalButtonOverlayMap.keySet().retainAll(present);
    }

    public void tick() {
    }

    public void setActivityActive(boolean active) {
    }
}
