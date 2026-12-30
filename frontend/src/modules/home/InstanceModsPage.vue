<script setup lang="ts">
// 实例 · 模组页（路由 `/version-settings/mods`）：左边是整列模组，右边是操作面板。
//
// 版面 6:4（宽屏）/ 单列（窄屏），与资源页同一套语言：左栏不套卡片、不设页头，
// 筛选按钮平铺在列表顶部；右栏顶部是独立搜索框，下面是操作面板。
//
// 选中是多选：点一行就切换该行的选中状态（不需要按 Ctrl —— 启动器里没有
// 文件管理器的拖框习惯，改成"点一下选一个"更符合直觉）。批量操作都走后端
// 的 `*_many` 命令，一次广播一次刷新，避免 N 个模组触发 N 次列表请求。
//
// 列表由后端 `mods.changed` 事件驱动刷新：导入 / 启停 / 删除 / 编辑清单
// 成功后后端都会广播，这里订阅后按版本名过滤，避免多处手写刷新导致状态打架。

import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { ChevronRight, Package, Upload } from "@lucide/vue";
import PcModCover from "./PcModCover.vue";

import { useI18n } from "../../i18n";
import { usePlatform } from "../../composables/usePlatform";
import { showToast } from "../../composables/useToast";
import { isKernelApiError } from "../../api/core";
import ModEditDialog from "./ModEditDialog.vue";
import { usePcMods, checkPcMods, pcMessage } from './pcMods';
import PcModPreview from './PcModPreview.vue';
import ModRow from "./ModRow.vue";
import ModsPanel from "./ModsPanel.vue";
import InstanceSearchBox from "./InstanceSearchBox.vue";
import InstanceResourceLayout from "../../components/InstanceResourceLayout.vue";
import ModDetailPanel from "./ModDetailPanel.vue";
import CoButton from "../../components/ui/CoButton.vue";
import { pickGlobalImport } from "../../services/import-queue";
import {
  homeModsApplyUpdates,
  homeModsImportDll,
  homeModsImportZip,
  homeModsList,
  homeModsOpenFolder,
  homeModsRemove,
  homeModsRemoveMany,
  homeModsSetEnabled,
  homeModsSetEnabledMany,
  homeModsUpdates,
  type ModView,
} from "../../api/home";
import { onContentInstallFinished, onModsChanged } from "../../events";
import { useVersionInstance } from "./useVersionInstance";
import { useCompatibilityText } from '../../services/compatibility-messages';
import { open as openDialog } from "@tauri-apps/plugin-dialog";

type ModFilter = "all" | "enabled" | "disabled" | "updatable";

const { t } = useI18n();
const router = useRouter();
const { isAndroid, isWindows } = usePlatform();
const { currentName, current } = useVersionInstance();
const compatText = useCompatibilityText();

const unsupported = computed(() => !isAndroid.value && !!current.value?.compatibility);
const managedDesktop = computed(() => isWindows.value && !isAndroid.value && !!current.value && !unsupported.value
  && !current.value.is_android && !!current.value.loader && current.value.mode !== 'uwp');
const updateEnvironment = () => JSON.stringify([current.value?.loader, current.value?.game_version]);
const mods = ref<ModView[]>([]);
/** 安卓模组页与原生模块页分视图：这里不重复展示 `preload-native`。 */
const baseMods = computed(() => isAndroid.value ? mods.value.filter((mod) => mod.mod_type !== "preload-native") : mods.value);
const skipped = ref(0);
const loading = ref(false);
const errorText = ref("");
const search = ref("");
const filter = ref<ModFilter>("all");
const selectedFolders = ref<string[]>([]);
const androidUpdates = ref<Record<string, string>>({});
const { state: pc, status, count, busy, plan, byFolder, targets, preview, apply } = usePcMods(
  () => managedDesktop.value ? currentName.value : '', () => baseMods.value, updateEnvironment,
);
const updates = computed<Record<string, string>>(() => isAndroid.value ? androidUpdates.value : Object.fromEntries(
  [...byFolder.value].flatMap(([folder, entry]) => entry.status === 'available' && entry.target_version && !entry.key.startsWith('local:')
    ? [[folder, entry.target_version]] : []),
));
const importing = ref(false);
const updating = ref(false);
const editOpen = ref(false);

