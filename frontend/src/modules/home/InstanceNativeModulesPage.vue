<script setup lang="ts">
// 实例 · 原生模块页（安卓）：左 7fr 列表、右 3fr 搜索 + 导入 + 详情。
//
// 原生模块是 `<实例>/mods` 下 `type == preload-native` 的独立 `.so`，
// 一般通过 `.levipack` 导入。本页不再承载 LeviLamina 加载器管理卡片：
// 加载器属于实例级能力，与文件层管理分开。

import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { CircleCheck, CircleSlash, Package, Upload } from "@lucide/vue";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";
import { useVersionInstance } from "./useVersionInstance";
import {
  androidNativeModulesList,
  androidNativeModuleRemove,
  androidNativeModuleSetEnabled,
  type ModView,
} from "../../api/home";
import CoButton from "../../components/ui/CoButton.vue";
import CoContentIcon from "../../components/ui/CoContentIcon.vue";
import InstanceSearchBox from "./InstanceSearchBox.vue";
import InstanceResourceLayout from "../../components/InstanceResourceLayout.vue";
import ModDetailPanel from "./ModDetailPanel.vue";
import { onModsChanged } from "../../events";
import { pickGlobalImport } from "../../services/import-queue";

const { t } = useI18n();
const { currentName } = useVersionInstance();
const mods = ref<ModView[]>([]);
const loading = ref(false);
const errorText = ref("");
const busy = ref(false);
const search = ref("");
const filter = ref<"all" | "enabled" | "disabled">("all");
const selectedFolder = ref<string | null>(null);

const visibleMods = computed(() => {
  const query = search.value.trim().toLowerCase();
  return mods.value.filter((mod) => {
    if (filter.value === "enabled" && !mod.enabled) return false;
    if (filter.value === "disabled" && mod.enabled) return false;
    return !query || [mod.name, mod.folder, mod.mod_type, mod.author, mod.description].some((value) => value.toLowerCase().includes(query));
  });
});

const selectedMod = computed(() => mods.value.find((mod) => mod.folder === selectedFolder.value) ?? null);

const counts = computed(() => ({
  all: mods.value.length,
  enabled: mods.value.filter((mod) => mod.enabled).length,
  disabled: mods.value.filter((mod) => !mod.enabled).length,
}));

async function refresh() {
  const name = currentName.value;
  if (!name) { mods.value = []; selectedFolder.value = null; loading.value = false; return; }
  loading.value = true; errorText.value = "";
  try {
    const result = await androidNativeModulesList(name);
    if (name !== currentName.value) return;
    mods.value = result;
    if (selectedFolder.value && !result.some((mod) => mod.folder === selectedFolder.value)) selectedFolder.value = null;
  } catch (error) {
    if (name === currentName.value) { errorText.value = String(error); mods.value = []; selectedFolder.value = null; }
  } finally {
    if (name === currentName.value) loading.value = false;
  }
}

watch(currentName, () => void refresh(), { immediate: true });

let dispose: (() => void) | null = null;
onMounted(() => {
  void onModsChanged((name) => { if (name === currentName.value) void refresh(); }).then((off) => { dispose = off; });
});
onBeforeUnmount(() => { dispose?.(); dispose = null; });

function select(mod: ModView) { selectedFolder.value = mod.folder; }

async function toggleSelected(enabled: boolean) {
  const mod = selectedMod.value;
  if (!mod || busy.value) return;
  busy.value = true;
  try { await androidNativeModuleSetEnabled(currentName.value, mod.folder, enabled); await refresh(); }
  catch (error) { showToast(String(error), "error"); }
  finally { busy.value = false; }
}

async function removeSelected() {
  const mod = selectedMod.value;
  if (!mod || busy.value) return;
  if (!window.confirm(t("module.home.native_modules.remove_confirm", { name: mod.name }))) return;
  busy.value = true;
  try {
    await androidNativeModuleRemove(currentName.value, mod.folder);
    showToast(t("module.home.native_modules.removed"), "success");
    selectedFolder.value = null;
    await refresh();
  } catch (error) { showToast(String(error), "error"); }
  finally { busy.value = false; }
}

function importModule() {
  if (!currentName.value) { showToast(t("module.home.native_modules.empty"), "info"); return; }
  void pickGlobalImport({ target: "native", instance: currentName.value });
}
</script>

