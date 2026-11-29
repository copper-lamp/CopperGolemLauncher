<script setup lang="ts">
// CoPage 提供确定高度和留白，设置页的两列各自滚动，不共享滚动位置。
import { computed, ref, watch, watchEffect, watchPostEffect } from "vue";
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
import { useI18n } from "../i18n";

const { t } = useI18n();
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
const contentScroll = ref<HTMLElement | null>(null);
watch([active, childPage], () => {
  if (contentScroll.value) contentScroll.value.scrollTop = 0;
});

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
  <CoPage :scroll="false">
    <div class="settings-layout">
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

      <div ref="contentScroll" class="settings__content-scroll" tabindex="0" role="region" :aria-label="st(active)">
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
      </div>
    </div>
  </CoPage>
</template>

<style scoped>
.settings-layout {
  display: grid;
  /* Keep the vertical navigation, adjusting its share between a readable minimum and the wide-layout token. */
  grid-template-columns: clamp(min(104px, 36%), 25%, var(--copper-subnav-w)) minmax(0, 1fr);
  grid-template-rows: minmax(0, 1fr);
  gap: clamp(var(--copper-space-2), 3%, var(--copper-split-gap));
  flex: 1;
  min-height: 0;
  min-width: 0;
}

.settings__content-scroll,
.settings__nav {
  min-height: 0;
  min-width: 0;
  overflow: auto;
  overscroll-behavior: contain;
  /* Let keyboard focus outlines and surface shadows breathe without moving the columns. */
  padding: 2px;
}

.settings__content-scroll {
  grid-area: 1 / 2;
}

.settings__body {
  min-width: 0;
  width: 100%;
  max-width: 840px;
  margin-inline: auto;
}

.settings__panel {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  justify-items: center;
  min-width: 0;
}

.settings__panel > *,
.settings__body > * {
  width: 100%;
  min-width: 0;
  margin-inline: auto;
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
  grid-area: 1 / 1;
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
  min-height: 36px;
  flex-shrink: 0;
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
</style>