<script setup lang="ts">
// 左主区放筛选与列表，右副栏放搜索、导入和详情。默认 7:3，
// 桌面管理页可选用 6:4；安卓原生模块页仍使用默认布局。
defineProps<{ expanded?: boolean }>();
</script>

<template>
  <div class="resource-layout" :class="{ 'resource-layout--expanded': expanded }">
    <section class="resource-layout__main"><slot /></section>
    <aside class="resource-layout__aside"><slot name="aside" /></aside>
  </div>
</template>

<style scoped>
.resource-layout {
  display: grid;
  grid-template-columns: minmax(0, 7fr) minmax(0, 3fr);
  gap: var(--copper-space-4);
  height: 100%;
  min-height: 0;
  padding: var(--copper-space-4);
}

.resource-layout__main,
.resource-layout__aside {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  gap: var(--copper-space-3);
}

.resource-layout__main {
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  padding: var(--copper-space-2);
}

/* 触屏收窄间距，避免 3fr 副栏在窄横屏下过挤。 */
@media (hover: none) {
  .resource-layout {
    gap: var(--copper-space-3);
    padding: var(--copper-space-3);
  }
}

/* 大窗口使用更宽的操作/详情区，保留列表与副栏各自的滚动空间。 */
@media (min-width: 601px) {
  html[data-form-factor="desktop"] .resource-layout--expanded {
    grid-template-columns: minmax(0, 6fr) minmax(0, 4fr);
    gap: clamp(14px, 1.25vw, 22px);
    padding: clamp(14px, 1.4vw, 24px);
  }

  html[data-form-factor="desktop"] .resource-layout--expanded .resource-layout__main,
  html[data-form-factor="desktop"] .resource-layout--expanded .resource-layout__aside {
    gap: var(--copper-space-4);
  }
}

@media (max-width: 600px) {
  .resource-layout {
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr) auto;
    overflow-y: auto;
  }
}
</style>
