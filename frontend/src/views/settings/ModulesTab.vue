<script setup lang="ts">
// 模块 Tab：本地已注册模块 × cgl-libs 远端元数据条目的关联展示。
//
// 对应 docs/cgl-libs.md 2.9.4（展示）与 2.9.6（离线回退）：
// - 列表数据源 = `modules_list()` 左外连接 `registry_modules(locale)`（按 id）。
// - 展示名 / 简介取条目 `display_name` / `summary[locale]`，回退 en-US，再回退 id。
// - 加载中 / 离线 / 陈旧（last-known-good）必须有可见 UI，不得用空列表代表了事。
// - 框架图标一律用 lucide，不使用 emoji。

import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import {
  AlertTriangle,
  ArrowLeft,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  LoaderCircle,
  Package,
  PackageCheck,
  RefreshCw,
  ShieldAlert,
} from "@lucide/vue";

import { useRoute, useRouter } from "vue-router";
import { listen } from '@tauri-apps/api/event';
import { pickGlobalImport } from '../../services/import-queue';
import SettingSection from "./SettingSection.vue";
import CoBadge, { type BadgeTone } from "../../components/ui/CoBadge.vue";
import CoButton from "../../components/ui/CoButton.vue";
import CoSwitch from "../../components/ui/CoSwitch.vue";
import CoSkeleton from "../../components/ui/CoSkeleton.vue";
import { moduleMarketInstallStart, moduleMarketJobs, modulesRuntimeReload, type ModuleMarketJob, modulesUninstall, modulesSetEnabled } from "../../api/modules";
import { isKernelApiError } from "../../api/core";
import { reloadInstalledExtension } from "../../modules/inWindowRuntime";
import { kernelInfo } from "../../api/theme";
import { type RegistryPermission } from "../../api/registry";
import {
  useModuleRegistry,
  type BlockReason,
  type ModuleRowView,
} from "../../composables/useModuleRegistry";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";

const { t, locale } = useI18n();

const {
  installedRows,
  installableRows,
  degraded,
  status,
  phase,
  localLoading,
  refreshing,
  checkOnOpen,
  refresh,
  reloadForLocale,
  reloadLocal,
  setLauncherVersion,
} = useModuleRegistry();

/** 展开权限明细的行 id 集合。 */
const expandedPermissions = ref<Record<string, boolean>>({});
/** 本地启用状态覆盖（开关点击后的即时反馈）。 */
const enabledOverride = ref<Record<string, boolean>>({});
watch(installedRows, rows => {
  const remaining = { ...enabledOverride.value };
  for (const row of rows) {
    if (remaining[row.id] === row.local?.enabled) delete remaining[row.id];
  }
  enabledOverride.value = remaining;
});

const M = "settings.modules";
const route = useRoute();
const router = useRouter();
const detailHeading = ref<HTMLElement | null>(null);
let marketTrigger: HTMLElement | null = null;
let marketScroll = 0;
let movedToDetail = false;
const detailId = computed(() => typeof route.query.extension === 'string' ? route.query.extension : '');
const detail = computed(() => detailId.value ? [...installedRows.value, ...installableRows.value].find(row => row.id === detailId.value) : undefined);
async function openDetail(row: ModuleRowView, event: MouseEvent) {
  marketTrigger = event.currentTarget as HTMLElement;
  marketScroll = (marketTrigger.closest('.settings__content-scroll') as HTMLElement | null)?.scrollTop ?? 0;
  movedToDetail = true;
  await router.push({ query: { ...route.query, extension: row.id } });
}
function closeDetail() {
  if (movedToDetail) router.back();
  else { const query = { ...route.query }; delete query.extension; void router.replace({ query }); }
}
watch(detail, async (row, previous) => {
  if (row?.id === previous?.id) return;
  await nextTick();
  if (row) {
    detailHeading.value?.focus({ preventScroll: true });
    detailHeading.value?.closest('.settings__content-scroll')?.scrollTo(0, 0);
  } else if (!detailId.value) {
    movedToDetail = false;
    marketTrigger?.focus({ preventScroll: true });
    marketTrigger?.closest('.settings__content-scroll')?.scrollTo(0, marketScroll);
  }
}, { immediate: true });
const pendingActions = reactive(new Set<string>());
const actionPending = (row: ModuleRowView) => pendingActions.has(row.id);
const actionError = ref("");
const restartRequired = ref(false);
/** 进程内原生后端已装载：必须重启启动器才能再次启用、替换或卸载。 */
const nativeRestartRequired = ref(false);

