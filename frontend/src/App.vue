<script setup lang="ts">
// 应用外壳：内核就绪前显示启动加载页（含随机提示），就绪后按平台形态渲染。
//
// 主界面仍等内核就绪才挂载；就绪后加载遮罩叠在主界面上淡出。
//
// 两态布局（见 docs/平台适配.md 2.5）：
// - 桌面：左导航（最大化时可展开）+ 标题栏 + 内容区；移动横屏保持单 icon；
// - 移动竖屏：标题栏（无窗口控件，无左导航）+ 内容区 + 底部标签栏。
// 内容区与页面组件完全共用，仅外壳取向不同。
//
// 为什么移动横屏不用底部栏而直接复用桌面左导航：
// 1. 安卓端已锁定横屏（见 AndroidManifest.xml），横屏是移动端唯一的落点；
// 2. 竖屏的「纵向 flex 外壳」会让内容区的高度由 flex-grow 决定，而 Chromium
//    不把它当作**确定高度**，页面根的 `height:100%` 于是退化成 auto，滚动容器
//    永远撑到内容高度、无法滚动。桌面「横向外壳 + align-items:stretch」给的是
//    确定高度，滚动链路才成立。复用同一套外壳顺带消掉了这个坑（真机实测）。

import { computed, defineAsyncComponent, ref, watch } from "vue";
import TitleBar from "./components/TitleBar.vue";
import SideNav from "./components/SideNav.vue";
import MobileNav from "./components/MobileNav.vue";
import ToastHost from "./components/ToastHost.vue";
import LoadingScreen from "./components/LoadingScreen.vue";
import ErrorTipsHost from "./components/ErrorTipsHost.vue";
import { diagnosticOpen } from "./diag";
import { useUpdate } from "./composables/useUpdate";
import { androidStoragePending, androidStorageStatus, isAndroidStorageStartup } from "./composables/useAndroidStorageStatus";
import GlobalImportHost from "./components/GlobalImportHost.vue";
import GamePrerequisitesHost from "./components/GamePrerequisitesHost.vue";
import { useKernelReady } from "./composables/useKernelReady";
import { usePlatform } from "./composables/usePlatform";
import { useWindowMaximized } from "./composables/useWindowMaximized";
import RouteTransition from "./components/RouteTransition.vue";

const UpdateDialog = defineAsyncComponent(() => import("./components/update/UpdateDialog.vue"));
const DiagnosticOverlay = defineAsyncComponent(() => import("./components/DiagnosticOverlay.vue"));
const AndroidStorageRecovery = defineAsyncComponent({
  loader: () => import("./components/AndroidStorageRecovery.vue"),
  loadingComponent: LoadingScreen,
  delay: 0,
});
const { panelOpen } = useUpdate();
const updateRequested = ref(false);
const diagnosticRequested = ref(false);
watch(panelOpen, open => { if (open) updateRequested.value = true; }, { immediate: true });
watch(diagnosticOpen, open => { if (open) diagnosticRequested.value = true; }, { immediate: true });

const { isKernelReady } = useKernelReady();
const { isMobile, isLandscape, isAndroid } = usePlatform();
const mobileWindow = computed(() => isAndroidStorageStartup || isMobile.value);
const maximized = useWindowMaximized(mobileWindow);
const fullscreen = useWindowMaximized(mobileWindow, "fullscreen");
</script>

<template>
  <!-- 加载页占满整个窗口（含标题栏区域），此时窗口尚无内容可拖拽 -->
  <AndroidStorageRecovery v-if="androidStorageStatus?.mode === 'recovery'" :error="androidStorageStatus.error" />
  <template v-else-if="isKernelReady">

  <!-- 桌面 / 移动横屏：左导航 + 标题栏 + 内容区（同一套外壳） -->
  <div v-if="!isMobile || isLandscape" class="app-shell" :class="{ 'app-shell--expanded-window': !isMobile && !isAndroid && (maximized || fullscreen), 'app-shell--fullscreen': !isMobile && !isAndroid && fullscreen }">
    <SideNav :detailed="!isMobile && !isAndroid && (maximized || fullscreen)" :resizable="!isMobile && !isAndroid && (maximized || fullscreen)" />
    <div class="app-main">
      <TitleBar :maximized="maximized" />
      <main class="app-content">
        <RouteTransition />
      </main>
    </div>
    <ToastHost />
  </div>

  <!-- 移动竖屏：标题栏 + 内容区 + 底部标签栏 -->
  <div v-else class="app-shell app-shell--mobile">
    <div class="app-main">
      <TitleBar />
      <main class="app-content">
        <RouteTransition />
      </main>
    </div>
    <MobileNav />
    <ToastHost />
  </div>

  </template>

  <Transition name="startup-overlay">
    <LoadingScreen v-if="!isKernelReady && androidStorageStatus?.mode !== 'recovery'" class="startup-overlay" />
  </Transition>

  <template v-if="!androidStoragePending && androidStorageStatus?.mode !== 'recovery'">
    <!-- 更新弹窗：与两态布局平级，仅在用户点击标题栏的更新按钮后出现 -->
    <UpdateDialog v-if="updateRequested" />
    <GamePrerequisitesHost />

    <!-- 启动诊断面板：覆盖在最上层，引导失败时自动出现 -->
    <DiagnosticOverlay v-if="diagnosticRequested" />
    <ErrorTipsHost />
    <GlobalImportHost />
  </template>
</template>

<style scoped>
.startup-overlay {
  position: fixed;
  inset: 0;
  z-index: 1000;
}
.startup-overlay-leave-active { transition: opacity 300ms ease; pointer-events: none; }
.startup-overlay-leave-to { opacity: 0; }
@media (prefers-reduced-motion: reduce) {
  .startup-overlay-leave-active { transition: none; }
}

.app-main {
  flex: 1;
  display: flex;
  flex-direction: column;
  min-width: 0;
  /* Allow the vertical shell to size the main area above MobileNav. */
  min-height: 0;
}

.app-content {
  flex: 1;
  min-height: 0;
  overflow: hidden;
}

.app-route {
  width: 100%;
  height: 100%;
  min-width: 0;
  min-height: 0;
}

/* 移动端为纵向：内容 + 底部标签栏上下排布。 */
.app-shell--mobile {
  flex-direction: column;
}
</style>