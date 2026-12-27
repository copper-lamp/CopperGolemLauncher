<script setup lang="ts">
// 安装实例卡片：APK 导入唯一的进度面。
//
// 需求（2026-11-29 用户确认）：卡片挂在**游戏下载页**，单任务、实时进度、可取消、
// 成功与失败都有明确反馈、切页不丢。状态全部在模块级 store（apkImportStore.ts），
// 本组件只读渲染，不在本地保存任何进度或阶段。
//
// 命名阶段不在这里放输入框：用户要求改回弹窗，由 GameDownloadPage 负责；卡片只显示
// 「等待确认实例名」并把进度停在 62%。

import { computed } from "vue";
import { AlertTriangle, CheckCircle2, PackageCheck, RotateCw, X } from "@lucide/vue";

import { useI18n } from "../../i18n";
import {
  apkImportTask,
  cancelApkImport,
  dismissApkImport,
  retryApkImport,
} from "./apkImportStore";

const { t } = useI18n();
const MB_KEY = "module.game-download";

const task = apkImportTask;

/** 图标语义：失败 / 完成 / 进行中。 */
const icon = computed(() => {
  const phase = task.value?.phase;
  if (phase === "failed") return AlertTriangle;
  if (phase === "done") return CheckCircle2;
  return PackageCheck;
});

const iconClass = computed(() => {
  const phase = task.value?.phase;
  if (phase === "failed") return "is-failed";
  if (phase === "done") return "is-done";
  return "is-running";
});

/** 标题：有实例名用实例名，命名前先显示文件名。 */
const title = computed(() => {
  const current = task.value;
  if (!current) return "";
  // 没有实例名/文件名时留空：标题行已经显示 card_title，避免同一句话出现两次。
  return current.instanceName || current.fileName || "";
});

/** 副行：文件名 · 版本 · 字节进度，有哪个显示哪个。 */
const meta = computed(() => {
  const current = task.value;
  if (!current) return "";
  return [current.fileName, current.versionName, current.meta]
    .filter((part): part is string => Boolean(part))
    .join(" · ");
});

/** 进度条宽度：不确定进度（null）时不设宽度，交给脉冲样式表达。 */
const barStyle = computed(() => {
  const current = task.value;
  if (!current || current.progress === null) return undefined;
  return { width: `${Math.round(current.progress * 100)}%` };
});

const percent = computed(() => {
  const current = task.value;
  if (!current || current.progress === null) return "";
  return `${Math.round(current.progress * 100)}%`;
});
</script>

<template>
  <section v-if="task" class="apk-import" aria-live="polite">
    <h2 class="apk-import__title">{{ t(`${MB_KEY}.import.card_title`) }}</h2>
    <div class="apk-import__card" :class="iconClass">
      <component :is="icon" :size="18" class="apk-import__icon" />
      <div class="apk-import__body">
        <div class="apk-import__row">
          <span v-if="title" class="apk-import__name" :title="meta || undefined">{{ title }}</span>
          <span class="apk-import__status">{{ task.status }}</span>
        </div>
        <div class="apk-import__track">
          <div
            class="apk-import__bar"
            :class="{ 'apk-import__bar--pulse': task.progress === null }"
            :style="barStyle"
          />
        </div>
        <div class="apk-import__row apk-import__row--meta">
          <span class="apk-import__meta" :title="meta || undefined">{{ meta }}</span>
          <span class="apk-import__percent">{{ percent }}</span>
        </div>
        <p v-if="task.error" class="apk-import__error" role="alert">{{ task.error }}</p>
      </div>
      <div class="apk-import__actions">
        <button
          v-if="task.phase === 'failed'"
          class="apk-import__action"
          type="button"
          :title="t(`${MB_KEY}.import.card_retry`)"
          @click="retryApkImport()"
        >
          <RotateCw :size="15" />
        </button>
        <button
          v-if="task.phase === 'failed'"
          class="apk-import__action"
          type="button"
          :title="t(`${MB_KEY}.import.card_dismiss`)"
          @click="dismissApkImport()"
        >
          <X :size="15" />
        </button>
        <button
          v-else-if="task.phase !== 'done'"
          class="apk-import__action"
          type="button"
          :title="t(`${MB_KEY}.import.card_cancel`)"
          :disabled="task.cancelling"
          @click="cancelApkImport()"
        >
          <X :size="15" />
        </button>
      </div>
    </div>
  </section>
</template>

<style scoped>
/* 卡片沿用游戏下载页的大卡片语言：微色阶 + 阴影，不描边。 */
.apk-import {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
}

.apk-import__title {
  margin: 0;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
}

.apk-import__card {
  display: flex;
  align-items: flex-start;
  gap: var(--copper-space-3);
  padding: var(--copper-space-3) var(--copper-space-4);
  border: none;
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  box-shadow: var(--copper-shadow-card);
}

.apk-import__icon {
  flex: none;
  margin-top: 2px;
  color: var(--copper-accent-text);
}

.apk-import__card.is-failed .apk-import__icon {
  color: var(--copper-danger);
}

.apk-import__card.is-done .apk-import__icon {
  color: var(--copper-success);
}

.apk-import__body {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
}

.apk-import__row {
  display: flex;
  align-items: baseline;
  gap: var(--copper-space-3);
}

.apk-import__name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.apk-import__status {
  flex: none;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.apk-import__track {
  height: 6px;
  overflow: hidden;
  border-radius: 999px;
  background: var(--copper-surface-2);
}

.apk-import__bar {
  height: 100%;
  border-radius: inherit;
  background: var(--copper-accent);
  transition: width var(--copper-duration-base) var(--copper-easing);
}

.apk-import__card.is-failed .apk-import__bar {
  background: var(--copper-danger);
}

/* 系统给不出文件大小时（bytesTotal=0）不编造百分比，用脉冲条表示「在动」。 */
.apk-import__bar--pulse {
  width: 100%;
  animation: apk-import-pulse 1.4s ease-in-out infinite;
}

@keyframes apk-import-pulse {
  0%,
  100% {
    opacity: 0.25;
  }

  50% {
    opacity: 0.6;
  }
}

.apk-import__row--meta {
  align-items: center;
}

.apk-import__meta {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.apk-import__percent {
  flex: none;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  font-variant-numeric: tabular-nums;
}

.apk-import__error {
  margin: 0;
  color: var(--copper-danger);
  font-size: var(--copper-font-size-xs);
  overflow-wrap: anywhere;
}

.apk-import__actions {
  flex: none;
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
}

.apk-import__action {
  display: grid;
  place-items: center;
  width: 28px;
  height: 28px;
  border: 0;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing), color var(--copper-duration-fast) var(--copper-easing);
}

.apk-import__action:hover:not(:disabled) {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.apk-import__action:disabled {
  opacity: 0.45;
  cursor: default;
}
</style>
