import { onMounted, onUnmounted, ref, watch, type Ref } from "vue";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { hasTauriInternals } from "../boot";

/** Share the native window state between the titlebar and desktop navigation. */
export function useWindowMaximized(isMobile: Readonly<Ref<boolean>>, mode: boolean | "fullscreen" = false) {
  const maximized = ref(false);
  let stop: (() => void) | undefined;

  onMounted(() => {
    stop = watch(isMobile, (mobile, _, onCleanup) => {
      if (mobile || !hasTauriInternals()) return;
      const appWindow = getCurrentWindow();
      let alive = true;
      let sequence = 0;
      let unlisten: (() => void) | undefined;
      const refresh = () => {
        const request = ++sequence;
        const nativeState = mode === "fullscreen"
          ? appWindow.isFullscreen()
          : mode
          ? Promise.allSettled([appWindow.isMaximized(), appWindow.isFullscreen()])
              .then((states) => states.some((state) => state.status === "fulfilled" && state.value))
          : appWindow.isMaximized();
        void nativeState.then((value) => {
          if (alive && request === sequence) maximized.value = value;
        }).catch(() => { /* Window can be closing. */ });
      };
      onCleanup(() => {
        alive = false;
        unlisten?.();
        maximized.value = false;
      });
      // Read immediately for an already-maximized window, then read again once
      // the listener is attached so a transition during registration isn't lost.
      refresh();
      void appWindow.onResized(refresh).then((dispose) => {
        if (!alive) return dispose();
        unlisten = dispose;
        refresh();
      }).catch(() => { /* Native listener unavailable. */ });
    }, { immediate: true });
  });
  onUnmounted(() => stop?.());
  return maximized;
}
