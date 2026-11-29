<script setup lang="ts">
// 设置页（V3 骨架的第一批消费者）：左侧分类导航 + 右侧设置内容。
//
// 版面约定（见 docs/铜核心/界面布局.md）：
// - 页面留白与滚动由 CoPage 统一承担，本页不再自己写 padding / overflow；
// - 左右分栏由 CoSplitLayout 承担：分类导航作为左副栏，窄容器时自动落为上下堆叠；
// - 分类导航吸顶，滚动右侧长内容（如 LLM 模型表）时仍能切换分类；
// - 选中态沿用全站强调色语言（与 SideNav 一致），视觉细化不改变结构。
//
// 为什么先改设置页：它是「左导航 + 右内容」最纯粹的一屏，不依赖模块数据，
// 用它验证分栏原语的吸顶、折叠与滚动归属，风险最低。

import { computed, ref, watchEffect, watchPostEffect } from "vue";
import { RouterView, useRoute, useRouter } from "vue-router";
import { SlidersHorizontal, FolderOpen, Rocket, Palette, Blocks, Info, Download, Languages, Puzzle, ShieldCheck, RefreshCw } from "@lucide/vue";

import GeneralTab from "./settings/GeneralTab.vue";
import DownloadTab from "./settings/DownloadTab.vue";
import TranslationTab from "./settings/TranslationTab.vue";
import UpdateTab from "./settings/UpdateTab.vue";
import PrivacyTab from "./settings/PrivacyTab.vue";
import SettingsContributions from "./settings/SettingsContributions.vue";
import { resolveSettingsCategory, useSettingsText } from '../services/settings-categories';
const st = useSettingsText();
import LaunchTab from "./settings/LaunchTab.vue";
import AppearanceTab from "./settings/AppearanceTab.vue";
import ModulesTab from "./settings/ModulesTab.vue";
import ComponentsTab from "./settings/ComponentsTab.vue";
import AboutTab from "./settings/AboutTab.vue";
import CoPage from "../components/layout/CoPage.vue";
import CoSkeleton from '../components/ui/CoSkeleton.vue';
import {useSettings} from '../composables/useSettings';
const {loaded}=useSettings();
import CoSplitLayout from "../components/layout/CoSplitLayout.vue";
import { useI18n } from "../i18n";
import { usePlatform } from "../composables/usePlatform";

const { t } = useI18n();
const { isAndroid } = usePlatform();
const route = useRoute();
const router = useRouter();

/** 分类导航：图标与文案一一对应，文案仍走 i18n，不写死。 */
const tabs = [
  { id: "general", titleKey: "settings.tabs.general", icon: SlidersHorizontal },
  { id: "appearance", titleKey: "settings.tabs.appearance", icon: Palette },
  { id: "storage", titleKey: "settings.tabs.storage", icon: FolderOpen },
  { id: "launch", titleKey: "settings.tabs.launch", icon: Rocket },
  { id: "download", titleKey: "settings.tabs.download", icon: Download },
  { id: "translation", titleKey: "settings.tabs.translation", icon: Languages },
  { id: "modules", titleKey: "settings.tabs.modules", icon: Blocks },
  { id: "components", titleKey: "settings.tabs.components", icon: Puzzle },
  { id: "privacy", titleKey: "settings.tabs.privacy", icon: ShieldCheck },
  { id: "update", titleKey: "settings.tabs.update", icon: RefreshCw },
  { id: "about", titleKey: "settings.tabs.about", icon: Info },
] as const;

type TabId = (typeof tabs)[number]["id"];

/**
 * 二级页由路由渲染（储存位置 → 清理储存），父级只保留左侧导航。
 * 用 matched 长度判断，新增二级页不必再改这里。
 */
const childPage = computed(() => route.matched.length > 1);

/**
 * 当前分类：二级页都归属 storage，其余分类由 query.tab 决定。
 * 之前是本地 ref，切到二级页再返回会丢失分类，也记不住浏览器前进/后退。
 */
