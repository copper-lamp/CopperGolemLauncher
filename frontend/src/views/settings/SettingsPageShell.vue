<script setup lang="ts">
import { ref, watch, watchEffect } from "vue";
import CoPage from "../../components/layout/CoPage.vue";

const props = defineProps<{
  detail: boolean;
  contentLabel: string;
  resetKey: string;
}>();

const wide = defineModel<boolean>("wide", { required: true });
const layout = ref<HTMLElement>();
const contentScroll = ref<HTMLElement>();
const body = ref<HTMLElement>();
defineExpose({ contentScroll, body });

watch(() => props.resetKey, () => {
  if (contentScroll.value) contentScroll.value.scrollTop = 0;
});

// Observe the usable page width (rather than viewport size), including on old Android WebViews.
watchEffect((onCleanup) => {
  const element = layout.value;
  if (!element) return;
  const update = () => { wide.value = element.clientWidth >= 760; };
  update();
  const observer = new ResizeObserver(update);
  observer.observe(element);
  onCleanup(() => observer.disconnect());
});

const bodyWidth = ref(Infinity);
watchEffect((onCleanup) => {
  const element = body.value;
  if (!element) return;
  const update = () => {
    if (element.clientWidth > 0) bodyWidth.value = element.clientWidth;
  };
  update();
  const observer = new ResizeObserver(update);
  observer.observe(element);
  onCleanup(() => observer.disconnect());
});
</script>

<template>
  <CoPage :scroll="false" width="full">
    <div ref="layout" class="settings-layout" :class="{ 'settings-layout--wide': wide }">
      <aside v-show="wide || !detail" class="settings__rail">
        <slot name="navigation" />
      </aside>
      <div v-show="wide || detail" class="settings__detail">
        <div class="settings__detail-header"><slot name="detail-header" /></div>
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
    </div>
  </CoPage>
</template>

<style scoped>
.settings-layout {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  grid-template-rows: minmax(0, 1fr);
  flex: 1;
  min-height: 0;
  min-width: 0;
}

.settings-layout--wide {
  grid-template-columns: clamp(var(--copper-subnav-w), 18%, 320px) minmax(0, 1fr);
  gap: clamp(var(--copper-space-2), 3%, var(--copper-split-gap));
}

.settings__rail,
.settings__detail {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  min-height: 0;
  min-width: 0;
}

.settings-layout--wide .settings__rail,
.settings-layout--wide .settings__detail {
  background: var(--copper-material-panel);
  -webkit-backdrop-filter: var(--copper-material-panel-filter);
  backdrop-filter: var(--copper-material-panel-filter);
  border-radius: var(--copper-radius-card);
  box-shadow: var(--copper-shadow-card);
  padding: var(--copper-space-3);
}

.settings__detail-header {
  flex-shrink: 0;
  padding: 2px;
}
.settings-layout--wide .settings__detail-header {
  padding: var(--copper-space-2) var(--copper-space-3);
}
.settings-layout--wide .settings__detail { padding-bottom: 0; }
.settings-layout--wide .settings__content-scroll {
  padding: var(--copper-space-5) var(--copper-space-4);
}

.settings__content-scroll {
  flex: 1;
  min-height: 0;
  min-width: 0;
  overflow: auto;
  overscroll-behavior: contain;
  padding: 4px;
}

.settings__body {
  min-width: 0;
  width: 100%;
  max-width: 980px;
  margin-inline: auto;
}

.settings__body > :deep(*) {
  width: 100%;
  min-width: 0;
  max-width: none;
  margin-inline: auto;
}

.settings__body :deep([data-settings-anchor]) {
  scroll-margin-block: var(--copper-space-3);
}

.settings__body :deep(.settings-search-target) {
  outline: 2px solid var(--copper-focus-ring);
  outline-offset: 2px;
  border-radius: var(--copper-radius-md);
}
</style>
