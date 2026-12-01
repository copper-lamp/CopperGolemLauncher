<script setup lang="ts">
// 实例页的「整合包」区块。
//
// 只做三件事：把实例的整合包状态说清楚、检查更新、按既定语义升级。
// 升级不重建实例，只替换加载器与新包声明的资源；不再声明的旧资源会移入
// 实例内的禁用目录并在下方列出，用户可以自己删。

import { computed, onMounted, ref, watch } from "vue";
import { listen } from "@tauri-apps/api/event";

import CoButton from "../../components/ui/CoButton.vue";
import { useI18n } from "../../i18n";
import {
  bepackCheckUpdate,
  bepackInstance,
  bepackUpgrade,
  type InstancePackSummary,
  type PackInstallProgress,
  type PackInstallReport,
  type PackUpdateInfo,
} from "../content-download/api";

const props = defineProps<{ instance: string }>();
const emit = defineEmits<{ loaded: [value: InstancePackSummary | null] }>();

const { t } = useI18n();
const KB = "module.content-download";

const summary = ref<InstancePackSummary | null>(null);
const update = ref<PackUpdateInfo | null>(null);
const checking = ref(false);
const checkingError = ref<string | null>(null);
const upgrading = ref(false);
const progress = ref<PackInstallProgress | null>(null);
const report = ref<PackInstallReport | null>(null);
const upgradeError = ref<string | null>(null);

let unlisten: (() => void) | null = null;

const stageLabel = (stage: string) => {
  const key = `${KB}.pack.stage.${stage}`;
  const label = t(key);
  return label === key ? stage : label;
};

async function load() {
  report.value = null;
  upgradeError.value = null;
  update.value = null;
  try {
    summary.value = await bepackInstance(props.instance);
  } catch {
    summary.value = null;
  }
  emit("loaded", summary.value);
}

async function check() {
  if (checking.value) return;
  checking.value = true;
  checkingError.value = null;
  try {
    update.value = await bepackCheckUpdate(props.instance);
  } catch (error) {
    checkingError.value = String(error).replace(/^Error:\s*/, "");
  } finally {
    checking.value = false;
  }
}

async function subscribe() {
  unlisten?.();
  unlisten = await listen<PackInstallProgress>("bepack.install-progress", (event) => {
    if (event.payload.instance !== props.instance) return;
    progress.value = event.payload;
  });
}

async function runUpgrade() {
  if (upgrading.value) return;
  upgrading.value = true;
  upgradeError.value = null;
  report.value = null;
  progress.value = null;
  await subscribe();
  try {
    report.value = await bepackUpgrade(props.instance, update.value?.latestVersion ?? undefined);
    await load();
    await check();
  } catch (error) {
    upgradeError.value = String(error).replace(/^Error:\s*/, "");
  } finally {
    unlisten?.();
    unlisten = null;
    upgrading.value = false;
  }
}

const okCount = computed(() => summary.value?.resources.length ?? 0);

onMounted(async () => {
  await load();
  if (summary.value) void check();
});

watch(
  () => props.instance,
  async () => {
    await load();
    if (summary.value) void check();
  },
);
</script>