/** 编辑清单的目标（单选语义：悬停行上的「详情/编辑」都指向当前单选的那一个）。 */
const editTarget = computed(
  () => mods.value.find((mod) => mod.folder === selectedFolders.value[0]) ?? null,
);

const updateCount = computed(() => isAndroid.value ? Object.keys(updates.value).length : count.value);

const counts = computed(() => ({
  all: baseMods.value.length,
  enabled: baseMods.value.filter((mod) => mod.enabled).length,
  disabled: baseMods.value.filter((mod) => !mod.enabled).length,
  updatable: updateCount.value,
}));

const filters = computed(() => [
  { value: "all" as ModFilter, label: t("module.home.mods.filters.all"), count: counts.value.all },
  {
    value: "enabled" as ModFilter,
    label: t("module.home.mods.filters.enabled"),
    count: counts.value.enabled,
  },
  {
    value: "disabled" as ModFilter,
    label: t("module.home.mods.filters.disabled"),
    count: counts.value.disabled,
  },
  {
    value: "updatable" as ModFilter,
    label: t("module.home.mods.filters.updatable"),
    count: counts.value.updatable,
  },
]);

const filtered = computed(() => {
  const query = search.value.trim().toLowerCase();
  return baseMods.value.filter((mod) => {
    if (filter.value === "enabled" && !mod.enabled) return false;
    if (filter.value === "disabled" && mod.enabled) return false;
    if (filter.value === "updatable" && !updates.value[mod.folder]) return false;
    if (!query) return true;
    return (
      mod.name.toLowerCase().includes(query) ||
      mod.lip_package?.key.toLowerCase().includes(query) ||
      mod.folder.toLowerCase().includes(query) ||
      mod.mod_type.toLowerCase().includes(query) ||
      mod.author.toLowerCase().includes(query) ||
      mod.description.toLowerCase().includes(query)
    );
  });
});

const expandedPackages = ref(new Set<string>());
const packageSizes = computed(() => {
  const sizes = new Map<string, number>();
  for (const mod of baseMods.value) {
    const key = mod.lip_package?.key;
    if (key) sizes.set(key, (sizes.get(key) ?? 0) + 1);
  }
  return sizes;
});
const visibleGroups = computed(() => {
  const groups = new Map<string, ModView[]>();
  for (const mod of filtered.value) {
    const key = !isAndroid.value && mod.lip_package ? `lip:${mod.lip_package.key}` : `folder:${mod.folder}`;
    const rows = groups.get(key);
    if (rows) rows.push(mod);
    else groups.set(key, [mod]);
  }
  return [...groups].map(([key, rows]) => ({
    key, rows, first: rows[0],
    grouped: key.startsWith("lip:") && (packageSizes.value.get(rows[0].lip_package?.key ?? "") ?? 0) > 1,
  }));
});
function toggleGroup(key: string) {
  const next = new Set(expandedPackages.value);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  expandedPackages.value = next;
}

const selectedMods = computed(() =>
  baseMods.value.filter((mod) => selectedFolders.value.includes(mod.folder)),
);

/** 安卓详情面板的单选目标。 */
const selectedMod = computed(
  () => baseMods.value.find((mod) => mod.folder === selectedFolders.value[0]) ?? null,
);

const managedSelection = computed(() => !isAndroid.value && selectedMods.value.some(mod => mod.lip_package));
const selectedUpdatable = computed(
  () => isAndroid.value ? selectedMods.value.filter((mod) => updates.value[mod.folder]).length : targets(selectedMods.value).size,
);

