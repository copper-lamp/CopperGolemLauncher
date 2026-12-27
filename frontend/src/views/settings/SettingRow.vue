<script setup lang="ts">
// 设置行：标签 + 可选提示 + 右侧控件插槽。

import { useI18n } from "../../i18n";

const { t } = useI18n();

withDefaults(
  defineProps<{
    labelKey: string;
    hintKey?: string;
    wide?: boolean;
  }>(),
  { hintKey: "" },
);
</script>

<template>
  <div :data-settings-anchor="'row-' + labelKey" tabindex="-1" :aria-label="t(labelKey)" class="setting-row" :class="{ 'setting-row--wide': wide }">
    <div class="setting-row__text">
      <div class="setting-row__label">{{ t(labelKey) }}</div>
      <div v-if="hintKey || $slots.hint" class="setting-row__hint"><slot name="hint">{{ t(hintKey) }}</slot></div>
    </div>
    <div class="setting-row__control">
      <slot />
    </div>
  </div>
</template>

<style scoped>
.setting-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--copper-space-4);
  min-height: 52px;
  padding: var(--copper-space-2) 0;
}

.setting-row__text {
  min-width: 0;
  overflow-wrap: anywhere;
}

.setting-row__label {
  font-size: var(--copper-font-size-md);
}

.setting-row__hint {
  margin-top: 2px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.setting-row__control {
  flex: 0 1 auto;
  min-width: 0;
  max-width: 100%;
}

.setting-row__control :deep(.co-select) {
  max-width: 100%;
}

.settings-body--stack-controls .setting-row--wide {
  flex-direction: column;
  align-items: stretch;
  gap: var(--copper-space-2);
}

.settings-body--narrow .setting-row:not(.setting-row--wide) {
  flex-wrap: wrap;
  gap: var(--copper-space-2);
}
</style>