/** 内核是否以稳定码要求重启启动器。 */
function needsLauncherRestart(error: unknown): boolean {
  return isKernelApiError(error) && error.context.code === "restart_required";
}

/** 统一的失败反馈：重启要求走专用文案，其余保留原始错误。 */
function reportActionFailure(error: unknown) {
  if (needsLauncherRestart(error)) {
    nativeRestartRequired.value = true;
    actionError.value = t(`${M}.native_restart_required`);
    showToast(actionError.value, "error");
    return;
  }
  const code = isKernelApiError(error) ? error.context.code : undefined;
  actionError.value = code === "android_legacy_schema" ? t("extensionView.legacy")
    : code === "module.registry.block.cglm_schema" ? t("extensionView.legacy") : String(error);
  showToast(actionError.value, "error");
}

const marketJobs = ref<ModuleMarketJob[]>([]);
const marketActive = (job: ModuleMarketJob) => ['queued', 'downloading', 'installing'].includes(job.state);
const installing = (row: ModuleRowView) => marketJobs.value.some(job => job.module_id === row.id && marketActive(job));
let readingJobs = false;
async function syncMarketJobs() {
  if (readingJobs) return;
  readingJobs = true;
  try {
    const previous = marketJobs.value;
    const current = await moduleMarketJobs();
    marketJobs.value = current;
    const completed = current.filter(job => job.state === 'completed' && previous.some(old => old.id === job.id && marketActive(old)));
    if (completed.some(job => job.outcome?.restart_required)) restartRequired.value = true;
    if (completed.length) reloadLocal();
  } catch { /* A submission failure is shown by runInstall. */ }
  finally { readingJobs = false; }
}
let jobTimer: ReturnType<typeof setInterval> | undefined;
onMounted(() => { void syncMarketJobs(); jobTimer = setInterval(syncMarketJobs, 2000); });
onUnmounted(() => { if (jobTimer !== undefined) clearInterval(jobTimer); });
async function runInstall(row?: ModuleRowView) {
  if (!row) { await pickGlobalImport({ target: "extension" }); return; }
  if (actionPending(row) || installing(row) || row.blockedBy.length || !row.remoteVersion || (row.installed && !row.installedVersion)) return;
  pendingActions.add(row.id);
  actionError.value = "";
  try {
    const job = await moduleMarketInstallStart(row.id, row.remoteVersion, row.installedVersion);
    marketJobs.value = [...marketJobs.value.filter(old => old.id !== job.id), job];
    showToast(t(M + ".queued"), "success");
    if (job.outcome?.restart_required) restartRequired.value = true;
    if (job.state === 'completed') reloadLocal();
  } catch (error) { reportActionFailure(error); }
  finally { pendingActions.delete(row.id); }
}
function uninstallBlocked(row: ModuleRowView): boolean {
  return row.local?.state === "running" && !row.local.native_install;
}

async function uninstall(row: ModuleRowView) {
  if (actionPending(row) || installing(row) || row.builtin || uninstallBlocked(row)) return;
  if (!window.confirm(t(M + ".uninstall_confirm", { name: row.displayName }))) return;
  pendingActions.add(row.id); actionError.value = "";
  try { await modulesUninstall(row.id); await reloadLocal(); }
  catch (error) { reportActionFailure(error); }
  finally { pendingActions.delete(row.id); }
}

let disposed = false;
let offModulesChanged: (() => void) | undefined;
onMounted(async () => {
  // 热重载事件只刷新列表；是否重启由启用路径自行决定。
  const off = await listen('modules-changed', reloadLocal);
  if (disposed) off(); else offModulesChanged = off;
});
/** 初始化：注入启动器版本供兼容性判定，并加载两侧数据。 */
onMounted(async () => {
  checkOnOpen();
  try {
    const info = await kernelInfo();
    setLauncherVersion(info.version);
  } catch {
    // 内核未就绪时不判负：仅跳过启动器版本相关的前置条件检查。
  }
});

// 语言切换后远端条目需按新 locale 重取内联本地化文本。
watch(locale, () => void reloadForLocale());