const emptyText = computed(() => {
  if (search.value.trim()) return t("module.home.mods.empty_search");
  if (filter.value !== "all") return t("module.home.mods.empty_filter");
  if (isAndroid.value && mods.value.length > 0 && baseMods.value.length === 0) return t("module.home.mods.empty_native_only");
  return t("module.home.mods.empty");
});

let generation = 0;
async function refresh(force = false) {
  const request = ++generation;
  if (unsupported.value) { mods.value = []; selectedFolders.value = []; loading.value = false; return; }
  // 实例名还没解析出来（刚进页面 / 刚切实例）：空名字会被后端拒绝成「版本名不能为空」，
  // 那个错误还会晚于随后成功的请求落到 UI，把已经读到的列表盖成一条报错。
  const name = currentName.value;
  if (!name) {
    mods.value = [];
    skipped.value = 0;
    selectedFolders.value = [];
    errorText.value = "";
    loading.value = false;
    return;
  }
  loading.value = isAndroid.value || !mods.value.length;
  errorText.value = "";
  try {
    const result = await homeModsList(name);
    // 请求期间实例已切换：丢弃过期结果，别让旧实例的列表盖掉新实例。
    if (name !== currentName.value || request !== generation) return;
    mods.value = result.mods;
    skipped.value = result.skipped;
    // 选中项可能已被删除或改名。
    selectedFolders.value = selectedFolders.value.filter((folder) =>
      result.mods.some((mod) => mod.folder === folder),
    );
  } catch (e) {
    if (name !== currentName.value || request !== generation) return;
    errorText.value = String(e);
    mods.value = [];
    skipped.value = 0;
    selectedFolders.value = [];
  } finally {
    if (name === currentName.value && request === generation) loading.value = false;
  }
  if (name !== currentName.value || request !== generation) return;
  if (errorText.value) return;
  if (!isAndroid.value) {
    if (managedDesktop.value) void checkPcMods(name, mods.value, force, updateEnvironment());
    return;
  }
  await refreshUpdates(name, request);
}

/** 更新检查是网络请求：列表先渲染，徽标后补，不阻塞首屏。 */
async function refreshUpdates(name: string, request: number) {
  try {
    const list = await homeModsUpdates(name);
    if (name !== currentName.value || request !== generation) return;
    const map: Record<string, string> = {};
    for (const update of list) map[update.folder] = update.latest_version;
    androidUpdates.value = map;
  } catch {
    if (name === currentName.value && request === generation) androidUpdates.value = {};
  }
}

let disposed = false;
let offInstall: (() => void) | undefined;
let dispose: (() => void) | null = null;

onMounted(() => {
  void refresh();
  dispose = null;
  if (!isAndroid.value) void onContentInstallFinished(() => {
    if (managedDesktop.value && !disposed) void refresh();
  }).then(off => {
    if (disposed) off();
    else offInstall = off;
  });
  void onModsChanged((name) => {
    if (name === currentName.value) void refresh();
  }).then((off) => {
    if (disposed) off();
    else dispose = off;
  });
});

onUnmounted(() => {
  disposed = true;
  generation++;
  offInstall?.();
  dispose?.();
  dispose = null;
});

watch([currentName, () => current.value?.loader, () => current.value?.game_version], ([name], [previous]) => {
  if (managedDesktop.value && name === previous) void refresh(true);
});
watch([currentName, managedDesktop, unsupported], () => {
  mods.value = [];
  expandedPackages.value = new Set();
  editOpen.value = false;
  androidUpdates.value = {};
  selectedFolders.value = [];
  void refresh();
});

function isSelected(folder: string): boolean {
  return selectedFolders.value.includes(folder);
}

function toggle(folder: string) {
  // 安卓是单选详情：再次点击保持选中，不切换取消。
  if (isAndroid.value) { selectedFolders.value = [folder]; return; }
  selectedFolders.value = isSelected(folder)
    ? selectedFolders.value.filter((item) => item !== folder)
    : [...selectedFolders.value, folder];
}

function clearSelection() {
  selectedFolders.value = [];
}

function selectOnly(folder: string) {
  selectedFolders.value = [folder];
}

