<script setup lang="ts">
// 左导航：最大化桌面可展开；移动横屏保留原有纯图标与安全区。
import { computed, ref } from "vue";
import { RouterLink } from "vue-router";
import { useRoute } from "vue-router";
import NavIcon from "./NavIcon.vue";
import DownloadNavIcon from "./DownloadNavIcon.vue";
const route = useRoute();
import { navigationScopeOf } from "../composables/useNavigationTrail";

import { useI18n } from "../i18n";
import { getModuleNav } from "../modules/registry";

const { t } = useI18n();
const navScope = computed(() => navigationScopeOf(route));
const moduleNav = computed(() => getModuleNav().map((item) => ({
  ...item,
  active: navScope.value === `module:${item.moduleId ?? item.id}`,
  label: item.title?.() ?? t(item.titleKey ?? item.id),
})));

const props = defineProps<{ detailed?: boolean; resizable?: boolean }>();
const MIN_WIDTH = 64;
const MAX_WIDTH = 288;
const preferredWidth = ref<number>();
const drag = ref<{ pointer: number; x: number; width: number }>();
const width = computed(() => preferredWidth.value ?? (props.detailed ? 192 : MIN_WIDTH));
const showLabels = computed(() => props.resizable ? width.value >= 144 : props.detailed);

function setWidth(value: number) {
  preferredWidth.value = Math.round(Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, value)));
}

function startResize(event: PointerEvent) {
  if (!event.isPrimary || event.button !== 0 || drag.value) return;
  const edge = event.currentTarget as HTMLElement;
  const actualWidth = edge.parentElement?.offsetWidth ?? width.value;
  edge.setPointerCapture(event.pointerId);
  drag.value = { pointer: event.pointerId, x: event.clientX, width: actualWidth };
  event.preventDefault();
}

function resize(event: PointerEvent) {
  const active = drag.value;
  if (!active || active.pointer !== event.pointerId) return;
  setWidth(active.width + event.clientX - active.x);
}

function stopResize(event: PointerEvent) {
  if (drag.value?.pointer !== event.pointerId) return;
  if (event.type === "pointerup" && event.clientX !== drag.value.x) resize(event);
  drag.value = undefined;
}

function resizeWithKey(event: KeyboardEvent) {
  switch (event.key) {
    case "ArrowLeft": setWidth(width.value - 12); break;
    case "ArrowRight": setWidth(width.value + 12); break;
    case "Home": setWidth(MIN_WIDTH); break;
    case "End": setWidth(MAX_WIDTH); break;
    default: return;
  }
  event.preventDefault();
}
</script>

<template>
  <nav
    class="side-nav"
    :class="{ 'side-nav--detailed': showLabels, 'side-nav--resizing': drag }"
    :style="resizable && preferredWidth !== undefined ? { width: `${width}px` } : undefined"
  >
    <div id="copper-side-nav-links" class="side-nav__links">
    <div class="side-nav__top">
      <RouterLink to="/" class="side-nav__logo" :title="t('nav.launcher')" :aria-label="t('nav.launcher')">
        <img src="/app-256.png" width="26" height="26" alt="" aria-hidden="true" />
        <span class="side-nav__label" aria-hidden="true">{{ t('nav.launcher') }}</span>
      </RouterLink>
      <RouterLink
        v-for="item in moduleNav"
        :key="item.id"
        :to="item.path"
        class="side-nav__item"
        :class="{ 'side-nav__item--current': item.active }"
        :title="item.label"
        :aria-label="item.label"
      >
        <NavIcon
          :id="item.id"
          :fallback="item.icon"
          :size="22"
          :active="item.active"
        />
        <span class="side-nav__label" aria-hidden="true">{{ item.label }}</span>
      </RouterLink>
    </div>
    <div class="side-nav__bottom">
      <RouterLink
        id="copper-nav-downloads"
        to="/downloads"
        class="side-nav__item"
        :title="t('nav.downloads')"
        :aria-label="t('nav.downloads')"
      >
        <DownloadNavIcon :size="22" :active="route.path === '/downloads'" />
        <span class="side-nav__label" aria-hidden="true">{{ t('nav.downloads') }}</span>
      </RouterLink>
      <RouterLink
        to="/settings"
        class="side-nav__item"
        :title="t('nav.settings')"
        :aria-label="t('nav.settings')"
      >
        <NavIcon id="settings" :size="22" :active="route.path === '/settings'" />
        <span class="side-nav__label" aria-hidden="true">{{ t('nav.settings') }}</span>
      </RouterLink>
    </div>
    </div>
    <div
      v-if="resizable"
      class="side-nav__edge"
      role="separator"
      tabindex="0"
      aria-orientation="vertical"
      aria-controls="copper-side-nav-links"
      :aria-label="t('nav.resize')"
      :aria-valuemin="MIN_WIDTH"
      :aria-valuemax="MAX_WIDTH"
      :aria-valuenow="width"
      @pointerdown="startResize"
      @pointermove="resize"
      @pointerup="stopResize"
      @pointercancel="stopResize"
      @lostpointercapture="stopResize"
      @keydown="resizeWithKey"
    />
  </nav>
</template>

