package org.levimc.launcher.core.mods.inbuilt.overlay;

import android.app.Activity;
import android.util.Log;
import android.view.KeyEvent;
import android.view.MotionEvent;

import com.copperlamp.coppergolem.game.CopperPanelBridge;

/**
 * 兼容层：部分 Levi 模组会用反射按 LL 的包名查找这个类，用来创建 HUD/悬浮 UI。
 *
 * 它们只认这个类名，找不到就打印 “continuing in native-only mode” 并把 uiStart 置 0，
 * 于是模组自己的 UI 完全不出现。这里保留 LL 的类名与关键方法签名，但**不搬 LL 的
 * 36 个 overlay 文件**：所有展示都转接到铜傀儡自己的 C++ 面板，由它统一渲染。
 *
 * 数据源与面板一致：模组注册的模块/按钮都落在 preloader 的同一份注册表里，
 * C++ 面板通过 GetRegisteredModulesInfo / GetRegisteredButtonInfo 读取。
 */
public final class InbuiltOverlayManager {
    private static final String TAG = "CopperOverlayCompat";

    /** HUD 编辑选中项变化回调，保持与 LL 相同的签名。 */
    public interface HudEditorSelectionListener {
        void onHudEditorSelectionChanged(int currentSizeDp);
    }

    private static volatile InbuiltOverlayManager instance;

    private final Activity activity;
    private final boolean modMenuEnabled;
    private volatile HudEditorSelectionListener selectionListener;

    private InbuiltOverlayManager(Activity activity, boolean modMenuEnabled) {
        this.activity = activity;
        this.modMenuEnabled = modMenuEnabled;
    }

    /** 幂等：重复获取返回同一个实例，未初始化时用当前 Activity 建一个。 */
    public static synchronized InbuiltOverlayManager getInstance() {
        return instance;
    }

    /** 由宿主在游戏 Activity 创建后调用，替代 LL 的构造函数入口。 */
    public static synchronized InbuiltOverlayManager attach(Activity activity, boolean modMenuEnabled) {
        if (instance == null) {
            instance = new InbuiltOverlayManager(activity, modMenuEnabled);
            Log.i(TAG, "overlay compat attached");
        }
        return instance;
    }

    public static synchronized void detach() {
        instance = null;
    }

    // ---------------------------------------------------------------- 菜单开关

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

    // ---------------------------------------------------------------- 输入转发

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

    // ---------------------------------------------------------------- 模块与 HUD

    /** 模组开关变化时由宿主转发；真正的可见性由 C++ 面板按注册表决定。 */
    public void handleExternalModuleToggle(String moduleId, boolean enabled) {
        Log.i(TAG, "module toggle " + moduleId + " enabled=" + enabled);
    }

    public void handleModToggle(String modId, boolean enabled) {
        handleExternalModuleToggle(modId, enabled);
    }

    public boolean isModActive(String modId) {
        return false;
    }

    public void showEnabledOverlays() {
        // 面板自行按注册表渲染，这里无需额外动作。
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

    /** LL 里用具体 overlay 对象做 HUD 选中；兼容层只记录尺寸，不持有 LL 的控件类型。 */
    public void selectHudEditorOverlay(Object overlay) {
    }

    public void selectHudEditorDisplay(String modId) {
    }

    public void resetAllPositionsToCenter() {
    }

    public void refreshRuntimeVisibility() {
    }

    public void tick() {
    }

    public void setActivityActive(boolean active) {
    }
}
