<script setup lang="ts">
// GitHub 统一加速设置面板：总开关、地区默认说明、自动/手动选路、节点测速与自定义前缀。
//
// 配置本身由内核的 GithubProxyService 持有；本组件只读快照 + 发命令。
// 测速是后台任务：命令立即返回，进度由 github-proxy-probe 事件推动，结束再拉一次快照
// 拿到缓存时间与最终判定，避免自己推断状态。

import { computed, onMounted, onUnmounted, ref } from "vue";
import { Check, Gauge, Globe2, Plus, X } from "@lucide/vue";
import type { UnlistenFn } from "@tauri-apps/api/event";

import SettingSection from "./SettingSection.vue";
import SettingRow from "./SettingRow.vue";
import CoButton from "../../components/ui/CoButton.vue";
import CoSwitch from "../../components/ui/CoSwitch.vue";
import CoTextField from "../../components/ui/CoTextField.vue";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";
import {
  githubProxyAddCustom,
  githubProxyCancelProbe,
  githubProxyProbe,
  githubProxyRemoveCustom,
  githubProxySetEnabled,
  githubProxySetMode,
  githubProxySetSelected,
  githubProxySnapshot,
  listenGithubProxyProbe,
  type GithubCapability,
  type GithubProxyNode,
  type GithubProxyProbeEvent,
  type GithubProxySnapshot,
} from "../../api/githubProxy";

const { t, locale } = useI18n();

/** 节点能力徽章顺序：asset 与 raw 共用探针，不单独展示，避免重复计时。 */
const CAPABILITIES: GithubCapability[] = ["api", "raw", "git"];

const snapshot = ref<GithubProxySnapshot | null>(null);
const loading = ref(true);
const pending = ref("");
const customPrefix = ref("");
const probeRequested = ref(false);
/** 刚发起测速的时间戳：按钮运行中会变成「取消」，短时间内的连点不应把它取消掉。 */
let probeStartedAt = 0;
const PROBE_CANCEL_GUARD_MS = 700;
let unlisten: UnlistenFn | null = null;
/** 事件桥不可用时用快照轮询兜底；只在测速期间存在，结束即清理。 */
let probeWatch: ReturnType<typeof setInterval> | null = null;

const nodes = computed(() => snapshot.value?.nodes ?? []);
const enabled = computed(() => snapshot.value?.enabled ?? false);
const mode = computed(() => snapshot.value?.mode ?? "auto");
const probeRunning = computed(() => probeRequested.value || (snapshot.value?.probeRunning ?? false));
const probePercent = computed(() => {
  const total = snapshot.value?.probeTotal ?? 0;
  if (!total) return 0;
  return Math.min(100, Math.round(((snapshot.value?.probeDone ?? 0) / total) * 100));
});
const regionLabel = computed(() => {
  const region = snapshot.value?.region?.trim();
  return region ? region.toUpperCase() : t("settings.general.github_proxy_region_unknown");
});
const regionSourceLabel = computed(() => {
  const source = snapshot.value?.regionSource?.trim();
  if (source === "windows-geo" || source === "system") {
    return t("settings.general.github_proxy_region_source_system");
  }
  if (source === "env" || source === "locale") {
    return t("settings.general.github_proxy_region_source_locale");
  }
  return t("settings.general.github_proxy_region_source_unknown");
});
const probedAtLabel = computed(() => {
  const at = snapshot.value?.probedAt;
  if (!at) return t("settings.general.github_proxy_probe_never");
  const when = new Intl.DateTimeFormat(locale.value, {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  }).format(new Date(at * 1000));
  return snapshot.value?.probeFresh
    ? t("settings.general.github_proxy_probed_at", { time: when })
    : t("settings.general.github_proxy_probed_stale", { time: when });
});

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function applySnapshot(next: GithubProxySnapshot) {
  snapshot.value = next;
}

async function refresh() {
  try {
    applySnapshot(await githubProxySnapshot());
  } catch (error) {
    showToast(errorText(error), "error");
  } finally {
    loading.value = false;
  }
}