const active = computed<TabId>(() => {
  if (childPage.value) return "storage";
  return resolveSettingsCategory(route.query.tab);
});

const body = ref<HTMLElement | null>(null);
const bodyWidth = ref(Infinity);
// Android WebView 95 cannot evaluate CSS container queries. Measure the actual
// space for controls instead of assuming it follows the phone's viewport width.
watchEffect((onCleanup) => {
  const element = body.value;
  if (!element) return;
  bodyWidth.value = element.clientWidth;
  const observer = new ResizeObserver(([entry]) => {
    if (entry) bodyWidth.value = entry.contentRect.width;
  });
  observer.observe(element);
  onCleanup(() => observer.disconnect());
});

const nav = ref<HTMLElement | null>(null);
watchPostEffect(() => {
  if (!isAndroid.value) return;
  const button = nav.value?.querySelector<HTMLElement>(`[data-category="${active.value}"]`);
  if (!button || !nav.value) return;
  const scroller = nav.value;
  const rail = scroller.getBoundingClientRect();
  const item = button.getBoundingClientRect();
  if (item.bottom > rail.bottom) scroller.scrollTop += item.bottom - rail.bottom;
  if (item.top < rail.top) scroller.scrollTop -= rail.top - item.top;
});

/**
 * 切换分类：storage 走自己的路由，其余分类回到父路由并带上 query。
 * general 是默认页，把 tab 从 query 里去掉，地址栏保持干净。
 */
function selectTab(id: TabId) {
  if (id === "storage") void router.push({ name: "settings-storage" });
  else void router.push({ name: "settings", query: id === "general" ? {} : { tab: id } });
}

function navigateTab(event:KeyboardEvent,id:(typeof tabs)[number]['id']){const index=tabs.findIndex(tab=>tab.id===id);const next=event.key==='Home'?0:event.key==='End'?tabs.length-1:['ArrowDown','ArrowRight'].includes(event.key)?(index+1)%tabs.length:['ArrowUp','ArrowLeft'].includes(event.key)?(index+tabs.length-1)%tabs.length:-1;if(next<0)return;event.preventDefault();selectTab(tabs[next]!.id);const buttons=(event.currentTarget as HTMLElement).parentElement?.querySelectorAll<HTMLButtonElement>('[role=tab]');buttons?.[next]?.focus();}
</script>

<template>
  <CoPage>
    <CoSplitLayout
      :class="{ 'settings-layout--android': isAndroid }"
      aside-position="start"
      aside-width="var(--copper-subnav-w)"
      aside-scroll
    >
      <div
        ref="body"
        class="settings__body"
        :class="{
          'settings-body--stack-controls': bodyWidth <= 720,
          'settings-body--compact': bodyWidth <= 640,
          'settings-body--narrow': bodyWidth <= 360,
        }"
      >
        <!--
          分类切换做一次短过渡：out-in 让旧分类先退场，避免两屏内容在切换瞬间叠加
          出跳动的高度；时长复用视觉偏好令牌（用户关掉动画或系统要求减少动态效果时
          令牌会被设成 0ms，过渡自然消失，不需要在这里再判一次）。
        -->
        <Transition name="settings-swap" mode="out-in">
          <!-- 二级页自己负责加载（例如储存扫描），不等设置服务，避免整屏骨架拖延。 -->
          <RouterView v-if="childPage" />
          <div v-else :key="loaded ? active : 'loading'" class="settings__panel">
            <CoSkeleton v-if="!loaded" variant="settings" :label="t('common.loading')" />
            <GeneralTab v-else-if="active === 'general'" />
            <DownloadTab v-else-if="active === 'download'" />
            <TranslationTab v-else-if="active === 'translation'" />
            <PrivacyTab v-else-if="active === 'privacy'" />
            <UpdateTab v-else-if="active === 'update'" />
            <LaunchTab v-else-if="active === 'launch'" />
            <AppearanceTab v-else-if="active === 'appearance'" />
            <ModulesTab v-else-if="active === 'modules'" />
            <ComponentsTab v-else-if="active === 'components'" />
            <AboutTab v-else />
            <SettingsContributions :category="active" />
          </div>
        </Transition>
      </div>

      <template #aside>
        <nav ref="nav" class="settings__nav" role="tablist" aria-orientation="vertical" :aria-label="t('settings.title')">
          <button
            v-for="tab in tabs"
            :key="tab.id"
            :data-category="tab.id"
            type="button"
            role="tab"
            :aria-selected="active === tab.id"
            :tabindex="active === tab.id ? 0 : -1"
            @keydown="navigateTab($event,tab.id)"
            :class="['settings__nav-item', { 'settings__nav-item--active': active === tab.id }]"
            @click="selectTab(tab.id)"
          >
            <component :is="tab.icon" :size="15" class="settings__nav-icon" />
            <span class="settings__nav-label">{{ st(tab.id) }}</span>
          </button>
        </nav>
      </template>
    </CoSplitLayout>
  </CoPage>
