package org.levimc.launcher.preloader;

import android.util.Log;

import java.io.File;

/**
 * 兼容层：部分 Levi 模组会用反射按 LL 的包名查找这个类来转发输入。
 *
 * 关键点：这些 native 方法**已经由上游 preloader 导出**（InputJni.cpp），
 * 签名完全一致，所以这里只需要一个同名 Java 类把它们接出来，无需改 native。
 * 全部调用都吞掉 UnsatisfiedLinkError，缺库时返回安全默认值，绝不让异常
 * 留在 JNI 上——那会导致 CheckJNI abort 整个进程。
 */
public final class PreloaderInput {
    private static final String TAG = "CopperPreloaderInput";

    private static native boolean nativeOnTouch(int action, int pointerId, float x, float y);
    private static native boolean nativeOnKeyEvent(int keyCode, int unicodeChar, boolean isKeyDown);
    private static native boolean nativeOnTextInput(String text);
    private static native boolean nativeOnMouse(int button, boolean isDown);
    private static native void nativeOnDocumentResult(boolean success, String path, String displayName, String error);
    private static native void nativeSetActivity(Object activity);
    private static native void nativeClearActivity();
    private static native boolean nativeIsPauseMenuOpen();
    private static native boolean nativeIsHudScreenOpen();
    private static native boolean nativeIsShowingMenu();
    private static native boolean nativeShouldForceGlobalModMenu();
    private static native void nativeConfigureSignatureRules(String rulesPath, String minecraftVersion);
    private static native void nativePrepareRuntime();

    private PreloaderInput() {}

    public static void prepareRuntime() {
        try {
            nativePrepareRuntime();
        } catch (UnsatisfiedLinkError error) {
            Log.w(TAG, "prepareRuntime unavailable");
        }
    }

    public static void configureSignatureRules(File rulesFile, String minecraftVersion) {
        try {
            nativeConfigureSignatureRules(
                    rulesFile == null ? "" : rulesFile.getAbsolutePath(),
                    minecraftVersion == null ? "" : minecraftVersion);
        } catch (UnsatisfiedLinkError error) {
            Log.w(TAG, "configureSignatureRules unavailable");
        }
    }

    public static boolean onTouch(int action, int pointerId, float x, float y) {
        try {
            return nativeOnTouch(action, pointerId, x, y);
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }

    public static boolean onKeyEvent(int keyCode, int unicodeChar, boolean isKeyDown) {
        try {
            return nativeOnKeyEvent(keyCode, unicodeChar, isKeyDown);
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }

    public static boolean onTextInput(String text) {
        try {
            return nativeOnTextInput(text);
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }

    public static boolean onMouse(int button, boolean isDown) {
        try {
            return nativeOnMouse(button, isDown);
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }

    public static void onDocumentResult(boolean success, String path, String displayName, String error) {
        try {
            nativeOnDocumentResult(success, path, displayName, error);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    public static void setActivity(Object activity) {
        try {
            nativeSetActivity(activity);
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    public static void clearActivity() {
        try {
            nativeClearActivity();
        } catch (UnsatisfiedLinkError ignored) {
        }
    }

    public static boolean isPauseMenuOpen() {
        try {
            return nativeIsPauseMenuOpen();
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }

    public static boolean isHudScreenOpen() {
        try {
            return nativeIsHudScreenOpen();
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }

    public static boolean isShowingMenu() {
        try {
            return nativeIsShowingMenu();
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }

    public static boolean shouldForceGlobalModMenu() {
        try {
            return nativeShouldForceGlobalModMenu();
        } catch (UnsatisfiedLinkError error) {
            return false;
        }
    }
}