async function runImport(attempt: (overwrite: boolean) => Promise<unknown>) {
  importing.value = true;
  try {
    await attempt(false);
  } catch (e) {
    if (isKernelApiError(e) && e.kind === "conflict") {
      if (!window.confirm(t("module.home.mods.overwrite_confirm"))) return;
      try {
        await attempt(true);
      } catch (retry) {
        showToast(String(retry), "error");
        return;
      }
    } else {
      showToast(String(e), "error");
      return;
    }
  } finally {
    importing.value = false;
  }
  showToast(t("module.home.mods.imported"), "success");
}

async function importZipPath(path: string) {
  await runImport((overwrite) => homeModsImportZip(currentName.value, path, overwrite));
}

/** 安卓：通过全局导入票据选择 `.mcmod`，由内核校验并安装。 */
function importMod() {
  if (!currentName.value) { showToast(t("module.home.mods.empty"), "info"); return; }
  void pickGlobalImport({ target: "mod", instance: currentName.value });
}

async function importZipDialog() {
  const picked = await openDialog({
    multiple: false,
    filters: [{ name: t("module.home.mods.zip_filter"), extensions: ["zip"] }],
  });
  if (typeof picked !== "string" || !picked) return;
  await importZipPath(picked);
}

async function importDll() {
  const picked = await openDialog({
    multiple: false,
    filters: [{ name: t("module.home.mods.dll_filter"), extensions: ["dll"] }],
  });
  if (typeof picked !== "string" || !picked) return;
  // 名称 / 类型 / 版本留空 → 后端按默认值生成清单（名称取文件名词干、类型 preload-native），
  // 需要自定义时可在导入后「编辑清单」。
  await runImport((overwrite) =>
    homeModsImportDll(currentName.value, picked, "", "", "", overwrite),
  );
}

async function openFolder() {
  try {
    await homeModsOpenFolder(currentName.value);
  } catch (e) {
    showToast(String(e), "error");
  }
}

async function setEnabled(mod: ModView, enabled: boolean) {
  try {
    await homeModsSetEnabled(currentName.value, mod.folder, enabled);
  } catch (e) {
    showToast(String(e), "error");
  }
}

async function remove(mod: ModView) {
  if (!isAndroid.value && mod.lip_package) return;
  if (!window.confirm(t("module.home.mods.remove_confirm", { name: mod.name }))) return;
  try {
    await homeModsRemove(currentName.value, mod.folder);
    showToast(t("module.home.mods.removed"), "success");
  } catch (e) {
    showToast(String(e), "error");
  }
}

async function applyUpdates(folders: string[]) {
  if (folders.length === 0) return;
  updating.value = true;
  try {
    const queued = await homeModsApplyUpdates(currentName.value, folders);
    showToast(t("module.home.mods.update_queued", { count: queued }), "success");
    selectedFolders.value = [];
  } catch (e) {
    showToast(String(e), "error");
  } finally {
    updating.value = false;
  }
}

async function commit() {
  const name = currentName.value;
  await apply();
  if (!disposed && name === currentName.value && pc.value.phase === 'success') {
    clearSelection();
    void refresh();
  }
}

function updateAll() {
  if (!isAndroid.value) return void preview(baseMods.value);
  void applyUpdates(Object.keys(updates.value));
}

function updateSelected() {
  if (!isAndroid.value) return void preview(selectedMods.value);
  void applyUpdates(
    selectedMods.value.filter((mod) => updates.value[mod.folder]).map((mod) => mod.folder),
  );
}

async function setEnabledMany(enabled: boolean) {
  const folders = selectedFolders.value;
  if (folders.length === 0) return;
  try {
    const changed = await homeModsSetEnabledMany(currentName.value, folders, enabled);
    showToast(
      t(enabled ? "module.home.mods.enabled_many" : "module.home.mods.disabled_many", {
        count: changed,
      }),
      "success",
    );
    selectedFolders.value = [];
  } catch (e) {
    showToast(String(e), "error");
  }
}

