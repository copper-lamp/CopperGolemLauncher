package com.microsoft.xal.browser;

/**
 * XAL 授权浏览器与游戏宿主之间的同进程回调桥。
 *
 * <p>授权流程结束后 {@link BrowserLaunchActivity#finishOperation} 只负责结束自己，
 * 不会把游戏任务带回前台；此时 XAL 任务一旦清空，系统会回到上一个任务（通常是浏览器），
 * 用户需要自己找回来。这里提供一个纯静态、同进程（都在 {@code :game} 进程）的钩子，
 * 由游戏宿主的 {@code CopperGameActivity} 注册，授权结束时通知它把游戏任务移到前台。
 *
 * <p>不做跨进程通信：XAL 原生会话、浏览器 Activity、游戏 Activity 都在
 * {@code :game} 进程内，静态字段即可。
 *
 * <p>未注册时（冷进程或游戏已退出）静默返回，不尝试拉起任何界面，避免打开一个
 * 没有原生运行时的空壳游戏页。
 */
public final class GameRedirectBridge {

    /** 授权浏览器结束后的回调。 */
    public interface Handler {
        /** 在 {@code :game} 主线程被调用，实现方负责把游戏任务带回前台。 */
        void onAuthBrowserFinished();
    }

    private static volatile Handler sHandler;

    private GameRedirectBridge() {}

    public static void register(Handler handler) {
        sHandler = handler;
    }

    public static void unregister(Handler handler) {
        if (sHandler == handler) {
            sHandler = null;
        }
    }

    /** 由 {@link BrowserLaunchActivity} 在操作结束时调用；任何异常都不得影响 XAL 回调。 */
    static void notifyFinished() {
        Handler handler = sHandler;
        if (handler == null) return;
        try {
            handler.onAuthBrowserFinished();
        } catch (Throwable ignored) {
            // 回前台失败不能掩盖 XAL 自身的授权结果。
        }
    }
}