async function run(key: string, task: () => Promise<GithubProxySnapshot>) {
  if (pending.value) return;
  pending.value = key;
  try {
    applySnapshot(await task());
  } catch (error) {
    showToast(errorText(error), "error");
  } finally {
    pending.value = "";
  }
}

function setEnabled(value: boolean) {
  void run("enabled", () => githubProxySetEnabled(value));
}

function setMode(value: "auto" | "manual") {
  if (mode.value === value) return;
  void run("mode", () => githubProxySetMode(value));
}

function selectNode(node: GithubProxyNode) {
  if (mode.value !== "manual" || snapshot.value?.selected === node.id) return;
  void run("selected", () => githubProxySetSelected(node.id));
}

function startProbe(force: boolean) {
  if (probeRunning.value) {
    // 按钮在运行中就是「取消」；发起后的保护窗口内忽略点击，避免双击刚启动就取消。
    if (performance.now() - probeStartedAt < PROBE_CANCEL_GUARD_MS) return;
    void cancelProbe();
    return;
  }
  probeStartedAt = performance.now();
  probeRequested.value = true;
  void githubProxyProbe(force)
    .then(async () => {
      // 命令成功只代表后台任务已启动；读一次快照确认状态，并启动兜底轮询。
      await refresh();
      if (snapshot.value?.probeRunning) {
        startProbeWatch();
      } else {
        probeRequested.value = false;
      }
    })
    .catch((error) => {
      // 命令立即返回；真正的结束以 github-proxy-probe 事件为准，避免按钮闪回。
      probeRequested.value = false;
      stopProbeWatch();
      showToast(errorText(error), "error");
    });
}

function stopProbeWatch() {
  if (probeWatch !== null) {
    clearInterval(probeWatch);
    probeWatch = null;
  }
}

/** 事件正常时会先一步结束；这里只保证事件丢失或桥不可用时按钮不会卡住。 */
function startProbeWatch() {
  stopProbeWatch();
  probeWatch = setInterval(async () => {
    await refresh();
    if (!snapshot.value?.probeRunning) {
      probeRequested.value = false;
      stopProbeWatch();
    }
  }, 1000);
}

async function cancelProbe() {
  try {
    await githubProxyCancelProbe();
  } catch (error) {
    showToast(errorText(error), "error");
  }
}

function onProbeEvent(event: GithubProxyProbeEvent) {
  // 首个事件到达后由快照状态接管，避免命令已返回但事件未到时按钮闪回。
  probeRequested.value = false;
  const current = snapshot.value;
  if (!current) return;
  current.probeRunning = event.running;
  current.probeDone = event.done;
  current.probeTotal = event.total;
  if (event.nodeId && event.kind) {
    const node = current.nodes.find((item) => item.id === event.nodeId);
    if (node) {
      node.latencyMs[event.kind] = event.latencyMs;
      node.available[event.kind] = event.ok;
      node.errors[event.kind] = event.error;
    }
  }
  if (!event.running) {
    // 结束事件只带总量；缓存时间与 fresh 判定以快照为准。
    stopProbeWatch();
    void refresh();
  }
}

function addCustom() {
  const value = customPrefix.value.trim();
  if (!/^https:\/\//i.test(value) || /\s/.test(value) || value.length > 300) {
    showToast(t("settings.general.github_proxy_custom_invalid"), "error");
    return;
  }
  if (pending.value) return;
  pending.value = "custom-add";
  void githubProxyAddCustom(value)
    .then(async () => {
      customPrefix.value = "";
      await refresh();
      showToast(t("settings.general.github_proxy_custom_added"), "success");
    })
    .catch((error) => showToast(errorText(error), "error"))
    .finally(() => {
      pending.value = "";
    });
}

function removeCustom(node: GithubProxyNode) {
  if (pending.value) return;
  pending.value = "custom-remove";
  void githubProxyRemoveCustom(node.prefix)
    .then(async () => {
      await refresh();
      showToast(t("settings.general.github_proxy_custom_removed"), "success");
    })
    .catch((error) => showToast(errorText(error), "error"))
    .finally(() => {
      pending.value = "";
    });
}

function capabilityLabel(kind: GithubCapability): string {
  return t(`settings.general.github_proxy_cap_${kind}`);
}

