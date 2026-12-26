<script setup lang="ts">
import { computed, nextTick, onScopeDispose, ref, watch, watchPostEffect } from "vue";
import { RouterView, useRoute, useRouter } from "vue-router";
import { ArrowLeft, ChevronRight, Search, X, SlidersHorizontal, FolderOpen, Rocket, Palette, Blocks, Info, Download, Languages, Puzzle, ShieldCheck, RefreshCw } from "@lucide/vue";

import GeneralTab from "./settings/GeneralTab.vue";
import DownloadTab from "./settings/DownloadTab.vue";
import TranslationTab from "./settings/TranslationTab.vue";
import UpdateTab from "./settings/UpdateTab.vue";
import PrivacyTab from "./settings/PrivacyTab.vue";
import SettingsContributions from "./settings/SettingsContributions.vue";
import { resolveSettingsCategory, useSettingsText } from '../services/settings-categories';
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

import { normalizeSettingsSearch, settingsSearchIndex, type SettingsSearchEntry } from "./settings/settings-search-index";

const { loaded } = useSettings();
const { isAndroid } = usePlatform();
const st = useSettingsText();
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

const activeTab = computed(() => tabs.find(tab => tab.id === active.value));
const wide = ref(false);
const split = computed(() => isAndroid.value || wide.value);
const detail = computed(() => childPage.value || tabs.some(tab => tab.id === route.query.tab) || !!route.hash);
const scrollResetKey = computed(() => childPage.value ? (isAndroid.value ? "storage-child" : route.path) : active.value);
const isCleanup = computed(() => route.name === "settings-storage-cleanup");
const shell = ref<InstanceType<typeof SettingsPageShell>>();
const nav = ref<HTMLElement>();
const searchInput = ref<HTMLInputElement>();
const resultsList = ref<HTMLElement>();
const query = ref("");
const selected = ref(-1);
const expanded = ref(false);
const normalizedQuery = computed(() => normalizeSettingsSearch(query.value));

const results = computed(() => {
  const search = normalizedQuery.value;
  if (!search) return [];
  const words = search.split(" ");
  return settingsSearchIndex.flatMap((entry, index) => {
    if (entry.platform && (entry.platform === "android") !== isAndroid.value) return [];
    const category = st.value(entry.category);
    const label = entry.titleKey ? t(entry.titleKey) : category;
    const name = normalizeSettingsSearch(label);
    const terms = entry.terms ? t("settings.search.terms." + entry.terms) : "";
    const hint = entry.hintKey ? t(entry.hintKey) : "";
    // Category matches still reach their own result without swamping more relevant controls.
    const text = normalizeSettingsSearch([label, terms, hint].join(" "));
    if (!words.every(word => text.includes(word))) return [];
    const score = name === search ? 0 : name.startsWith(search) ? 1 : name.includes(search) ? 2 : 3;
    return [{ entry, index, label, category, score }];
  }).sort((a, b) => a.score - b.score || a.index - b.index);
});
const showResults = computed(() => expanded.value && !!normalizedQuery.value);
watch([query, results], () => { selected.value = -1; });

watchPostEffect(() => {
  if (!split.value) return;
  const scroller = isAndroid.value ? shell.value?.railScroll : nav.value;
  const button = nav.value?.querySelector<HTMLElement>(`[data-category="${active.value}"]`);
  if (!scroller || !button || !scroller.clientHeight) return;
  const rail = scroller.getBoundingClientRect();
  const item = button.getBoundingClientRect();
  if (item.bottom > rail.bottom) scroller.scrollTop += item.bottom - rail.bottom;
  if (item.top < rail.top) scroller.scrollTop -= rail.top - item.top;
});

function categoryRoute(id: TabId, hash = "") {
  return id === "storage"
    ? { name: "settings-storage", hash }
    : { name: "settings", query: id === "general" && split.value ? {} : { tab: id }, hash };
}

async function selectTab(id: TabId) {
  expanded.value = false;
  await router.push(categoryRoute(id));
  if (!split.value && active.value === id) shell.value?.contentScroll?.focus({ preventScroll: true });
}

function navigateTab(event: KeyboardEvent, id: TabId) {
  const index = tabs.findIndex(tab => tab.id === id);
  const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1
    : ["ArrowDown", "ArrowRight"].includes(event.key) ? (index + 1) % tabs.length
    : ["ArrowUp", "ArrowLeft"].includes(event.key) ? (index + tabs.length - 1) % tabs.length : -1;
  if (next < 0) return;
  event.preventDefault();
  const target = tabs[next]!.id;
  if (split.value) void selectTab(target);
  nav.value?.querySelector<HTMLElement>(`[data-category="${target}"]`)?.focus();
}

let highlighted: HTMLElement | undefined;
let highlightTimer: ReturnType<typeof setTimeout> | undefined;
let anchorObserver: MutationObserver | undefined;
function clearHighlight() {
  highlighted?.classList.remove("settings-search-target");
  highlighted = undefined;
  clearTimeout(highlightTimer);
  highlightTimer = undefined;
  anchorObserver?.disconnect();
  anchorObserver = undefined;
}

