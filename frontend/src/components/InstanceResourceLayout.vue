<script setup lang="ts">
// 资源管理三页共用的左右骨架：左 7fr 资源条目、右 3fr 详情 / 操作。
//
// 只负责版面，不感知业务：主区放筛选与列表，副栏放搜索、导入按钮和详情面板。
// 横屏（包括安卓）保持 7:3；只有宽度小于 600px 时才退化为上下布局作为防御。
</script>

<template>
  <div class="resource-layout">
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

/* 触屏收窄间距，避免 3fr 副栏在窄横屏下过挤。 */
@media (hover: none) {
  .resource-layout {
    gap: var(--copper-space-3);
    padding: var(--copper-space-3);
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