function latencyText(node: GithubProxyNode, kind: GithubCapability): string {
  if (!node.capabilities.includes(kind)) return t("settings.general.github_proxy_cap_unsupported");
  const latency = node.latencyMs[kind];
  if (typeof latency === "number") {
    return t("settings.general.github_proxy_latency_ms", { ms: latency });
  }
  if (node.available[kind] === false) {
    const error = node.errors[kind];
    return error === "timeout"
      ? t("settings.general.github_proxy_timeout")
      : t("settings.general.github_proxy_unavailable");
  }
  return t("settings.general.github_proxy_no_data");
}

onMounted(async () => {
  await refresh();
  try {
    unlisten = await listenGithubProxyProbe(onProbeEvent);
  } catch {
    // 事件桥不可用时仍可手动点「测速」后重新读取快照。
  }
});

onUnmounted(() => {
  unlisten?.();
  unlisten = null;
  stopProbeWatch();
});
</script>

<template>
  <SettingSection title-key="settings.general.github_proxy">
    <SettingRow
      label-key="settings.general.github_proxy_enabled"
      hint-key="settings.general.github_proxy_enabled_hint"
    >
      <CoSwitch
        :model-value="enabled"
        :disabled="loading || pending === 'enabled'"
        :label="t('settings.general.github_proxy_enabled')"
        @update:model-value="setEnabled"
      />
    </SettingRow>

    <div class="gp__region">
      <Globe2 :size="15" aria-hidden="true" />
      <span>
        {{
          t("settings.general.github_proxy_region_hint", {
            region: regionLabel,
            source: regionSourceLabel,
          })
        }}
      </span>
    </div>

    <div v-if="!enabled" class="gp__direct">
      {{ t("settings.general.github_proxy_direct_hint") }}
    </div>

    <div class="gp__row gp__row--mode">
      <div class="gp__text">
        <div class="gp__label">{{ t("settings.general.github_proxy_mode") }}</div>
        <div class="gp__hint">
          {{
            mode === "auto"
              ? t("settings.general.github_proxy_mode_auto_hint")
              : t("settings.general.github_proxy_mode_manual_hint")
          }}
        </div>
      </div>
      <div class="gp__segmented" role="group" :aria-label="t('settings.general.github_proxy_mode')">
        <button
          v-for="option in (['auto', 'manual'] as const)"
          :key="option"
          type="button"
          :class="['gp__segment', { 'gp__segment--active': mode === option }]"
          :aria-pressed="mode === option"
          :disabled="loading || pending === 'mode'"
          @click="setMode(option)"
        >
          {{ t(`settings.general.github_proxy_mode_${option}`) }}
        </button>
      </div>
    </div>

    <div class="gp__nodes">
      <div class="gp__nodes-head">
        <div class="gp__text">
          <div class="gp__label">{{ t("settings.general.github_proxy_nodes") }}</div>
          <div class="gp__hint">
            {{
              mode === "auto"
                ? t("settings.general.github_proxy_nodes_auto_hint")
                : t("settings.general.github_proxy_nodes_manual_hint")
            }}
          </div>
        </div>
        <div class="gp__probe">
          <CoButton
            variant="secondary"
            size="sm"
            :disabled="loading"
            @click="startProbe(true)"
          >
            <Gauge :size="14" aria-hidden="true" />
            {{ probeRunning ? t("settings.general.github_proxy_probe_cancel") : t("settings.general.github_proxy_probe") }}
          </CoButton>
        </div>
      </div>

      <div v-if="probeRunning" class="gp__progress" role="status">
        <div class="gp__progress-track">
          <div class="gp__progress-bar" :style="{ width: `${probePercent}%` }" />
        </div>
        <span class="gp__progress-text">
          {{
            t("settings.general.github_proxy_probe_progress", {
              done: snapshot?.probeDone ?? 0,
              total: snapshot?.probeTotal ?? 0,
            })
          }}
        </span>
      </div>
      <div v-else class="gp__probe-meta">{{ probedAtLabel }}</div>

      <p v-if="loading" class="gp__empty">{{ t("common.loading") }}</p>
      <div v-else class="gp__list" role="radiogroup" :aria-label="t('settings.general.github_proxy_nodes')">
        <div
          v-for="node in nodes"
          :key="node.id"
          :class="[
            'gp__node',
            {
              'gp__node--selected': snapshot?.selected === node.id,
              'gp__node--static': mode === 'auto',
            },
          ]"
        >
          <button
            type="button"
            class="gp__node-main"
            :role="mode === 'manual' ? 'radio' : undefined"
            :aria-checked="mode === 'manual' ? snapshot?.selected === node.id : undefined"
            :disabled="mode !== 'manual' || pending === 'selected'"
            @click="selectNode(node)"
          >
            <span
              v-if="mode === 'manual'"
              :class="['gp__radio', { 'gp__radio--on': snapshot?.selected === node.id }]"
              aria-hidden="true"
            >
              <Check v-if="snapshot?.selected === node.id" :size="12" />
            </span>
            <span class="gp__node-body">
              <span class="gp__node-title">
                {{ node.label }}
                <span v-if="!node.builtin" class="gp__tag">
                  {{ t("settings.general.github_proxy_custom_tag") }}
                </span>
              </span>
              <span class="gp__node-prefix">{{ node.prefix }}</span>
            </span>
            <span class="gp__caps">
              <span
                v-for="kind in CAPABILITIES"
                :key="kind"
                :class="[
                  'gp__cap',
                  {
                    'gp__cap--off': !node.capabilities.includes(kind),
                    'gp__cap--bad': node.available[kind] === false,
                  },
                ]"
              >
                <span class="gp__cap-name">{{ capabilityLabel(kind) }}</span>
                <span class="gp__cap-value">{{ latencyText(node, kind) }}</span>
              </span>
            </span>
          </button>
          <button
            v-if="!node.builtin"
            type="button"
            class="gp__remove"
            :aria-label="t('settings.general.github_proxy_custom_remove')"
            :disabled="pending === 'custom-remove'"
            @click="removeCustom(node)"
          >
            <X :size="14" />
          </button>
        </div>
      </div>
    </div>

    <div class="gp__custom">
      <div class="gp__text">
        <div class="gp__label">{{ t("settings.general.github_proxy_custom") }}</div>
        <div class="gp__hint">{{ t("settings.general.github_proxy_custom_hint") }}</div>
      </div>
      <div class="gp__custom-form">
        <CoTextField
          v-model="customPrefix"
          :placeholder="t('settings.general.github_proxy_custom_placeholder')"
          @enter="addCustom"
        />
        <CoButton
          variant="secondary"
          size="sm"
          :disabled="!customPrefix.trim() || pending === 'custom-add'"
          @click="addCustom"
        >
          <Plus :size="14" aria-hidden="true" />
          {{ t("settings.general.github_proxy_custom_add") }}
        </CoButton>
      </div>
    </div>
  </SettingSection>