<style scoped>
.side-nav {
  position: relative;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  width: var(--copper-nav-w);
  flex-shrink: 0;
  background: var(--copper-material-panel);
  -webkit-backdrop-filter: var(--copper-material-panel-filter);
  backdrop-filter: var(--copper-material-panel-filter);
  box-shadow: 2px 0 10px color-mix(in srgb, #000 4%, transparent);
  transition: width 240ms var(--copper-easing);
}

.side-nav--detailed { width: 192px; }
.side-nav--resizing { transition: none; user-select: none; }
.side-nav__edge {
  position: absolute;
  inset: 0 0 0 auto;
  z-index: 2;
  width: 8px;
  cursor: col-resize;
  touch-action: none;
}
.side-nav__edge:focus-visible { outline: 2px solid var(--copper-accent); outline-offset: -2px; }

.side-nav__links {
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  flex: 1;
  min-height: 0;
  gap: 6px;
  padding: var(--copper-space-3) 0;
  overflow: hidden auto;
  scrollbar-width: none;
}

.side-nav__top,
.side-nav__bottom {
  flex-shrink: 0;
}

.side-nav__label {
  display: none;
}

/* Keep the icon column stationary while the row and its label expand. */
html[data-form-factor="desktop"] .side-nav :is(.side-nav__item, .side-nav__logo) {
  display: grid;
  grid-template-columns: 40px minmax(0, 1fr);
  justify-items: center;
  width: calc(100% - 24px);
}

html[data-form-factor="desktop"] .side-nav .side-nav__label {
  display: block;
  justify-self: stretch;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 0.875rem;
  font-weight: 500;
  opacity: 0;
  transform: translateX(-4px);
  transition: opacity 140ms var(--copper-easing), transform 200ms var(--copper-easing);
}

html[data-form-factor="desktop"] .side-nav--detailed .side-nav__label {
  margin-inline-end: 8px;
  opacity: 1;
  transform: none;
}

html[data-form-factor="desktop"] .side-nav :is(.side-nav__item--current, .side-nav__item.router-link-active) .side-nav__label {
  font-weight: 700;
}

.side-nav__logo .side-nav__label {
  color: var(--copper-text);
  font-weight: 650;
}

/*
 * 移动端（安卓锁定横屏）左侧安全区就是刘海 / 挖孔所在。
 *
 * 外壳在移动端不再为左侧预留 padding（见 base.css），所以导航的边框盒本来就从
 * 屏幕物理边缘开始。这里只需「加宽 + 等量内边距」：内容盒宽度仍是原来的导航
 * 宽度，图标位置不变，而**导航自身的 `--copper-surface` 背景一路铺进刘海区**——
 * 否则那一段会露出外壳的页面底色，看起来就是「标签页左边的刘海区域没有覆盖」。
 *
 * 不能用负外边距把导航往左推：`.app-shell` 带 `overflow: hidden`，越界部分会被裁掉。
 * 桌面端 inset 恒为 0，本规则等价于无操作。
 */
html[data-form-factor="mobile"] .side-nav {
  padding-left: var(--copper-safe-left);
  width: calc(var(--copper-nav-w) + var(--copper-safe-left));
}

.side-nav__top {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
}

/*
 * 透明底图标，容器只负责 hover 反馈与点击区，不加底色以免切掉图标透明边缘。
 * 品牌区与功能区分开：Logo 下方留 16px（6px 项间距 + 10px 额外间隔），
 * 让「我是谁」和「能去哪」在视觉上成为两组。
 */
.side-nav__logo {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  margin-bottom: 10px;
  border-radius: 12px;
  text-decoration: none;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.side-nav__logo img {
  width: 26px;
  height: 26px;
}

.side-nav__logo:hover {
  background: var(--copper-hover);
  transform: scale(1.06);
}

.side-nav__logo:active {
  transform: scale(0.96);
}

.side-nav__bottom {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
}

/*
 * 导航项与标题栏控件共用一套度量：40px 命中框 / 12px 圆角 / 24px 以内的图标。
 * 底色默认透明，状态只靠微色阶（hover 一档，选中用主题色 14% 混合），不描边。
 */
.side-nav__item {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  border-radius: 12px;
  color: var(--copper-text-secondary);
  text-decoration: none;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.side-nav__item:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

/* 选中 = 主题色淡底 + 主题色图标；不再用纯黑，暗色主题下也成立。 */
.side-nav__item.router-link-active {
  color: var(--copper-accent-text);
  background: color-mix(in srgb, var(--copper-accent) 14%, transparent);
}

.side-nav__item.router-link-active:hover {
  background: color-mix(in srgb, var(--copper-accent) 20%, transparent);
}

.side-nav__item :deep(svg) {
  width: 22px;
  height: 22px;
  flex: 0 0 22px;
}

.side-nav__item--pulse {
  border-radius: 12px;
}

/* 下载落点水波纹：圆点飞抵下载入口后触发，向外扩散一圈即消散。 */
.side-nav__item--pulse {
  position: relative;
  color: var(--copper-accent-text);
}

.side-nav__item--pulse::after {
  content: "";
  position: absolute;
  inset: 0;
  border-radius: inherit;
  border: 2px solid var(--copper-accent);
  pointer-events: none;
  animation: side-nav-ripple 700ms var(--copper-easing) forwards;
}

@keyframes side-nav-ripple {
  0% {
    transform: scale(0.9);
    opacity: 0.85;
  }
  100% {
    transform: scale(2.1);
    opacity: 0;
  }
}
</style>
