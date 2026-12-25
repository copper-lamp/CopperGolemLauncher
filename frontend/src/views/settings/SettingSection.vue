<script setup lang="ts">
// 设置分区卡片：分组标题 + 设置行列表。

import { useI18n } from "../../i18n";

const { t } = useI18n();

withDefaults(
  defineProps<{
    titleKey?: string;
  }>(),
  { titleKey: "" },
);
</script>

<template>
  <section :data-settings-anchor="titleKey ? 'section-' + titleKey : undefined" :tabindex="titleKey ? -1 : undefined" :aria-label="titleKey ? t(titleKey) : undefined" class="setting-section">
    <h2 v-if="titleKey" class="setting-section__title">{{ t(titleKey) }}</h2>
    <div class="setting-section__card co-material-card">
      <slot />
    </div>
  </section>
</template>

<style scoped>
.setting-section {
  margin-bottom: var(--copper-space-5);
}

.setting-section__title {
  font-family: var(--copper-font-display);
  font-size: var(--copper-type-section-title);
  font-weight: var(--copper-weight-semibold);
  line-height: var(--copper-leading-tight);
  color: var(--copper-text);
  margin-bottom: var(--copper-space-2);
  overflow-wrap: anywhere;
}

.setting-section__card {
  padding: var(--copper-space-1) var(--copper-space-4);
}
</style>