onUnmounted(() => {
  disposed = true; offModulesChanged?.();
  // 单例数据保留，事件监听随当前视图卸载。
});

/** 行的启用状态（本地覆盖优先）。 */
function isEnabled(row: ModuleRowView): boolean {
  const override = enabledOverride.value[row.id];
  if (override !== undefined) return override;
  if (row.local?.native_install?.approved === false) return false;
  return row.local?.enabled ?? false;
}

/** 开关是否可用：仅已安装模块可启停。 */
function canToggle(row: ModuleRowView): boolean {
  const receipt = row.local?.native_install;
  return row.local !== null && row.local.error_code !== "android_legacy_schema"
    && (!receipt?.v5 || receipt.frontend_sdk === 3) && !actionPending(row) && !installing(row);
}

async function reloadExtension(row: ModuleRowView) {
  const receipt = row.local?.native_install;
  if (receipt?.frontend_sdk !== 3 || !receipt.approved || actionPending(row) || installing(row) || !isEnabled(row)) return;
  pendingActions.add(row.id); actionError.value = "";
  try {
    if (!await reloadInstalledExtension(row.id, receipt.approval_id)) {
      showToast(t("extensionView.openFirst"), "info");
      return;
    }
    showToast(t("extensionView.reloaded"), "success");
  } catch {
    actionError.value = t("extensionView.reloadFailed"); showToast(actionError.value, "error");
  } finally { pendingActions.delete(row.id); }
}

async function toggleEnabled(row: ModuleRowView, enabled: boolean) {
  const local = row.local;
  if (!local || !canToggle(row)) return;
  const install = local.native_install;
  if (enabled && install && !window.confirm(t(install.v5 ? "extensionView.approve" : M + ".native_enable_confirm", {
    name: row.displayName,
    version: install.version,
    source: install.source === "local" ? t(M + ".native_local_source") : install.source,
    capabilities: install.capabilities.join(", ") || t(M + ".native_no_capabilities"),
  }))) return;
  const previous = isEnabled(row);
  pendingActions.add(row.id);
  actionError.value = "";
  try {
    await modulesSetEnabled(local.id, enabled, enabled ? install : undefined);
    enabledOverride.value = { ...enabledOverride.value, [row.id]: enabled };
    // 附加模块由内核即时热装载/热卸载，只有内置模块仍需要下次启动生效。
    if (install?.v5) await reloadLocal();
    else if (install) await modulesRuntimeReload(local.id);
    else if (local.is_builtin) restartRequired.value = true;
  } catch (e) {
    enabledOverride.value = { ...enabledOverride.value, [row.id]: previous };
    reportActionFailure(e);
  } finally {
    pendingActions.delete(row.id);
  }
}

/** 行级状态徽标。 */
interface RowBadge {
  kind: string;
  label: string;
  tone: BadgeTone;
}

function badgesOf(row: ModuleRowView): RowBadge[] {
  const badges: RowBadge[] = [];
  if (row.yanked) {
    badges.push({ kind: "yanked", label: t(`${M}.status.yanked`), tone: "danger" });
  }
  if (row.hasUpdate) {
    badges.push({
      kind: "update",
      label: t(`${M}.status.update_available`),
      tone: "accent",
    });
  }
  if (!row.installed) {
    badges.push({ kind: "uninstalled", label: t(`${M}.status.not_installed`), tone: "neutral" });
  }
  if (row.blockedBy.length > 0) {
    badges.push({ kind: "incompatible", label: t(`${M}.status.incompatible`), tone: "warning" });
  }
  const state = row.local?.state;
  if (state === "running") {
    badges.push({ kind: "running", label: t(`${M}.status.running`), tone: "success" });
  } else if (state === "failed") {
    badges.push({ kind: "failed", label: t(`${M}.status.failed`), tone: "danger" });
  }
  if (row.local?.suspended) {
    badges.push({ kind: "suspended", label: t(`${M}.status.suspended`), tone: "warning" });
  }
  if (row.local && row.entry === null) {
    badges.push({ kind: "local-only", label: t(`${M}.local_only`), tone: "neutral" });
  }
  return badges;
}

