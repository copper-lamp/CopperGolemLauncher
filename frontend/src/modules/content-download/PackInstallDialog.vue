<script setup lang="ts">
// 整合包安装弹窗：命名 → 执行 → 结果。
//
// 三条原则（对应需求 Q28/Q29）：
// 1. 实例名判定只有一个来源——后端的 `game_download_instance_check`，前端不写第二套规则；
// 2. 资源失败不算安装失败：实例已创建就照常展示成功，失败项单独列出并可重试；
// 3. 任何阶段都要有"现在在做什么"和"下一步能做什么"，不出现无反馈的等待。

import { computed, onUnmounted, ref, watch } from "vue";
import { listen } from "@tauri-apps/api/event";
import { LoaderCircle, X } from "@lucide/vue";

import CoButton from "../../components/ui/CoButton.vue";
import CoTextField from "../../components/ui/CoTextField.vue";
import { useI18n } from "../../i18n";
import { gameInstanceCheck } from "../game-download/api";
import {
  packInstall,
  type ContentDetail,
  type PackInstallProgress,
  type PackInstallReport,
  type PackVersion,
} from "./api";

const props = defineProps<{
  open: boolean;
  detail: ContentDetail | null;
  version: PackVersion | null;
}>();

const emit = defineEmits<{ "update:open": [value: boolean] }>();

const { t } = useI18n();
const KB = "module.content-download";

type Phase = "form" | "running" | "done" | "failed";
const phase = ref<Phase>("form");
const name = ref("");
const available = ref<boolean | null>(null);
const reason = ref<string | null>(null);
const checking = ref(false);
const progress = ref<PackInstallProgress | null>(null);
const report = ref<PackInstallReport | null>(null);
const errorText = ref<string | null>(null);

let checkToken = 0;
let debounce = 0;
let unlisten: (() => void) | null = null;

const pack = computed(() => props.detail?.pack ?? null);
const canSubmit = computed(
  () => phase.value === "form" && available.value === true && name.value.trim().length > 0 && !checking.value,
);

/** 与服务端一致的粗规整：只用于生成默认名，最终名以后端返回为准。 */
function roughName(raw: string): string {
  const mapped = raw.trim().replace(/[^A-Za-z0-9._-]+/g, "_").replace(/_+/g, "_").replace(/^[._-]+|[._-]+$/g, "");
  return mapped.slice(0, 96) || "pack";
}

async function runCheck(raw: string) {
  const token = ++checkToken;
  if (!raw.trim()) {
    available.value = false;
    reason.value = "empty";
    return;
  }
  checking.value = true;
  try {
    const result = await gameInstanceCheck(raw);
    if (token !== checkToken) return;
    available.value = result.available;
    reason.value = result.reason;
    if (result.name !== raw && result.available) name.value = result.name;
  } catch {
    if (token === checkToken) {
      available.value = null;
      reason.value = "unknown";
    }
  } finally {
    if (token === checkToken) checking.value = false;
  }
}

function onInput(value: string) {
  name.value = value;
  available.value = null;
  reason.value = null;
  window.clearTimeout(debounce);
  debounce = window.setTimeout(() => void runCheck(value), 220);
}

/** 打开时生成默认名并校验；重名则依次尝试 `-2`、`-3`。 */
async function prepare() {
  phase.value = "form";
  progress.value = null;
  report.value = null;
  errorText.value = null;
  available.value = null;
  reason.value = null;
  const base = roughName(pack.value ? (props.detail?.item.name ?? "") : "");
  let candidate = base;
  for (let suffix = 2; suffix <= 20; suffix += 1) {
    const result = await gameInstanceCheck(candidate).catch(() => null);
    if (!result) {
      available.value = null;
      reason.value = "unknown";
      name.value = candidate;
      return;
    }
    if (result.available) {
      name.value = result.name;
      available.value = true;
      reason.value = null;
      return;
    }
    candidate = `${base.slice(0, 92)}-${suffix}`;
  }
  name.value = base;
  available.value = false;
  reason.value = "taken";
}

