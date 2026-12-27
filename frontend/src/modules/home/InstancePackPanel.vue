<script setup lang="ts">
// 实例页的「整合包」区块。
//
// 只做三件事：把实例的整合包状态说清楚、检查更新、按既定语义升级。
// 升级不重建实例，只替换加载器与新包声明的资源；不再声明的旧资源会移入
// 实例内的禁用目录并在下方列出，用户可以自己删。

import { computed, onMounted, ref, watch } from "vue";
import CoButton from "../../components/ui/CoButton.vue";
import { useI18n } from "../../i18n";
import {
  bepackCheckUpdate,
  bepackInstance,
  packRetryContent,
  type InstancePackSummary,
  type PackInstallReport,
  type PackUpdateInfo,
} from "../content-download/api";
import { packSubmit } from "../../api/download";

const props = defineProps<{ instance: string }>();
const emit = defineEmits<{ loaded: [value: InstancePackSummary | null] }>();

const { t } = useI18n();
const KB = "module.content-download";

const summary = ref<InstancePackSummary | null>(null);
const update = ref<PackUpdateInfo | null>(null);
const checking = ref(false);
const checkingError = ref<string | null>(null);
const upgrading = ref(false);
const report = ref<PackInstallReport | null>(null);
const upgradeError = ref<string | null>(null);
/** 内容补装：游戏已装好、整合包内容没装完时重跑内容阶段。 */
const contentBusy = ref(false);
const contentError = ref<string | null>(null);

/** 内容未完成（中断或崩溃留下的 installing 状态）。 */
const contentPending = computed(() => summary.value !== null && summary.value.contentState !== "installed");
/** 本地导入的整合包没有目录来源，不提供更新检查。 */
const canRetryContent = computed(() => contentPending.value || Boolean(summary.value?.failed.length));
const canUpdate = computed(() => Boolean(summary.value?.packId));

async function load() {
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

/** 升级也走安装任务：确认后进下载中心，不在面板里等。 */
async function runUpgrade() {
  if (upgrading.value || !summary.value) return;
  upgrading.value = true;
  upgradeError.value = null;
  try {
    await packSubmit({
      kind: "pack_update",
      packId: summary.value.packId,
      version: update.value?.latestVersion ?? "",
      instance: props.instance,
      title: props.instance,
    });
    upgrading.value = false;
    update.value = null;
  } catch (error) {
    upgradeError.value = String(error).replace(/^Error:\s*/, "");
    upgrading.value = false;
  }
}

const okCount = computed(() => summary.value?.resources.length ?? 0);

/** 重跑内容阶段：游戏与加载器不重装，只补整合包声明的资源。 */
async function runContentRetry() {
  if (contentBusy.value) return;
  contentBusy.value = true;
  contentError.value = null;
  report.value = null;
  try {
    report.value = await packRetryContent(props.instance);
    await load();
  } catch (error) {
    contentError.value = String(error).replace(/^Error:\s*/, "");
  } finally {
    contentBusy.value = false;
  }
}

onMounted(async () => {
  await load();
  if (summary.value) void check();
});

watch(
  () => props.instance,
  async () => {
    report.value = null;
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

    <div v-if="canRetryContent" class="pack__block pack__block--pending">
      <span v-if="contentPending" class="pack__label">{{ t(`${KB}.pack.contentPendingTitle`) }}</span>
      <p v-if="contentPending" class="pack__hint">{{ t(`${KB}.pack.contentPendingNote`) }}</p>
      <CoButton variant="primary" :disabled="contentBusy" @click="runContentRetry">
        {{ contentBusy ? t(`${KB}.pack.contentRetrying`) : t(`${KB}.pack.contentRetry`) }}
      </CoButton>
      <p v-if="contentError" class="pack__hint pack__hint--bad">{{ contentError }}</p>
    </div>

    <div v-if="canUpdate" class="pack__row">
      <CoButton variant="ghost" :disabled="checking || upgrading || contentBusy" @click="check">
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

    <p v-if="upgradeError" class="pack__hint pack__hint--bad">{{ t(`${KB}.pack.resultFail`) }}：{{ upgradeError }}</p>
    <p v-else-if="report" class="pack__hint" :class="report.failed.length ? 'pack__hint--warn' : 'pack__hint--ok'">
      {{ report.failed.length ? t(`${KB}.pack.resultPartial`, { count: report.failed.length }) : t(`${KB}.pack.resultOk`) }}
    </p>

    <ul v-if="report?.failed.length" class="pack__list">
      <li v-for="(item, index) in report.failed" :key="index"><code>{{ item.field }}</code><span>{{ item.reason }}</span></li>
    </ul>

    <div v-if="summary.failed.length" class="pack__block">
      <span class="pack__label">{{ t(`${KB}.pack.failedTitle`) }}</span>
      <ul class="pack__list">
        <li v-for="(item, index) in summary.failed" :key="index"><code>{{ item.field }}</code><span>{{ item.reason }}</span></li>
      </ul>
    </div>

    <div v-if="summary.warnings?.length" class="pack__block">
      <span class="pack__label">{{ t(`${KB}.pack.warningsTitle`) }}</span>
      <p class="pack__hint">{{ t(`${KB}.pack.warningsNote`) }}</p>
      <ul class="pack__list">
        <li v-for="(item, index) in summary.warnings" :key="index"><code>{{ item.field }}</code><span>{{ item.reason }}</span></li>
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
  background: var(--copper-material-inset, var(--copper-surface-2));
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