function focusAnchor() {
  clearHighlight();
  const anchor = route.hash.slice(1);
  const body = shell.value?.body;
  if (!anchor || !body || !settingsSearchIndex.some(entry => entry.category === active.value && entry.anchor === anchor)) return;
  const reveal = () => {
    const target = [...body.querySelectorAll<HTMLElement>("[data-settings-anchor]")]
      .find(element => element.dataset.settingsAnchor === anchor);
    if (!target) return false;
    anchorObserver?.disconnect();
    anchorObserver = undefined;
    highlighted = target;
    target.classList.add("settings-search-target");
    highlightTimer = setTimeout(clearHighlight, 2200);
    // Focus the destination, never activate its action (e.g. delete, install or clear).
    target.focus({ preventScroll: true });
    target.scrollIntoView({ block: "nearest", inline: "nearest" });
    return true;
  };
  if (reveal()) return;
  // Translation and settings may render skeletons while their data loads.
  shell.value?.contentScroll?.focus({ preventScroll: true });
  anchorObserver = new MutationObserver(() => { reveal(); });
  anchorObserver.observe(body, { childList: true, subtree: true });
}
watch([() => route.fullPath, shell], focusAnchor, { flush: "post", immediate: true });
onScopeDispose(clearHighlight);

async function openResult(entry: SettingsSearchEntry) {
  expanded.value = false;
  if (entry.anchor) {
    const location = categoryRoute(entry.category, "#" + entry.anchor);
    const unchanged = router.resolve(location).fullPath === route.fullPath;
    await router.push(location);
    if (unchanged) focusAnchor();
  } else {
    await selectTab(entry.category);
    if (split.value) shell.value?.contentScroll?.focus({ preventScroll: true });
  }
}

function onSearchKey(event: KeyboardEvent) {
  if (event.isComposing) return;
  if (event.key === "Escape" && query.value) {
    event.preventDefault();
    event.stopPropagation();
    clearSearch();
    return;
  }
  if (!results.value.length) return;
  if (event.key === "Enter" && showResults.value) {
    event.preventDefault();
    const result = results.value[Math.max(0, selected.value)];
    if (result) void openResult(result.entry);
  }
  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    expanded.value = true;
    const last = results.value.length - 1;
    selected.value = event.key === "ArrowDown"
      ? (selected.value === last ? 0 : selected.value + 1)
      : (selected.value <= 0 ? last : selected.value - 1);
    void nextTick(() => {
      const list = resultsList.value;
      const element = list?.children[selected.value];
      if (list && element) element.scrollIntoView({ block: "nearest", inline: "nearest" });
    });
  }
}

function clearSearch() {
  query.value = "";
  expanded.value = false;
  searchInput.value?.focus();
}

function onSearchFocusOut(event: FocusEvent) {
  if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) expanded.value = false;
}

async function backToCategories() {
  // Storage cleanup already has its own back action and must return to storage first.
  await router.push({ name: "settings" });
  await nextTick();
  searchInput.value?.focus();
}
</script>

