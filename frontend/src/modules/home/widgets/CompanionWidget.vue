<script setup lang="ts">
// 小组件 · 陪伴时间。
//
// 这里刻意不写成统计卡：没有图标、进度条和按钮，只有一句完整的话。数字是唯一
// 强调元素，用等宽数字让位数变化时不抖动。
//
// 天数按「首次记录所在自然日 → 今天」的本地日期差 + 1 计算（见契约），首日不显示
// 「0 天」，而是换一句「今天，铜傀儡开始陪伴你」。
//
// 数据只在挂载时取一次，跨过午夜后由宿主页面重挂或定时器刷新：这里用一分钟一次的
// 轻量比较（只在自然日变化时重新渲染），避免整页轮询内核。

import { computed, onBeforeUnmount, onMounted, ref } from "vue";

import { useI18n } from "../../../i18n";
import { homePlaytimeCompanion } from "../../../api/home";
import { dayKeyDiff, formatCount, formatDayKey, todayKey } from "./datetime";

const { t, locale } = useI18n();

const firstSeenMs = ref<number | null>(null);
const failed = ref(false);
const today = ref(todayKey());

let disposeTimer: number | undefined;

async function load(): Promise<void> {
  try {
    const info = await homePlaytimeCompanion();
    firstSeenMs.value = info.first_seen_ms;
    failed.value = false;
  } catch {
    failed.value = true;
  }
}

onMounted(() => {
  void load();
  // 每分钟检查一次自然日是否翻页：跨午夜后「陪伴天数」要加一，但不值得轮询内核。
  disposeTimer = window.setInterval(() => {
    const current = todayKey();
    if (current !== today.value) today.value = current;
  }, 60_000);
});

onBeforeUnmount(() => {
  if (disposeTimer !== undefined) window.clearInterval(disposeTimer);
});

const localeCode = computed(() => locale.value || "zh-CN");

const firstDay = computed(() =>
  firstSeenMs.value === null ? null : dayKeyOfLocal(firstSeenMs.value),
);

/** 时间戳 → 本地自然日键（与 datetime.ts 同口径，这里只需要一个函数）。 */
function dayKeyOfLocal(ms: number): string {
  const date = new Date(ms);
  const pad = (value: number) => (value < 10 ? `0${value}` : String(value));
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

const days = computed(() => {
  if (!firstDay.value) return 0;
  return Math.max(1, dayKeyDiff(firstDay.value, today.value) + 1);
});

const isFirstDay = computed(() => days.value <= 1);

const firstSeenLabel = computed(() =>
  firstDay.value ? formatDayKey(firstDay.value, localeCode.value) : "",
);

const dayCount = computed(() => formatCount(days.value, localeCode.value));
</script>

<template>
  <div class="companion">
    <p v-if="failed" class="home-widget__state" role="status">
      {{ t("module.home.widget.companion.unavailable") }}
    </p>
    <template v-else-if="firstSeenMs !== null">
      <p v-if="isFirstDay" class="companion__line">{{ t("module.home.widget.companion.first_day") }}</p>
      <p v-else class="companion__line">{{ t("module.home.widget.companion.lead") }}</p>

      <p v-if="!isFirstDay" class="companion__count">
        <span class="companion__value">{{ dayCount }}</span>
        <span class="companion__unit">{{ t("module.home.widget.companion.unit") }}</span>
      </p>

      <p class="companion__since">
        {{ t("module.home.widget.companion.since", { date: firstSeenLabel }) }}
      </p>
    </template>
  </div>
</template>

<style scoped>
.companion {
  display: flex;
  flex-direction: column;
  gap: var(--widget-section-gap);
  min-width: 0;
  padding: 0;
}

.companion__line {
  margin: 0;
  color: var(--copper-text);
  font-size: var(--widget-title-size);
  font-weight: 600;
  line-height: 1.4;
}

.companion__count {
  display: flex;
  align-items: baseline;
  gap: var(--copper-space-2);
  margin: 0;
  line-height: 1;
}

.companion__value {
  color: var(--copper-accent-text);
  font-size: 38px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
  letter-spacing: -0.02em;
}

.companion__unit {
  color: var(--copper-accent-text);
  font-size: var(--widget-body-size);
  font-weight: 600;
}

.companion__since {
  margin: 0;
  color: var(--copper-text-disabled);
  font-size: var(--widget-meta-size);
  line-height: 1.45;
}
</style>