async function removeMany() {
  if (managedSelection.value) return;
  const folders = selectedFolders.value;
  if (folders.length === 0) return;
  if (!window.confirm(t("module.home.mods.remove_many_confirm", { count: folders.length }))) return;
  try {
    const removed = await homeModsRemoveMany(currentName.value, folders);
    showToast(t("module.home.mods.removed_many", { count: removed }), "success");
    selectedFolders.value = [];
  } catch (e) {
    showToast(String(e), "error");
  }
}

/** 详情跳转到内容下载的详情页；手动导入的模组没有来源，给出说明而不是空跳。 */
function openDetail(mod: ModView) {
  const source = mod.source_id || byFolder.value.get(mod.folder)?.source_id;
  if (!source) {
    showToast(t("module.home.mods.detail_unavailable"), "info");
    return;
  }
  void router.push(`/content/${source}`);
}

function editMod(mod: ModView) {
  selectOnly(mod.folder);
  editOpen.value = true;
}
</script>

<template>
  <p v-if="unsupported" class="mods__unsupported" role="status">{{ compatText('unsupported') }}</p>
  <InstanceResourceLayout v-else :expanded="!isAndroid" :class="{ 'mods-management--desktop': !isAndroid }">
    <div class="mods__filters" role="tablist">
      <button
        v-for="item in filters"
        :key="item.value"
        type="button"
        role="tab"
        :aria-selected="filter === item.value"
        :class="['chip', { 'chip--active': filter === item.value }]"
        @click="filter = item.value"
      >
        <span>{{ item.label }}</span>
        <span v-if="item.value !== 'updatable' || isAndroid || item.count || (pc.status === 'ok' && !pc.checking && !pc.expired && !loading)" class="chip__count">{{ item.count }}</span>
      </button>
    </div>

    <p v-if="!isAndroid && !managedDesktop" role="status">{{ pcMessage('missing_loader') }}</p>
    <div v-if="managedDesktop" class="pc-status">
      <span role="status">{{ status }}</span>
      <label><input v-model="pc.allowPrerelease" type="checkbox" :disabled="pc.checking || busy || loading" @change="refresh(true)" /> {{ pcMessage('prerelease') }}</label>
      <button class="chip" type="button" :disabled="pc.checking || busy || loading" @click="refresh(true)">{{ pcMessage('retry') }}</button>
    </div>
    <div class="mods__body">
      <div v-if="loading" class="mods__state">{{ t("common.loading") }}</div>
      <div v-else-if="errorText" class="mods__state">{{ errorText }}</div>
      <div v-else-if="filtered.length === 0" class="mods__state">
        <Package :size="22" :stroke-width="1.5" />
        <span>{{ emptyText }}</span>
      </div>
      <div v-else class="mods__list" role="listbox" :aria-multiselectable="!isAndroid">
        <template v-for="group in visibleGroups" :key="group.key">
          <div v-if="group.grouped" class="pc-package">
            <button class="pc-package__toggle" type="button" :aria-expanded="expandedPackages.has(group.key)" @click="toggleGroup(group.key)">
              <ChevronRight :size="16" :class="{ 'pc-package__chevron--open': expandedPackages.has(group.key) }" />
              <span class="pc-package__cover"><PcModCover :mod="{ ...group.first, icon: null }" :market="byFolder.get(group.first.folder)?.icon" /></span>
              <span class="pc-package__name">{{ group.first.lip_package?.id.split('/').pop() }}<small>{{ group.first.lip_package?.key }}</small></span>
              <span class="pc-package__version">{{ group.first.lip_package?.version }}<template v-if="updates[group.first.folder]"> → {{ updates[group.first.folder] }}</template><small v-if="byFolder.get(group.first.folder)?.reason">{{ pcMessage(byFolder.get(group.first.folder)!.reason!) }}</small></span>
            </button>
            <button v-if="targets(group.rows).size" class="chip" type="button" :disabled="busy || pc.checking" @click="preview(group.rows)">{{ pcMessage('update') }}</button>
          </div>
        <ModRow
          v-for="mod in (!group.grouped || expandedPackages.has(group.key) ? group.rows : [])"
          :key="mod.folder"
          :class="{ 'pc-child': group.grouped }"
          :mod="mod"
          :desktop="!isAndroid"
          :package-child="group.grouped"
          :can-update="!isAndroid && !group.grouped && targets([mod]).size > 0 && !pc.checking"
          :entry="byFolder.get(mod.folder)"
          :pending="pc.checking"
          :fallback-status="managedDesktop ? pc.status : 'blocked'"
          :locked="busy"
          :stale="pc.expired || pc.staleKeys.has(mod.lip_package?.key || '')"
          :selected="isSelected(mod.folder)"
          :hide-actions="isAndroid"
          :update-version="group.grouped ? null : updates[mod.folder] ?? null"
          @toggle="toggle(mod.folder)"
          @detail="openDetail(mod)"
          @folder="openFolder"
          @enable="setEnabled(mod, !mod.enabled)"
          @remove="remove(mod)"
          @update="preview([mod])"
        />
        </template>
      </div>
    </div>

    <p v-if="skipped > 0 && !isAndroid" class="mods__skipped">
      {{ t("module.home.mods.skipped", { count: skipped }) }}
    </p>

    <template #aside>
      <div class="aside-toolbar">
        <InstanceSearchBox
          v-model="search"
          compact
          :placeholder="t('module.home.mods.search_placeholder')"
        />
        <CoButton v-if="isAndroid"
          variant="primary"
          class="import-button"
          :disabled="!currentName"
          :title="t('module.home.mods.import_mod')"
          :aria-label="t('module.home.mods.import_mod')"
          @click="importMod"
        >
          <Upload :size="16" />
        </CoButton>
      </div>
      <template v-if="isAndroid">
        <ModDetailPanel
          :mod="selectedMod"
          kind="mod"
          @toggle="selectedMod && setEnabled(selectedMod, $event)"
          @remove="selectedMod && remove(selectedMod)"
        />
      </template>
      <ModsPanel
        v-else
        :selected-count="selectedFolders.length"
        :can-edit="selectedFolders.length === 1"
        :managed="managedSelection"
        :selected-updatable="selectedUpdatable"
        :updatable-count="updateCount"
        :importing="importing"
        :updating="updating || busy"
        :checking="pc.checking || pc.expired || loading"
        @open-folder="openFolder"
        @import-zip="importZipPath"
        @import-zip-dialog="importZipDialog"
        @import-dll="importDll"
        @edit="editTarget && editMod(editTarget)"
        @update-all="updateAll"
        @update-selected="updateSelected"
        @download="router.push('/content')"
        @enable="setEnabledMany(true)"
        @disable="setEnabledMany(false)"
        @remove="removeMany"
        @clear="clearSelection"
        @reject-drop="showToast(t('module.home.mods.drop_not_zip'), 'error')"
      />
    </template>
  </InstanceResourceLayout>

  <PcModPreview v-if="plan" :plan="plan" @cancel="plan = null" @apply="commit" />
  <ModEditDialog v-model:open="editOpen" :version-name="currentName" :mod="editTarget" />