<template>
  <InstanceResourceLayout>
    <div class="filters" role="tablist">
      <button v-for="value in (['all', 'enabled', 'disabled'] as const)" :key="value" type="button" role="tab" :aria-selected="filter === value" :class="['chip', { 'chip--active': filter === value }]" @click="filter = value">
        <span>{{ t(`module.home.native_modules.filters.${value}`) }}</span>
        <span class="count">{{ counts[value] }}</span>
      </button>
    </div>

    <div class="body">
      <div v-if="loading" class="state">{{ t("common.loading") }}</div>
      <div v-else-if="errorText" class="state">{{ errorText }}</div>
      <div v-else-if="visibleMods.length === 0" class="state">
        <Package :size="22" :stroke-width="1.5" />
        <span>{{ search.trim() ? t("module.home.native_modules.empty_search") : t("module.home.native_modules.empty") }}</span>
      </div>
      <div v-else class="list" role="listbox">
        <button
          v-for="mod in visibleMods"
          :key="mod.folder"
          type="button"
          role="option"
          :aria-selected="selectedFolder === mod.folder"
          :class="['row', { 'row--selected': selectedFolder === mod.folder, 'row--off': !mod.enabled }]"
          :title="mod.name"
          @click="select(mod)"
        >
          <span class="icon"><CoContentIcon :name="mod.name" :src="mod.icon" /></span>
          <span class="text">
            <strong>{{ mod.name }}</strong>
            <small>{{ mod.description.trim() || (mod.author.trim() ? `${mod.mod_type} · ${mod.author}` : mod.mod_type) }}</small>
          </span>
          <span class="version">
            <span v-if="!mod.enabled" class="off">{{ t("module.home.native_modules.disabled") }}</span>
            {{ mod.version || '—' }}
          </span>
          <CircleCheck v-if="mod.enabled" :size="15" class="state-icon" />
          <CircleSlash v-else :size="15" class="state-icon" />
        </button>
      </div>
    </div>

    <template #aside>
      <!-- 搜索与导入同一排；导入只留图标，文字改由 title/aria 提供。 -->
      <div class="aside-toolbar">
        <InstanceSearchBox compact v-model="search" :placeholder="t('module.home.native_modules.search_placeholder')" />
        <CoButton
          variant="primary"
          class="import-button"
          :disabled="!currentName"
          :title="t('module.home.native_modules.import')"
          :aria-label="t('module.home.native_modules.import')"
          @click="importModule"
        >
          <Upload :size="16" />
        </CoButton>
      </div>
      <ModDetailPanel :mod="selectedMod" kind="native" :busy="busy" @toggle="toggleSelected" @remove="removeSelected" />
    </template>
  </InstanceResourceLayout>
</template>

<style scoped>
.filters { flex-shrink: 0; display: flex; flex-wrap: wrap; gap: var(--copper-space-1); }
.chip { display: inline-flex; align-items: center; gap: 6px; height: 32px; padding: 0 var(--copper-space-3); border: 0; border-radius: var(--copper-radius-full); background: transparent; color: var(--copper-text-secondary); font: inherit; cursor: pointer; }
.chip:hover { background: var(--copper-surface-2); color: var(--copper-text); }
.chip--active { background: color-mix(in srgb,var(--copper-accent) 14%,transparent); color: color-mix(in srgb,var(--copper-accent) 85%,var(--copper-text)); }
.count { color: var(--copper-text-disabled); font-size: var(--copper-font-size-xs); }
.body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.state { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--copper-space-2); color: var(--copper-text-disabled); font-size: var(--copper-font-size-sm); text-align: center; }
.list { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 1px; }
.row { display: flex; align-items: center; gap: var(--copper-space-3); width: 100%; min-width: 0; min-height: 56px; padding: var(--copper-space-2) var(--copper-space-3); border: 0; border-radius: var(--copper-radius-md); background: transparent; color: var(--copper-text); text-align: left; cursor: pointer; transition: background-color var(--copper-duration-fast) var(--copper-easing); }
@media (hover: hover) {
  .row:not(.row--selected, :disabled):hover { background-color: var(--copper-material-item-hover); }
}
.row:not(.row--selected, :disabled):focus-visible { background-color: var(--copper-material-item-hover); }
.row:not(.row--selected, :disabled):active { background-color: var(--copper-material-item-pressed); }
.row--selected { background: color-mix(in srgb, var(--copper-accent) 14%, transparent); }
.row--off { opacity: .75; }
.icon { flex: none; display: grid; place-items: center; width: 34px; height: 34px; overflow: hidden; border-radius: var(--copper-radius-sm); background: color-mix(in srgb,var(--copper-text) 6%,transparent); }
.icon :deep(img) { width: 100%; height: 100%; object-fit: cover; }
.text { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.text strong, .text small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.text strong { font-size: var(--copper-font-size-md); font-weight: 500; }
.text small, .version { color: var(--copper-text-disabled); font-size: var(--copper-font-size-xs); }
.version { display: flex; gap: var(--copper-space-2); flex: none; }
.off { padding: 1px 6px; border-radius: var(--copper-radius-full); background: color-mix(in srgb,var(--copper-text) 7%,transparent); }
.state-icon { flex: none; color: var(--copper-text-disabled); }
.aside-toolbar {
  display: flex;
  /* 搜索与导入严格同一排、同一高度：都取控件高度变量，不用固定 px。 */
  align-items: center;
  gap: var(--copper-space-2);
}
.aside-toolbar :deep(.search-box),
.aside-toolbar :deep(.content__search) { flex: 1; min-width: 0; }
.import-button {
  flex: none;
  width: var(--copper-control-h);
  height: var(--copper-control-h);
  min-height: var(--copper-control-h);
  padding: 0;
  border-radius: var(--copper-radius-control);
}.import-button :deep(span) { display: inline-flex; align-items: center; gap: var(--copper-space-2); }
</style>