/** 单条不可安装原因的文案。 */
function reasonText(reason: BlockReason, row: ModuleRowView): string {
  if (reason === "asset" && row.entry?.blocked_reason_key === "module.registry.block.cglm_schema") {
    return t("extensionView.legacy");
  }
  switch (reason) {
    case "approval": return t(`${M}.reason.approval`);
    case "asset": return t(`${M}.reason.asset`);
    case "yanked":
      return row.yankReason
        ? `${t(`${M}.reason.yanked`)} ${row.yankReason}`
        : t(`${M}.reason.yanked`);
    case "platform":
      return t(`${M}.reason.platform`);
    case "min_launcher":
      return t(`${M}.reason.min_launcher`, { version: row.entry?.min_launcher ?? "" });
    case "max_launcher":
      return t(`${M}.reason.max_launcher`, { version: row.entry?.max_launcher ?? "" });
    case "api_version":
      return t(`${M}.reason.api_version`);
    case "schema":
      return t(`${M}.reason.schema`);
    default:
      return "";
  }
}

function reasonsOf(row: ModuleRowView): string[] {
  return row.blockedBy.map((r) => reasonText(r, row)).filter((s) => s.length > 0);
}

/**
 * 权限细粒度枚举的框架文案键。
 * 枚举值含 `:`（如 `filesystem:game-dir`），与派生摘要的同名布尔（`network`）分处
 * 不同子命名空间，避免 JSON 键冲突；未知枚举值按 3.1「枚举扩展」规则标注而非报错。
 */
function permissionLabel(permission: RegistryPermission | string): string {
  const key = `${M}.permissions.items.${permission}`;
  const text = t(key);
  return text === key ? t(`${M}.permissions.unknown_item`, { name: permission }) : text;
}

/** 派生摘要三布尔的文案。 */
function derivedLabel(kind: "network" | "spawn_process" | "write_outside_module_dir"): string {
  return t(`${M}.permissions.derived.${kind}`);
}

function togglePermissionDetails(row: ModuleRowView) {
  expandedPermissions.value = {
    ...expandedPermissions.value,
    [row.id]: !expandedPermissions.value[row.id],
  };
}

function isPermissionExpanded(row: ModuleRowView): boolean {
  return expandedPermissions.value[row.id] === true;
}

/** 是否有权限内容需要展示（派生摘要命中或存在细粒度清单）。 */
function hasPermissionInfo(row: ModuleRowView): boolean {
  const derived = row.permissionsDerived;
  const derivedHit = Boolean(
    derived && (derived.network || derived.spawn_process || derived.write_outside_module_dir),
  );
  return derivedHit || row.permissions.length > 0;
}

/** 格式化时间戳（RFC3339 → 本地时间）；无法解析时回落原文。 */
function formatTime(value: string | null): string {
  if (!value) return t(`${M}.metadata_never_updated`);
  const parsed = new Date(value);
  if (Number.isNaN(parsed.getTime())) return value;
  return parsed.toLocaleString(locale.value);
}

/** 是否显示降级横幅。 */
const showDegradedBanner = computed(() => degraded.value && phase.value !== "loading");

/** 内核给出的失败原因。 */
const statusError = computed(() => status.value?.transport_error ?? (status.value?.last_fault_message_key ? t(status.value.last_fault_message_key) : ""));

</script>