<template>
  <div v-if="summary" class="pack">
    <header class="pack__head">
      <span class="pack__title">{{ t(`${KB}.pack.panelTitle`) }}</span>
      <span class="pack__version">v{{ summary.version }}</span>
    </header>

    <dl class="pack__grid">
      <div><dt>{{ t(`${KB}.packGameVersion`) }}</dt><dd>{{ summary.gameVersion }}</dd></div>
      <div><dt>{{ t(`${KB}.packLoader`) }}</dt><dd>{{ summary.loader || t(`${KB}.packNoLoader`) }}</dd></div>
      <div><dt>{{ t(`${KB}.pack.resourcesOk`) }}</dt><dd>{{ okCount }}</dd></div>
    </dl>

    <div class="pack__row">
      <CoButton variant="ghost" :disabled="checking || upgrading" @click="check">
        {{ checking ? t(`${KB}.pack.checkingUpdate`) : t(`${KB}.pack.checkUpdate`) }}
      </CoButton>
      <span v-if="checkingError" class="pack__hint pack__hint--bad">{{ t(`${KB}.pack.checkFailed`) }}</span>
      <template v-else-if="update">
        <span v-if="update.requiresReinstall" class="pack__hint pack__hint--bad">{{ t(`${KB}.pack.needReinstall`) }}</span>
        <span v-else-if="update.available" class="pack__hint">{{ t(`${KB}.pack.hasUpdate`, { version: update.latestVersion ?? "" }) }}</span>
        <span v-else class="pack__hint">{{ t(`${KB}.pack.upToDate`) }}</span>
      </template>
      <CoButton
        v-if="update?.available"
        variant="primary"
        :disabled="upgrading"
        @click="runUpgrade"
      >
        {{ upgrading ? t(`${KB}.pack.upgrading`) : t(`${KB}.pack.upgrade`) }}
      </CoButton>
    </div>

    <div v-if="upgrading" class="pack__progress">
      <span>{{ progress ? stageLabel(progress.stage) : t(`${KB}.pack.stage.prepare`) }}</span>
      <div class="pack__bar"><span :style="{ width: `${progress?.percent ?? 4}%` }" /></div>
    </div>

    <p v-if="upgradeError" class="pack__hint pack__hint--bad">{{ t(`${KB}.pack.resultFail`) }}：{{ upgradeError }}</p>
    <p v-else-if="report" class="pack__hint" :class="report.failed.length ? 'pack__hint--warn' : 'pack__hint--ok'">
      {{ report.failed.length ? t(`${KB}.pack.resultPartial`, { count: report.failed.length }) : t(`${KB}.pack.resultOk`) }}
    </p>

    <ul v-if="report?.failed.length" class="pack__list">
      <li v-for="item in report.failed" :key="item.field"><code>{{ item.field }}</code><span>{{ item.reason }}</span></li>
    </ul>

    <div v-if="summary.failed.length" class="pack__block">
      <span class="pack__label">{{ t(`${KB}.pack.failedTitle`) }}</span>
      <ul class="pack__list">
        <li v-for="item in summary.failed" :key="item.field"><code>{{ item.field }}</code><span>{{ item.reason }}</span></li>
      </ul>
    </div>

    <div v-if="summary.disabled.length" class="pack__block">
      <span class="pack__label">{{ t(`${KB}.pack.disabledTitle`) }}</span>
      <ul class="pack__list">
        <li v-for="item in summary.disabled" :key="item.path"><code>{{ item.path }}</code><span>{{ item.reason }}</span></li>
      </ul>
      <p class="pack__hint">{{ t(`${KB}.pack.disabledNote`) }}</p>
    </div>

    <p class="pack__hint">{{ t(`${KB}.pack.readonlyNote`) }}</p>
  </div>
</template>

<style scoped>
.pack {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
}

.pack__head { display: flex; align-items: baseline; justify-content: space-between; }
.pack__title { font-weight: 600; }
.pack__version { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }

.pack__grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(120px, 1fr)); gap: var(--copper-space-2); margin: 0; }
.pack__grid dt { margin: 0 0 2px; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.pack__grid dd { margin: 0; font-size: var(--copper-font-size-sm); }

.pack__row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--copper-space-2); }
.pack__hint { margin: 0; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.pack__hint--ok { color: var(--copper-success, #0f7959); }
.pack__hint--warn { color: var(--copper-warning, #896a0b); }
.pack__hint--bad { color: var(--copper-danger, #bd172e); }

.pack__progress { display: flex; flex-direction: column; gap: 6px; font-size: var(--copper-font-size-xs); }
.pack__bar { height: 6px; border-radius: var(--copper-radius-full); background: var(--copper-surface); overflow: hidden; }
.pack__bar span { display: block; height: 100%; background: var(--copper-accent); transition: width 240ms ease; }

.pack__block { display: flex; flex-direction: column; gap: 4px; }
.pack__label { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.pack__list { max-height: 140px; overflow: auto; margin: 0; padding: 0 0 0 16px; font-size: var(--copper-font-size-xs); color: var(--copper-text-secondary); }
.pack__list li { display: flex; gap: 6px; }
</style>