</template>

<style scoped>
/* 手机保留原有纵向分类和 3:7 比例，只修正短视口内的滚动。 */
.settings-layout--android :deep(.co-split__inner--start) {
  grid-template-columns: minmax(0, 3fr) minmax(0, 7fr);
}

.settings-layout--android :deep(.co-split__inner--start .co-split__main) {
  grid-area: 1 / 2;
}

.settings-layout--android :deep(.co-split__inner--start .co-split__aside) {
  grid-area: 1 / 1;
  position: sticky;
  top: 0;
  max-height: none;
  overflow: visible;
}

.settings-layout--android .settings__nav {
  flex-flow: column nowrap;
  max-height: calc(100vh - var(--copper-titlebar-h) - 2 * var(--copper-space-5));
  max-height: calc(100dvh - var(--copper-titlebar-h) - 2 * var(--copper-space-5));
  overflow: auto;
  overscroll-behavior: contain;
}

.settings-layout--android .settings__nav-item {
  flex-shrink: 0;
  width: 100%;
}

.settings__body {
  min-width: 0;
}

.settings__panel {
  min-width: 0;
}

/* 进入：淡入 + 自下而上 6px；退出：淡出 + 上移 4px，比进入更快一档。 */
.settings-swap-enter-active {
  transition:
    opacity var(--copper-motion-component-enter, 180ms) var(--copper-easing),
    transform var(--copper-motion-component-enter, 180ms) var(--copper-easing);
}

.settings-swap-leave-active {
  transition:
    opacity var(--copper-motion-component-exit, 120ms) var(--copper-easing),
    transform var(--copper-motion-component-exit, 120ms) var(--copper-easing);
}

.settings-swap-enter-from {
  opacity: 0;
  transform: translateY(6px);
}

.settings-swap-leave-to {
  opacity: 0;
  transform: translateY(-4px);
}

.settings__nav {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.settings__nav-item {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  width: 100%;
  height: 36px;
  padding: 0 var(--copper-space-3);
  border: none;
  border-radius: var(--copper-radius-md);
  background: transparent;
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-md);
  text-align: left;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.settings__nav-item:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

/* 选中态：浅强调色底 + 强调色字，与 SideNav 的当前项使用同一套语言。 */
.settings__nav-item--active {
  background: color-mix(in srgb, var(--copper-accent) 16%, transparent);
  color: var(--copper-accent);
  font-weight: 600;
}

.settings__nav-icon {
  flex-shrink: 0;
}

.settings__nav-label {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}

/* 分栏折叠后导航横排：竖排六项会在正文之前占掉一整屏高度。
 * 容器查询的参照是 CoSplitLayout 建立的内容区容器，不是窗口。 */
@container (max-width: 760px) {
  .settings__nav {
    flex-direction: row;
    flex-wrap: wrap;
  }

  .settings__nav-item {
    width: auto;
    flex: 0 0 auto;
  }
}
</style>