<template>
  <div class="modules-tab">
    <article v-if="detail" class="extension-detail">
      <p v-if="actionError" role="alert">{{ actionError }}</p>
      <p v-if="restartRequired" role="status">{{ t(M + ".restart_required") }}</p>
      <button class="extension-back" type="button" @click="closeDetail"><ArrowLeft :size="17" />{{ t(M + ".available_section") }}</button>
      <header class="extension-detail__head">
        <img v-if="detail.iconPath" :src="detail.iconPath" alt="" />
        <Package v-else :size="50" aria-hidden="true" />
        <div>
          <h2 ref="detailHeading" tabindex="-1">{{ detail.displayName }}</h2>
          <p v-if="detail.entry?.author_name">{{ t(M + ".author.by", { name: detail.entry.author_name }) }}</p>
        </div>
        <CoButton variant="primary" :disabled="actionPending(detail) || installing(detail) || detail.blockedBy.length > 0 || (detail.installed && !detail.hasUpdate)" @click="runInstall(detail)">{{ t(M + (detail.hasUpdate ? ".actions.update" : detail.installed ? ".installed_section" : ".actions.install")) }}</CoButton>
      </header>
      <p v-if="detail.summary">{{ detail.summary }}</p>
      <p v-if="reasonsOf(detail).length" role="status">{{ reasonsOf(detail).join(" · ") }}</p>
      <section v-if="detail.entry?.changelog">
        <h3>{{ t(M + ".release_notes") }}</h3>
        <p class="extension-detail__notes">{{ detail.entry?.changelog }}</p>
      </section>
    </article>
    <div v-show="!detail">
    <div v-if="restartRequired" role="status" class="modules-tab__banner modules-tab__banner--info">{{ t(M + ".restart_required") }}</div>
    <div v-if="nativeRestartRequired" role="alert" class="modules-tab__banner modules-tab__banner--warning">{{ t(M + ".native_restart_required") }}</div>
    <div v-if="pendingActions.size" role="status" class="modules-tab__banner modules-tab__banner--info"><LoaderCircle :size="15" class="spin" />{{ t(M + ".working") }}</div>
    <div v-if="actionError" role="alert" class="modules-tab__banner modules-tab__banner--warning">{{ actionError }}</div>
    <SettingSection :title-key="`${M}.installed_section`">
      <div class="modules-tab__toolbar">
        <CoButton size="sm" @click="runInstall()"><PackageCheck :size="14" />{{ t(M + ".import_local") }}</CoButton>
        <CoButton size="sm" :disabled="refreshing" @click="refresh()">
          <RefreshCw :size="14" :class="{ spin: refreshing }" />
          {{ refreshing ? t(`${M}.refreshing`) : t(`${M}.refresh`) }}
        </CoButton>
      </div>

      <CoSkeleton v-if="localLoading && installedRows.length === 0" variant="list" :rows="3" :label="t('common.loading')" />
      <div v-else-if="installedRows.length === 0" class="modules-tab__empty">
        {{ t(`${M}.no_installed`) }}
      </div>

      <div v-for="row in installedRows" :key="row.id" class="modules-tab__row">
        <div class="modules-tab__main">
          <!-- 图标：有本地缓存则显示，否则回退 lucide 占位 -->
          <img
            v-if="row.iconPath"
            class="modules-tab__icon"
            :src="row.iconPath"
            :alt="row.displayName"
          />
          <Package v-else :size="26" class="modules-tab__icon modules-tab__icon--placeholder" />

          <div class="modules-tab__info">
            <div class="modules-tab__title-line">
              <span class="modules-tab__name">{{ row.displayName }}</span>
              <CoBadge
                v-for="badge in badgesOf(row)"
                :key="badge.kind"
                size="sm"
                :tone="badge.tone"
                :label="badge.label"
              />
              <CoBadge v-if="row.builtin" size="sm" tone="neutral" :label="t(`${M}.builtin`)" />
            </div>

            <div v-if="row.summary" class="modules-tab__summary">{{ row.summary }}</div>

            <div class="modules-tab__meta">
              <span class="modules-tab__meta-item">{{ row.id }}</span>
              <span v-if="row.installedVersion" class="modules-tab__meta-item">
                {{ t(`${M}.version.installed`, { version: row.installedVersion }) }}
              </span>
              <span v-else class="modules-tab__meta-item modules-tab__meta-item--muted">
                {{ t(`${M}.version.unknown`) }}
              </span>
              <span
                v-if="row.hasUpdate && row.remoteVersion"
                class="modules-tab__meta-item modules-tab__meta-item--accent"
              >
                {{ t(`${M}.version.remote`, { version: row.remoteVersion }) }}
              </span>
            </div>

            <div v-if="row.local?.native_install" class="modules-tab__local-only">
              <ShieldAlert :size="13" />
              <span>{{ t(row.local.native_install.v5 ? (row.local.native_install.frontend_sdk !== 3 ? "extensionView.legacy" : isEnabled(row) ? "extensionView.enabled" : "extensionView.approval") : M + (isEnabled(row) ? '.native_label' : '.native_approval_needed')) }}</span>
            </div>

            <ul v-if="reasonsOf(row).length > 0" class="modules-tab__reasons">
              <li v-for="(reason, idx) in reasonsOf(row)" :key="idx">{{ reason }}</li>
            </ul>

            <div v-else-if="row.local && row.entry === null" class="modules-tab__local-only">
              <CircleAlert :size="13" />
              <span>{{ t(`${M}.local_only_hint`) }}</span>
            </div>

            <div v-if="row.local?.error_code || row.local?.error" class="modules-tab__error">
              {{ row.local.error_code === "node_backend_removed" ? t(`${M}.node_backend_removed`)
                : row.local.error_code === "android_legacy_schema" ? t("extensionView.legacy") : row.local.error }}
            </div>

            <!-- 权限横幅：三布尔摘要，可展开细粒度清单 -->
            <div v-if="hasPermissionInfo(row)" class="modules-tab__perms">
              <button class="modules-tab__perms-toggle" @click="togglePermissionDetails(row)">
                <component
                  :is="isPermissionExpanded(row) ? ChevronDown : ChevronRight"
                  :size="13"
                />
                <span>{{ t(`${M}.permissions.summary`) }}</span>
              </button>
              <span class="modules-tab__perms-summary">
                <template v-if="row.permissionsDerived">
                  <span v-if="row.permissionsDerived.network" class="modules-tab__chip">
                    {{ derivedLabel("network") }}
                  </span>
                  <span v-if="row.permissionsDerived.spawn_process" class="modules-tab__chip">
                    {{ derivedLabel("spawn_process") }}
                  </span>
                  <span
                    v-if="row.permissionsDerived.write_outside_module_dir"
                    class="modules-tab__chip"
                  >
                    {{ derivedLabel("write_outside_module_dir") }}
                  </span>
                </template>
                <span
                  v-if="row.permissions.length === 0 || !row.permissionsDerived"
                  class="modules-tab__chip modules-tab__chip--muted"
                >
                  {{ t(`${M}.permissions.none`) }}
                </span>
              </span>
              <ul v-if="isPermissionExpanded(row)" class="modules-tab__perms-list">
                <li v-for="permission in row.permissions" :key="permission">
                  {{ permissionLabel(permission) }}
                  <code class="modules-tab__perm-code">{{ permission }}</code>
                </li>
              </ul>
            </div>
          </div>

          <div class="modules-tab__control">
            <CoButton v-if="row.local?.native_install?.frontend_sdk === 3 && row.local.native_install.approved && isEnabled(row)" size="sm" :disabled="actionPending(row) || installing(row)" @click="reloadExtension(row)">{{ t('extensionView.reload') }}</CoButton>
            <CoButton v-if="row.hasUpdate && !row.builtin && !row.blockedBy.length" size="sm" variant="primary" :disabled="actionPending(row) || installing(row)" @click="runInstall(row)">{{ t(M + ".actions.update") }}</CoButton>
            <CoButton v-if="!row.builtin" size="sm" :disabled="actionPending(row) || installing(row) || uninstallBlocked(row)" :title="uninstallBlocked(row) ? t(M + '.uninstall_running') : ''" @click="uninstall(row)">{{ t(M + ".actions.uninstall") }}</CoButton>
            <CoSwitch
              :model-value="isEnabled(row)"
              :disabled="!canToggle(row)"
              :label="row.displayName"
              @update:model-value="toggleEnabled(row, $event)"
            />
          </div>
        </div>
      </div>
    </SettingSection>

    <section data-settings-anchor="extension-market" tabindex="-1" class="extension-market" aria-labelledby="extension-market-title">
      <h2 id="extension-market-title">{{ t(M + ".available_section") }}</h2>
      <div v-if="refreshing" class="modules-tab__banner modules-tab__banner--info" role="status">
        <LoaderCircle :size="15" class="spin" aria-hidden="true" />
        <span>{{ t(`${M}.loading_metadata`) }}</span>
      </div>

      <div v-if="showDegradedBanner" class="modules-tab__banner modules-tab__banner--warning" role="status">
        <AlertTriangle :size="15" class="modules-tab__banner-icon" aria-hidden="true" />
        <div class="modules-tab__banner-text">
          <strong>{{ t(`${M}.` + (phase === 'unavailable' ? 'metadata_unavailable_title' : 'metadata_stale')) }}</strong>
          <div class="modules-tab__banner-hint">
            {{ phase === 'unavailable' ? t(`${M}.metadata_unavailable_hint`) : t(`${M}.metadata_stale_hint`, { time: formatTime(status?.fetched_at ? new Date(status.fetched_at * 1000).toISOString() : null) }) }}
            <span v-if="statusError" class="modules-tab__banner-error">{{ statusError }}</span>
            <span v-if="status?.using_last_known_good">{{ t(`${M}.last_known_good`) }}</span>
          </div>
        </div>
      </div>

      <!-- Report signature status only if a catalog was loaded. -->
      <div v-if="phase === 'ready' && status && !status.signature_verified" class="modules-tab__banner modules-tab__banner--muted">
        <ShieldAlert :size="15" class="modules-tab__banner-icon" aria-hidden="true" />
        <div class="modules-tab__banner-text">
          <strong>{{ t(`${M}.signature_not_enabled`) }}</strong>
          <div class="modules-tab__banner-hint">{{ t(`${M}.signature_not_enabled_hint`) }}</div>
        </div>
      </div>

      <div v-if="!installableRows.length && !refreshing && phase === 'ready'" class="modules-tab__empty">{{ t(`${M}.no_available`) }}</div>
      <ul v-if="installableRows.length" class="extension-market__list">
        <li v-for="row in installableRows" :key="row.id" class="extension-market__row">
          <button class="extension-market__entry" type="button" @click="openDetail(row, $event)">
            <img v-if="row.iconPath" :src="row.iconPath" alt="" />
            <Package v-else :size="36" aria-hidden="true" />
            <span class="extension-market__text">
              <strong>{{ row.displayName }}</strong>
              <small v-if="row.entry?.author_name">{{ t(M + ".author.by", { name: row.entry.author_name }) }}</small>
              <span v-if="row.summary">{{ row.summary }}</span>
            </span>
          </button>
          <CoButton size="sm" variant="primary" :disabled="actionPending(row) || installing(row) || row.blockedBy.length > 0" @click="runInstall(row)">
            {{ t(M + ".actions.install") }}
          </CoButton>
        </li>
      </ul>
    </section>
    </div>
  </div>