<template>
  <SettingsPageShell ref="shell" v-model:wide="wide" :android="isAndroid" :detail="detail" :content-label="st(active)" :reset-key="scrollResetKey">
    <template #search>
      <div class="settings__search" :class="{ 'settings__search--android': isAndroid }" @focusout="onSearchFocusOut">
        <div class="settings__search-field">
          <Search :size="17" aria-hidden="true" />
          <input
            ref="searchInput"
            v-model="query"
            role="combobox"
            aria-autocomplete="list"
            :aria-label="t('settings.search.label')"
            :aria-expanded="showResults"
            :aria-controls="showResults ? 'settings-search-results' : undefined"
            :aria-activedescendant="showResults && results[selected] ? 'settings-result-' + results[selected]?.index : undefined"
            :placeholder="t('settings.search.label')"
            autocomplete="off"
            spellcheck="false"
            @focus="expanded = true"
            @click="expanded = true"
            @input="expanded = true"
            @keydown="onSearchKey"
          />
          <button v-if="query" type="button" class="settings__clear" :aria-label="t('settings.search.clear')" @click="clearSearch">
            <X :size="16" aria-hidden="true" />
          </button>
        </div>
        <div v-if="showResults" class="settings__search-results">
          <div v-if="!results.length" class="settings__empty" role="status">{{ t('settings.search.empty') }}</div>
          <ul id="settings-search-results" ref="resultsList" class="settings__results" role="listbox" :aria-label="t('settings.search.results')">
            <li
              v-for="(result, i) in results"
              :id="'settings-result-' + result.index"
              :key="result.index"
              role="option"
              :aria-selected="selected === i"
              class="settings__result"
              @mousedown.prevent
              @click="openResult(result.entry)"
            >
              <span>{{ result.label }}</span>
              <small v-if="result.entry.titleKey">{{ result.category }}</small>
            </li>
          </ul>
        </div>
      </div>
    </template>
    <template #navigation>
      <nav ref="nav" class="settings__nav" :class="{ 'settings__nav--android': isAndroid }" :aria-label="t('settings.title')">
        <button
          v-for="tab in tabs"
          :key="tab.id"
          :data-category="tab.id"
          type="button"
          :aria-current="(split || detail) && active === tab.id ? 'page' : undefined"
          @keydown="navigateTab($event,tab.id)"
          :class="['settings__nav-item', { 'settings__nav-item--active': (split || detail) && active === tab.id }]"
          @click="selectTab(tab.id)"
        >
          <component :is="tab.icon" :size="15" class="settings__nav-icon" />
          <span class="settings__nav-label">{{ st(tab.id) }}</span>
          <ChevronRight v-if="!split" :size="15" aria-hidden="true" />
        </button>
      </nav>
    </template>

    <template #detail-header>
      <h1 v-if="wide" class="settings__detail-title">
        <component :is="activeTab?.icon" :size="19" aria-hidden="true" />
        {{ st(active) }}
      </h1>
      <button v-else-if="!isCleanup" class="settings__nav-item settings__back" type="button" @click="backToCategories">
        <ArrowLeft :size="17" aria-hidden="true" />{{ t('settings.search.back') }}
      </button>
    </template>

    <!-- Storage loads independently of the main settings snapshot. -->
    <RouterView v-if="childPage" />
    <div v-else :key="loaded ? active : 'loading'" class="settings__panel" :class="{ 'settings__panel--android': isAndroid }">
      <CoSkeleton v-if="!loaded" variant="settings" :label="t('common.loading')" />
      <GeneralTab v-else-if="active === 'general'" />
      <DownloadTab v-else-if="active === 'download'" />
      <TranslationTab v-else-if="active === 'translation'" />
      <PrivacyTab v-else-if="active === 'privacy'" />
      <UpdateTab v-else-if="active === 'update'" />
      <LaunchTab v-else-if="active === 'launch'" />
      <AppearanceTab v-else-if="active === 'appearance'" />
      <ModulesTab v-else-if="active === 'modules'" :key="route.hash" />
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

.settings__panel:not(.settings__panel--android) > * {
  max-width: none;
}

.settings__nav {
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
  color: var(--copper-accent-text);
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
  flex: 1;
}

.settings__search { display: flex; flex-direction: column; min-height: 0; max-height: 60%; gap: var(--copper-space-2); padding: 3px; }
.settings__search-field { display: flex; flex-shrink: 0; align-items: center; gap: var(--copper-space-2); padding: 0 var(--copper-space-2); background: var(--copper-surface); box-shadow: var(--copper-shadow-card); border-radius: var(--copper-radius-control); }
.settings__search-field input { width: 100%; min-width: 0; min-height: 38px; border: 0; background: transparent; color: var(--copper-text); font: inherit; }
.settings__search-field:focus-within { background: var(--copper-surface-2); }
.settings__search-field input:focus-visible { outline: none; }
.settings__search-field input::placeholder { color: var(--copper-text-secondary); }
.settings__clear { display: grid; place-items: center; border: 0; background: transparent; color: var(--copper-text-secondary); min-width: 28px; min-height: 28px; border-radius: var(--copper-radius-control); cursor: pointer; }
.settings__clear:hover { background: var(--copper-hover); }
.settings__search-results { display: contents; }
.settings__nav--android { flex-shrink: 0; overflow: visible; }
.settings__search--android { flex-shrink: 0; max-height: none; }
.settings__search--android .settings__search-field { gap: 4px; padding-inline: 6px; }
.settings__search--android .settings__search-field > svg { flex: none; width: 14px; }
.settings__search--android .settings__search-results {
  display: flex;
  flex-direction: column;
  min-height: 0;
  max-height: 38vh;
  max-height: min(38dvh, 14rem);
  border-radius: var(--copper-radius-control);
  background: var(--copper-material-popover);
  box-shadow: var(--copper-shadow-card);
}
.settings__results { overflow: auto; overscroll-behavior: contain; min-height: 0; margin: 0; padding: 0; list-style: none; }
.settings__result, .settings__empty { padding: var(--copper-space-2) var(--copper-space-3); border-radius: var(--copper-radius-md); overflow-wrap: anywhere; }
.settings__result { display: grid; gap: 2px; cursor: pointer; }
.settings__result:hover, .settings__result[aria-selected="true"] { background: var(--copper-hover); }
.settings__result small, .settings__empty { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.settings__back { width: fit-content; }
.settings__detail-title { display: flex; align-items: center; gap: var(--copper-space-2); margin: 0; color: var(--copper-text); font: var(--copper-weight-bold) var(--copper-type-section-title)/var(--copper-leading-tight) var(--copper-font-display); }
</style>