async function subscribe() {
  unlisten?.();
  unlisten = await listen<PackInstallProgress>("bepack.install-progress", (event) => {
    if (!props.version) return;
    if (event.payload.instance !== name.value) return;
    progress.value = event.payload;
  });
}

async function start() {
  if (!canSubmit.value || !props.version || !pack.value) return;
  phase.value = "running";
  errorText.value = null;
  await subscribe();
  try {
    report.value = await packInstall({
      packId: packId(),
      version: props.version.version,
      instance: name.value,
    });
    phase.value = "done";
  } catch (error) {
    errorText.value = String(error).replace(/^Error:\s*/, "");
    phase.value = "failed";
  } finally {
    unlisten?.();
    unlisten = null;
  }
}

/** 目录 id 从跨源 id 里取：`bedrockmod:<pack_id>`。 */
function packId(): string {
  const id = props.detail?.item.id ?? "";
  return id.startsWith("bedrockmod:") ? id.slice("bedrockmod:".length) : id;
}

function close() {
  if (phase.value === "running") return;
  emit("update:open", false);
}

function retryFailed() {
  // 失败项重试属于下一步（需要实例级状态），当前先回到命名步骤让用户重装同名实例。
  phase.value = "form";
  report.value = null;
  void prepare();
}

watch(
  () => props.open,
  (open) => {
    if (open) void prepare();
    else {
      unlisten?.();
      unlisten = null;
    }
  },
  { immediate: true },
);

onUnmounted(() => {
  window.clearTimeout(debounce);
  unlisten?.();
  unlisten = null;
});

const stageLabel = (stage: string) => {
  const key = `${KB}.pack.stage.${stage}`;
  const label = t(key);
  return label === key ? stage : label;
};
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="pi-mask" @click.self="close">
      <section class="pi-card" role="dialog" aria-modal="true" :aria-label="t(`${KB}.pack.installTitle`)">
        <header class="pi-head">
          <h2 class="pi-title">{{ t(`${KB}.pack.installTitle`) }}</h2>
          <button v-if="phase !== 'running'" class="pi-close" type="button" :aria-label="t(`${KB}.pack.close`)" @click="close">
            <X :size="18" />
          </button>
        </header>

        <div v-if="version" class="pi-summary">
          <span>Minecraft {{ version.gameVersion }}</span>
          <span v-if="version.loader">{{ version.loader }}</span>
          <span>{{ version.target }}</span>
        </div>

        <template v-if="phase === 'form'">
          <label class="pi-field">
            <span class="pi-label">{{ t(`${KB}.pack.instanceName`) }}</span>
            <CoTextField
              :model-value="name"
              :placeholder="t(`${KB}.pack.instanceNamePlaceholder`)"
              @update:model-value="onInput"
            />
          </label>
          <p class="pi-hint" :class="{ 'pi-hint--bad': available === false, 'pi-hint--ok': available === true }">
            <LoaderCircle v-if="checking" :size="14" class="pi-spin" />
            <template v-if="checking">{{ t(`${KB}.pack.checking`) }}</template>
            <template v-else-if="available === true">{{ t(`${KB}.pack.nameOk`) }}</template>
            <template v-else-if="available === false">{{ t(`${KB}.pack.nameBad`) }}</template>
            <template v-else>{{ t(`${KB}.pack.nameUnknown`) }}</template>
          </p>
          <p class="pi-note">{{ t(`${KB}.pack.installNote`) }}</p>
        </template>

        <template v-else-if="phase === 'running'">
          <p class="pi-stage">{{ progress ? stageLabel(progress.stage) : t(`${KB}.pack.stage.prepare`) }}</p>
          <div class="pi-bar"><span :style="{ width: `${progress?.percent ?? 4}%` }" /></div>
          <p v-if="progress && progress.total" class="pi-count">{{ progress.done }} / {{ progress.total }}</p>
          <p class="pi-note">{{ t(`${KB}.pack.runningNote`) }}</p>
        </template>

        <template v-else-if="phase === 'done'">
          <p class="pi-result" :class="report?.failed.length ? 'pi-result--warn' : 'pi-result--ok'">
            {{ report?.failed.length
              ? t(`${KB}.pack.resultPartial`, { count: report.failed.length })
              : t(`${KB}.pack.resultOk`) }}
          </p>
          <ul v-if="report?.failed.length" class="pi-failed">
            <li v-for="item in report.failed" :key="item.field">
              <code>{{ item.field }}</code><span>{{ item.reason }}</span>
            </li>
          </ul>
        </template>

        <template v-else>
          <p class="pi-result pi-result--bad">{{ t(`${KB}.pack.resultFail`) }}</p>
          <p class="pi-note">{{ errorText }}</p>
        </template>

        <footer class="pi-actions">
          <template v-if="phase === 'form'">
            <CoButton variant="ghost" @click="close">{{ t(`${KB}.pack.cancel`) }}</CoButton>
            <CoButton variant="primary" :disabled="!canSubmit" @click="start">{{ t(`${KB}.pack.start`) }}</CoButton>
          </template>
          <template v-else-if="phase === 'running'">
            <span class="pi-note">{{ t(`${KB}.pack.keepOpen`) }}</span>
          </template>
          <template v-else-if="phase === 'done'">
            <CoButton variant="ghost" @click="close">{{ t(`${KB}.pack.close`) }}</CoButton>
            <CoButton v-if="report?.failed.length" variant="primary" @click="retryFailed">
              {{ t(`${KB}.pack.retry`) }}
            </CoButton>
          </template>
          <template v-else>
            <CoButton variant="ghost" @click="close">{{ t(`${KB}.pack.close`) }}</CoButton>
            <CoButton variant="primary" @click="start">{{ t(`${KB}.pack.retry`) }}</CoButton>
          </template>
        </footer>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.pi-mask {
  position: fixed;
  inset: 0;
  z-index: 60;
  display: grid;
  place-items: center;
  padding: var(--copper-space-4);
  background: color-mix(in srgb, #000 55%, transparent);
}

.pi-card {
  width: min(520px, 100%);
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-lg);
  background: var(--copper-surface);
  box-shadow: var(--copper-shadow-lg, 0 24px 60px rgba(0, 0, 0, 0.45));
}