</template>

<style scoped>
.extension-market { margin-block: var(--copper-space-5); }
.extension-market h2 { font-size: var(--copper-font-size-lg); }
.extension-market__list { list-style: none; margin: 0; padding: 0; }
.extension-market__row, .extension-detail__head { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 12px; padding-block: 8px; }
.extension-market__entry, .extension-back { border: 0; color: inherit; background: transparent; cursor: pointer; text-align: start; border-radius: var(--copper-radius-control); }
.extension-market__entry { display: grid; grid-template-columns: 42px minmax(0,1fr); align-items: start; gap: 12px; min-width: 0; padding: 8px; }
.extension-market__entry:hover, .extension-back:hover { background: var(--copper-surface-2); }
.extension-market__entry img, .extension-detail__head img { width: 100%; aspect-ratio: 1; object-fit: contain; border-radius: var(--copper-radius-sm); }
.extension-market__text { display: grid; gap: 3px; overflow-wrap: anywhere; }
.extension-market__text small, .extension-market__text > span, .extension-detail__head p { color: var(--copper-text-secondary); }
.extension-market__text > span { font-size: var(--copper-font-size-sm); }
.extension-back { display: inline-flex; align-items: center; gap: 8px; min-height: 44px; padding: 8px; }
.extension-detail { overflow-wrap: anywhere; }
.extension-detail__head { grid-template-columns: 56px minmax(0, 1fr) auto; margin-block: 12px; }
.extension-detail__head :is(h2,p) { margin: 0; }
.extension-detail__notes { white-space: pre-wrap; line-height: 1.65; }
.settings-body--narrow .extension-market__row { grid-template-columns: minmax(0, 1fr); gap: 2px; }
.settings-body--narrow :is(.extension-market__row, .extension-detail__head) > :last-child { justify-self: end; grid-column: 1 / -1; min-height: 44px; }
.settings-body--narrow .extension-detail__head { grid-template-columns: 48px minmax(0, 1fr); }
.settings-body--narrow :is(.modules-tab__toolbar, .modules-tab__control) { flex-wrap: wrap; }