</template>

<style scoped>
.gp__region {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  padding: var(--copper-space-2) 0;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  line-height: 1.5;
}

.gp__direct {
  margin-bottom: var(--copper-space-2);
  padding: var(--copper-space-2) var(--copper-space-3);
  border-radius: var(--copper-radius-control);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  box-shadow: var(--copper-shadow-subtle);
}

.gp__row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--copper-space-4);
  min-height: 52px;
  padding: var(--copper-space-2) 0;
}

.gp__text {
  min-width: 0;
  overflow-wrap: anywhere;
}

.gp__label {
  font-size: var(--copper-font-size-md);
}

.gp__hint {
  margin-top: 2px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  line-height: 1.5;
}

.gp__segmented {
  display: inline-flex;
  flex-shrink: 0;
  padding: 2px;
  gap: 2px;
  border-radius: var(--copper-radius-control);
  background: var(--copper-surface-2);
  box-shadow: var(--copper-shadow-subtle);
}

.gp__segment {
  border: 0;
  border-radius: calc(var(--copper-radius-control) - 2px);
  height: 26px;
  padding: 0 var(--copper-space-3);
  background: transparent;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  font-family: inherit;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.gp__segment:hover:not(:disabled) {
  color: var(--copper-text);
}

.gp__segment--active {
  background: var(--copper-accent);
  color: var(--copper-accent-foreground);
  box-shadow: var(--copper-shadow-subtle);
}

.gp__segment--active:hover:not(:disabled) {
  color: var(--copper-accent-foreground);
}

.gp__segment:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.gp__segment:focus-visible,
.gp__node-main:focus-visible,
.gp__remove:focus-visible {
  outline: 2px solid var(--copper-accent);
  outline-offset: 2px;
}

.gp__nodes {
  padding: var(--copper-space-3) 0 var(--copper-space-2);
}

.gp__nodes-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: var(--copper-space-3);
  margin-bottom: var(--copper-space-2);
}