</template>

<style scoped>
/* 左：筛选按钮 + 整列模组。不套卡片，靠行底色区分层次。 */
.pc-status {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--copper-space-2);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}
.pc-package { display: flex; align-items: center; gap: var(--copper-space-2); background: var(--copper-surface-2); border-radius: var(--copper-radius-md); }
.pc-package__toggle { flex: 1; min-width: 0; display: flex; align-items: center; gap: var(--copper-space-2); padding: var(--copper-space-2); color: inherit; background: transparent; border: 0; text-align: start; cursor: pointer; }
.pc-package__chevron--open { transform: rotate(90deg); }
.pc-package__cover { flex: none; width: 34px; height: 34px; border-radius: var(--copper-radius-sm); }
.pc-package__name { min-width: 0; overflow: hidden; text-overflow: ellipsis; flex: 1; }
.pc-package__name small, .pc-package__version small { display: block; color: var(--copper-text-secondary); overflow: hidden; text-overflow: ellipsis; }
.pc-package__version { flex: none; font-size: var(--copper-font-size-xs); }
.pc-child { padding-inline-start: var(--copper-space-5); }
.mods__filters {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--copper-space-1);
}

/* 平铺的筛选胶囊：选中项用强调色的微色阶，不用蓝底白字（主题是铜色）。 */
.chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 30px;
  padding: 0 var(--copper-space-3);
  border: none;
  border-radius: var(--copper-radius-full);
  background: transparent;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-md);
  font-weight: 500;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.chip:hover {
  background: var(--copper-surface-2);
  color: var(--copper-text);
}