.modules-tab {
  max-width: 760px;
}

.modules-tab__banner {
  display: flex;
  align-items: flex-start;
  gap: var(--copper-space-2);
  padding: var(--copper-space-3);
  margin-bottom: var(--copper-space-4);
  border: none;
  box-shadow: var(--copper-shadow-card);
  border-radius: var(--copper-radius-card);
  font-size: var(--copper-font-size-sm);
}

.modules-tab__banner--info {
  background: var(--copper-material-card);
  color: var(--copper-text-secondary);
}

.modules-tab__banner--warning {
  background: color-mix(in srgb, var(--copper-warning) 10%, var(--copper-surface));
  color: var(--copper-warning);
}

.modules-tab__banner--muted {
  background: var(--copper-material-card);
  color: var(--copper-text-secondary);
}

.modules-tab__banner-icon {
  flex-shrink: 0;
  margin-top: 1px;
}

.modules-tab__banner-text {
  min-width: 0;
}

.modules-tab__banner-hint {
  margin-top: 2px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.modules-tab__banner-error {
  display: block;
  color: var(--copper-danger);
  overflow-wrap: anywhere;
}

.modules-tab__toolbar {
  display: flex;
  justify-content: flex-end;
  padding: var(--copper-space-2) 0;
}

.modules-tab__empty {
  padding: var(--copper-space-6) 0;
  text-align: center;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
}

.modules-tab__row {
  border: 0;
  border-radius: var(--copper-radius-control);
  padding-inline: var(--copper-space-3);
  transition: background var(--copper-duration-fast);
}
.modules-tab__row:hover, .modules-tab__row:focus-within {
  background: var(--copper-surface-2);
}

.modules-tab__main {
  display: flex;
  align-items: flex-start;
  gap: var(--copper-space-3);
  min-height: 52px;
  padding: var(--copper-space-3) 0;
}

.modules-tab__icon {
  flex-shrink: 0;
  width: 32px;
  height: 32px;
  border-radius: var(--copper-radius-sm);
  object-fit: contain;
}

.modules-tab__icon--placeholder {
  color: var(--copper-text-secondary);
  padding: 3px;
  background: var(--copper-surface-2);
}

.modules-tab__info {
  flex: 1;
  min-width: 0;
}

.modules-tab__title-line {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--copper-space-2);
}