.gp__probe {
  flex-shrink: 0;
}

.gp__progress {
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  margin-bottom: var(--copper-space-2);
}

.gp__progress-track {
  flex: 1;
  height: 4px;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-3);
  overflow: hidden;
}

.gp__progress-bar {
  height: 100%;
  border-radius: inherit;
  background: var(--copper-accent);
  transition: width var(--copper-duration) var(--copper-easing);
}

.gp__progress-text,
.gp__probe-meta {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  white-space: nowrap;
}

.gp__probe-meta {
  margin-bottom: var(--copper-space-2);
}

.gp__empty {
  margin: var(--copper-space-2) 0;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
}

.gp__list {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.gp__node {
  display: flex;
  align-items: stretch;
  border-radius: var(--copper-radius-control);
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.gp__node:hover {
  background: var(--copper-hover);
}

.gp__node--selected {
  background: color-mix(in srgb, var(--copper-accent) 10%, var(--copper-surface));
}

.gp__node-main {
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  flex: 1;
  min-width: 0;
  padding: var(--copper-space-2);
  border: 0;
  border-radius: inherit;
  background: transparent;
  color: inherit;
  font-family: inherit;
  text-align: left;
  cursor: pointer;
}

.gp__node--static .gp__node-main {
  cursor: default;
}

.gp__radio {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-3);
  color: var(--copper-accent-foreground);
}

.gp__radio--on {
  background: var(--copper-accent);
}

.gp__node-body {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
  flex: 1;
}

.gp__node-title {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--copper-space-2);
  font-size: var(--copper-font-size-sm);
  font-weight: 500;
}

.gp__node-prefix {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gp__tag {
  padding: 1px 6px;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-3);
  color: var(--copper-text-secondary);
  font-size: 10px;
  font-weight: 600;
  line-height: 1.5;
}

.gp__caps {
  display: flex;
  align-items: center;
  flex-shrink: 0;
  gap: var(--copper-space-1);
}

.gp__cap {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 56px;
  padding: 3px 6px;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-2);
}

.gp__cap--off {
  opacity: 0.4;
}

.gp__cap--bad {
  background: color-mix(in srgb, var(--copper-danger) 10%, var(--copper-surface-2));
}

.gp__cap-name {
  color: var(--copper-text-secondary);
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.3px;
}

.gp__cap-value {
  font-size: var(--copper-font-size-xs);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.gp__remove {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  width: 30px;
  border: 0;
  border-radius: var(--copper-radius-control);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
}

.gp__remove:hover:not(:disabled) {
  background: color-mix(in srgb, var(--copper-danger) 12%, transparent);
  color: var(--copper-danger);
}

.gp__remove:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.gp__custom {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-control);
  background: var(--copper-surface-2);
}

.gp__custom-form {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
}

.gp__custom-form :deep(.co-text-field) {
  flex: 1;
  min-width: 0;
}

@media (max-width: 720px) {
  .gp__row {
    flex-direction: column;
    align-items: stretch;
    gap: var(--copper-space-2);
  }

  .gp__segmented {
    align-self: flex-start;
  }

  .gp__node-main {
    flex-wrap: wrap;
  }

  .gp__caps {
    width: 100%;
    padding-left: 28px;
  }

  .gp__cap {
    flex: 1;
    min-width: 0;
  }

  .gp__custom-form {
    flex-direction: column;
    align-items: stretch;
  }
}
</style>