.pi-head { display: flex; align-items: center; justify-content: space-between; }
.pi-title { margin: 0; font-size: var(--copper-font-size-lg); }

.pi-close {
  display: grid;
  place-items: center;
  width: 28px;
  height: 28px;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  cursor: pointer;
}

.pi-summary { display: flex; flex-wrap: wrap; gap: var(--copper-space-2); color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.pi-field { display: flex; flex-direction: column; gap: 6px; }
.pi-label { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }

.pi-hint { display: flex; align-items: center; gap: 6px; margin: 0; font-size: var(--copper-font-size-xs); color: var(--copper-text-secondary); }
.pi-hint--ok { color: var(--copper-success, #0f7959); }
.pi-hint--bad { color: var(--copper-danger, #bd172e); }
.pi-note { margin: 0; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }

.pi-stage { margin: 0; font-weight: 600; }
.pi-bar { height: 6px; border-radius: var(--copper-radius-full); background: var(--copper-surface-2); overflow: hidden; }
.pi-bar span { display: block; height: 100%; background: var(--copper-accent); transition: width 240ms ease; }
.pi-count { margin: 0; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }

.pi-result { margin: 0; font-weight: 600; }
.pi-result--ok { color: var(--copper-success, #0f7959); }
.pi-result--warn { color: var(--copper-warning, #896a0b); }
.pi-result--bad { color: var(--copper-danger, #bd172e); }

.pi-failed { max-height: 160px; overflow: auto; margin: 0; padding: 0 0 0 16px; font-size: var(--copper-font-size-xs); color: var(--copper-text-secondary); }
.pi-failed li { display: flex; gap: 6px; }
.pi-failed code { color: var(--copper-text); }

.pi-actions { display: flex; align-items: center; justify-content: flex-end; gap: var(--copper-space-2); }
.pi-spin { animation: pi-spin 900ms linear infinite; }
@keyframes pi-spin { to { transform: rotate(360deg); } }
</style>