.modules-tab__name {
  font-size: var(--copper-font-size-md);
  font-weight: 600;
}

.modules-tab__summary {
  margin-top: 3px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.modules-tab__meta {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--copper-space-3);
  margin-top: 4px;
  font-size: var(--copper-font-size-xs);
  color: var(--copper-text-secondary);
}

.modules-tab__meta-item--muted {
  color: var(--copper-text-disabled);
}

.modules-tab__meta-item--accent {
  color: var(--copper-accent-text);
}

.modules-tab__reasons {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--copper-space-2);
  margin: 4px 0 0;
  padding: 0;
  list-style: none;
  color: var(--copper-warning);
  font-size: var(--copper-font-size-xs);
}

.modules-tab__reasons li + li::before {
  content: "·";
  margin-right: var(--copper-space-1);
}

.modules-tab__local-only {
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
  margin-top: 4px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.modules-tab__error {
  margin-top: 4px;
  color: var(--copper-danger);
  font-size: var(--copper-font-size-xs);
  overflow-wrap: anywhere;
}

.modules-tab__perms {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--copper-space-2);
  margin-top: 6px;
}

.modules-tab__perms-toggle {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  border: none;
  background: transparent;
  padding: 0;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  cursor: pointer;
  border-radius: var(--copper-radius-control);
  min-height: 28px;
  transition: color var(--copper-duration-fast) var(--copper-easing);
}

.modules-tab__perms-toggle:hover {
  color: var(--copper-text);
}

.modules-tab__perms-summary {
  display: inline-flex;
  flex-wrap: wrap;
  gap: var(--copper-space-1);
}

.modules-tab__chip {
  padding: 1px 8px;
  border-radius: var(--copper-radius-full);
  background: color-mix(in srgb, var(--copper-warning) 14%, transparent);
  color: var(--copper-warning);
  font-size: var(--copper-font-size-xs);
}

.modules-tab__chip--muted {
  background: var(--copper-surface-3);
  color: var(--copper-text-secondary);
}

.modules-tab__perms-list {
  flex-basis: 100%;
  margin: var(--copper-space-1) 0 0;
  padding-left: var(--copper-space-5);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  line-height: 1.7;
}

.modules-tab__perm-code {
  margin-left: var(--copper-space-2);
  color: var(--copper-text-disabled);
}

.modules-tab__control {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  padding-top: 4px;
}

.spin {
  animation: spin 1.2s linear infinite;
}

html[data-motion="reduced"] .spin { animation: none; }
@media (prefers-reduced-motion: reduce) { .spin { animation: none; } }

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}
</style>
