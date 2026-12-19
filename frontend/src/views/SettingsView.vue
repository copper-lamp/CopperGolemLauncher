<script setup lang="ts">
import { computed, ref, watchPostEffect } from "vue";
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
import SettingsPageShell from "./settings/SettingsPageShell.vue";
import CoSkeleton from "../components/ui/CoSkeleton.vue";
import { useSettings } from "../composables/useSettings";
import { usePlatform } from "../composables/usePlatform";
import { useI18n } from "../i18n";

const { loaded } = useSettings();
const { isMobile } = usePlatform();
const desktop = computed(() => !isMobile.value);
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

const scrollResetKey = computed(() => {
  if (!childPage.value) return active.value;
  return desktop.value ? route.path : "storage-child";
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
  <SettingsPageShell :desktop="desktop" :content-label="st(active)" :reset-key="scrollResetKey">
    <template #navigation>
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

    <!-- Storage loads independently of the main settings snapshot. -->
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
  </SettingsPageShell>
</template>

<style scoped>
.settings__panel {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  justify-items: center;
  min-width: 0;
}

.settings__panel > * {
  width: 100%;
  min-width: 0;
  margin-inline: auto;
}

.settings__nav {
  grid-area: 1 / 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-height: 0;
  min-width: 0;
  overflow: auto;
  overscroll-behavior: contain;
  padding: 2px;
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