.chip--active {
  background: color-mix(in srgb, var(--copper-accent) 14%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 85%, var(--copper-text));
  font-weight: 600;
}

.chip__count {
  font-size: var(--copper-font-size-xs);
  color: var(--copper-text-disabled);
  font-variant-numeric: tabular-nums;
}

.chip--active .chip__count {
  color: inherit;
  opacity: 0.75;
}

.mods__body {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}

.mods__list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 1px;
  padding-bottom: var(--copper-space-4);
}

.mods__state {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-2);
  padding: var(--copper-space-6);
  color: var(--copper-text-disabled);
  font-size: var(--copper-font-size-sm);
  text-align: center;
}

.mods__skipped {
  flex-shrink: 0;
  padding: 0 var(--copper-space-2);
  font-size: var(--copper-font-size-xs);
  color: var(--copper-text-disabled);
}

/* 搜索与导入同一排；导入只留图标，触屏命中区不小于 44px。 */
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
}

/* 大窗口优先呈现筛选、版本状态和批量操作，而不是等比缩放界面。 */
@media (min-width: 960px) {
  html[data-form-factor="desktop"] .mods-management--desktop {
    --copper-control-h: 42px;
    --copper-control-h-sm: 36px;
  }

  html[data-form-factor="desktop"] .mods__unsupported {
    padding: var(--copper-page-pad-y) var(--copper-page-pad-x);
    font-size: 16px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop .mods__filters {
    gap: var(--copper-space-2);
  }

  html[data-form-factor="desktop"] .mods-management--desktop .chip {
    height: var(--copper-control-h);
    padding-inline: var(--copper-space-4);
    font-size: 16px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop .chip__count,
  html[data-form-factor="desktop"] .mods-management--desktop .mods__skipped {
    font-size: 14px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop .mods__list {
    gap: var(--copper-space-1);
  }

  html[data-form-factor="desktop"] .mods-management--desktop .mods__list :deep(.row) {
    min-height: 68px;
    padding-inline: var(--copper-space-4);
  }

  html[data-form-factor="desktop"] .mods-management--desktop .mods__list :deep(.row__icon) {
    width: 42px;
    height: 42px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop .mods__list :deep(.row__action) {
    width: 34px;
    height: 34px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop .mods__state,
  html[data-form-factor="desktop"] .mods-management--desktop :deep(:is(.co-text-field, .co-btn, .row__name, .panel__minor-btn)) {
    font-size: 16px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop :deep(:is(.row__desc, .row__version, .panel__hint, .panel__drop-hint, .panel__count)) {
    font-size: 14px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop :deep(.panel) {
    gap: 16px;
    padding: var(--copper-space-5);
  }

  html[data-form-factor="desktop"] .mods-management--desktop :deep(.panel__drop) {
    gap: var(--copper-space-2);
    padding-block: clamp(18px, 2.8vh, 30px);
  }

  html[data-form-factor="desktop"] .mods-management--desktop :deep(:is(.panel__drop-title, .panel__selection-title)) {
    font-size: 20px;
  }

  html[data-form-factor="desktop"] .mods-management--desktop :deep(.panel__minor) {
    flex-wrap: wrap;
  }
}
</style>
