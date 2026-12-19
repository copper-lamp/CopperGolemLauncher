<script setup lang="ts">
import { ref, watch, watchEffect } from "vue";
import CoPage from "../../components/layout/CoPage.vue";

const props = defineProps<{
  desktop: boolean;
  contentLabel: string;
  resetKey: string;
}>();

const contentScroll = ref<HTMLElement | null>(null);
const body = ref<HTMLElement | null>(null);

watch(() => props.resetKey, () => {
  if (contentScroll.value) contentScroll.value.scrollTop = 0;
});

const bodyWidth = ref(Infinity);
// Android WebView 95 cannot evaluate CSS container queries. Measure the actual
// space available to controls rather than the viewport or the outer page.
watchEffect((onCleanup) => {
  const element = body.value;
  if (!element) return;
  bodyWidth.value = element.clientWidth;
  const observer = new ResizeObserver(([entry]) => {
    if (entry) bodyWidth.value = entry.contentRect.width;
  });
  observer.observe(element);
  onCleanup(() => observer.disconnect());
});
</script>

<template>
  <!-- Desktop keeps the rail at the page inset; only the right pane is centered. -->
  <CoPage :scroll="false" :width="desktop ? 'full' : 'default'">
    <div class="settings-layout">
      <slot name="navigation" />
      <div ref="contentScroll" class="settings__content-scroll" tabindex="0" role="region" :aria-label="contentLabel">
        <div
          ref="body"
          class="settings__body"
          :class="{
            'settings-body--stack-controls': bodyWidth <= 720,
            'settings-body--compact': bodyWidth <= 640,
            'settings-body--narrow': bodyWidth <= 360,
          }"
        >
          <slot />
        </div>
      </div>
    </div>
  </CoPage>
</template>

<style scoped>
.settings-layout {
  display: grid;
  grid-template-columns: clamp(min(104px, 36%), 25%, var(--copper-subnav-w)) minmax(0, 1fr);
  grid-template-rows: minmax(0, 1fr);
  gap: clamp(var(--copper-space-2), 3%, var(--copper-split-gap));
  flex: 1;
  min-height: 0;
  min-width: 0;
}

.settings__content-scroll {
  grid-area: 1 / 2;
  min-height: 0;
  min-width: 0;
  overflow: auto;
  overscroll-behavior: contain;
  /* Leave room for keyboard focus rings and surface shadows. */
  padding: 2px;
}

.settings__body {
  min-width: 0;
  width: 100%;
  max-width: 840px;
  margin-inline: auto;
}

.settings__body > :deep(*) {
  width: 100%;
  min-width: 0;
  margin-inline: auto;
}
</style>
