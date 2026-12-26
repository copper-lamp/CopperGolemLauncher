<script setup lang="ts">
import { computed, onMounted, onBeforeUnmount, ref, watchEffect } from "vue";
const visible = ref(false);
let timer: ReturnType<typeof setTimeout> | undefined;
onMounted(() => { timer = setTimeout(() => { visible.value = true; }, 150); });
onBeforeUnmount(() => { clearTimeout(timer); });
const props = withDefaults(defineProps<{ variant?: "list" | "detail" | "detail-page" | "game-download" | "settings" | "home" | "document"; rows?: number; label: string; viewport?: HTMLElement | null }>(), { variant: "list", rows: 3 });
const documentRoot = ref<HTMLElement | null>(null);
const availableHeight = ref(0);
const documentRows = computed(() => availableHeight.value > 0 ? Math.max(1, Math.ceil(availableHeight.value / 74)) : props.rows);

watchEffect((cleanup) => {
  const surface = documentRoot.value;
  const viewport = props.viewport;
  if (!surface || !viewport) return;
  const update = () => {
    const rect = viewport.getBoundingClientRect();
    availableHeight.value = Math.max(0, Math.floor(rect.top + viewport.clientTop + viewport.clientHeight - Math.max(rect.top + viewport.clientTop, surface.getBoundingClientRect().top)));
  };
  const observer = new ResizeObserver(update);
  observer.observe(viewport);
  viewport.addEventListener("scroll", update, { passive: true });
  window.addEventListener("resize", update);
  update();
  cleanup(() => {
    observer.disconnect();
    viewport.removeEventListener("scroll", update);
    window.removeEventListener("resize", update);
  });
}, { flush: "post" });
</script>
<template>
  <Transition name="co-loading"><div v-if="visible" class="co-skeleton" :class="`co-skeleton--${variant}`" role="status" :aria-label="label" aria-busy="true">
    <span class="co-skeleton__sr">{{ label }}</span>
    <div v-if="variant === 'detail-page'" class="co-skeleton__detail-page" aria-hidden="true">
      <div class="co-skeleton__detail-info">
        <div class="co-skeleton__detail-head">
          <i class="co-skeleton__detail-thumb" />
          <div class="co-skeleton__detail-title">
            <div class="co-skeleton__detail-badges"><i /><i /></div>
            <i /><i /><i class="co-skeleton__detail-title-short" />
          </div>
          <i class="co-skeleton__detail-button" />
        </div>
        <div class="co-skeleton__detail-meta"><i v-for="n in 4" :key="n" /></div>
      </div>
      <div class="co-skeleton__detail-tabs"><i v-for="n in 3" :key="n" /></div>
      <div class="co-skeleton__detail-copy"><i /><i /><i /><i class="co-skeleton__detail-copy-short" /></div>
    </div>
    <div v-else-if="variant === 'game-download'" class="co-skeleton__game-download" aria-hidden="true">
      <div class="co-skeleton__game-latest">
        <div class="co-skeleton__game-tools"><i class="co-skeleton__game-search" /><i class="co-skeleton__game-filter" /></div>
        <i class="co-skeleton__game-heading" />
        <div v-for="n in 2" :key="n" class="co-skeleton__game-version"><i /><span><i /><i /></span><i class="co-skeleton__game-action" /></div>
      </div>
      <div class="co-skeleton__game-section"><i class="co-skeleton__game-heading" /><div v-for="n in rows" :key="n" class="co-skeleton__game-version"><i /><span><i /><i /></span><i class="co-skeleton__game-action" /></div></div>
      <div class="co-skeleton__game-section"><i class="co-skeleton__game-heading" /></div>
    </div>
    <div v-else-if="variant === 'detail' || variant === 'home'" class="co-skeleton__hero" aria-hidden="true"><i /><i /><i /></div>
    <div v-if="variant === 'document'" ref="documentRoot" class="co-skeleton__document" :style="availableHeight > 0 ? { blockSize: `${availableHeight}px` } : undefined" aria-hidden="true">
      <i class="co-skeleton__heading" />
      <div v-for="n in documentRows" :key="n" class="co-skeleton__paragraph"><i /><i /><i /></div>
    </div>
    <div v-else-if="variant !== 'detail-page' && variant !== 'game-download'" class="co-skeleton__body" aria-hidden="true"><div v-if="variant === 'settings' || variant === 'detail'" class="co-skeleton__aside"><i v-for="n in 4" :key="n" /></div><div class="co-skeleton__rows"><div v-for="n in rows" :key="n" class="co-skeleton__row"><i class="co-skeleton__icon" /><div><i /><i /></div><i class="co-skeleton__action" /></div></div></div>
  </div></Transition>
</template>
<style scoped>
.co-skeleton { width:100%;display:flex;flex-direction:column;gap:20px; }
.co-skeleton__sr { position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%); }
.co-skeleton i { display:block;background:var(--copper-surface-3);border-radius:var(--copper-radius-sm);animation:co-skeleton-pulse 1.5s ease-in-out infinite; }
.co-skeleton__hero { min-height:180px;padding:28px;border-radius:var(--copper-radius-card);background:var(--copper-material-card);box-shadow:var(--copper-shadow-card);display:flex;flex-direction:column;justify-content:center;gap:16px; }
.co-skeleton__hero i { height:16px;width:40%; }.co-skeleton__hero i:first-child { height:28px;width:55%; }
.co-skeleton__body { display:flex;gap:20px; }.co-skeleton__rows { flex:1;min-width:0;display:flex;flex-direction:column;gap:12px; }
.co-skeleton__row { display:flex;align-items:center;gap:16px;padding:20px;border-radius:var(--copper-radius-card);background:var(--copper-material-card);box-shadow:var(--copper-shadow-card); }
.co-skeleton__row>div { flex:1;display:flex;flex-direction:column;gap:10px; }.co-skeleton__row>div i { height:12px;width:60%; }.co-skeleton__row>div i:first-child { height:16px;width:80%; }
.co-skeleton .co-skeleton__icon { width:44px;height:44px;flex-shrink:0; }.co-skeleton .co-skeleton__action { width:72px;height:30px;border-radius:var(--copper-radius-control); }
.co-skeleton__aside { width:190px;display:flex;flex-direction:column;gap:16px;padding:20px;border-radius:var(--copper-radius-card);background:var(--copper-material-card); }.co-skeleton__aside i { height:22px; }
.co-skeleton__detail-page,.co-skeleton__game-download { display:grid; gap:var(--copper-space-4); min-width:0; }
.co-skeleton__detail-info { display:grid; gap:var(--copper-space-4); }
.co-skeleton__detail-page { gap:var(--copper-space-6); }
.co-skeleton__detail-title .co-skeleton__detail-badges { display:flex; gap:6px; }
.co-skeleton__detail-badges i { width:48px; height:16px; border-radius:var(--copper-radius-full); }
.co-skeleton__detail-head { display:flex; align-items:center; gap:var(--copper-space-4); }
.co-skeleton__detail-thumb { width:var(--co-skeleton-detail-thumb, 132px); height:var(--co-skeleton-detail-thumb, 132px); flex:none; border-radius:var(--copper-radius-md); }
.co-skeleton__detail-title { flex:1; display:grid; gap:10px; }.co-skeleton__detail-title > i:nth-child(2) { width:56%; height:34px; }.co-skeleton__detail-title > i:nth-child(3) { width:82%; height:13px; }.co-skeleton__detail-title-short { width:30%; height:11px; }
.co-skeleton__detail-button { width:36px; height:36px; align-self:flex-start; flex:none; border-radius:var(--copper-radius-control); }
.co-skeleton__detail-meta { display:grid; grid-template-columns:repeat(4,minmax(0,1fr)); gap:var(--copper-space-3); }.co-skeleton__detail-meta i { height:28px; max-width:96px; border-radius:var(--copper-radius-full); }
.co-skeleton__detail-tabs { display:flex; gap:var(--copper-space-2); padding-block:var(--copper-space-2); border-bottom:2px solid var(--copper-surface-3); }.co-skeleton__detail-tabs i { width:88px; height:26px; border-radius:var(--copper-radius-sm); }
.co-skeleton__detail-copy { display:grid; gap:10px; padding-block:var(--copper-space-3); }.co-skeleton__detail-copy i { width:94%; height:12px; }.co-skeleton__detail-copy i:nth-child(2) { width:86%; }.co-skeleton__detail-copy i:nth-child(3) { width:78%; }.co-skeleton__detail-copy-short { width:46%!important; }
.co-skeleton__game-tools { display:flex; gap:var(--copper-space-3); }.co-skeleton__game-tools i { height:42px; border-radius:var(--copper-radius-control); }.co-skeleton__game-search { flex:1; }.co-skeleton__game-filter { width:150px; }
.co-skeleton__game-latest,.co-skeleton__game-section { display:grid; gap:var(--copper-space-3); padding:var(--copper-space-4); background:var(--copper-material-card); border-radius:var(--copper-radius-card); box-shadow:var(--copper-shadow-card); }.co-skeleton__game-heading { width:150px; height:20px; }.co-skeleton__game-version { display:flex; align-items:center; gap:var(--copper-space-3); padding:var(--copper-space-3); background:var(--copper-material-inset,var(--copper-surface-2)); border-radius:var(--copper-radius-md); }.co-skeleton__game-version>i { width:44px; height:44px; flex:none; border-radius:var(--copper-radius-md); }.co-skeleton__game-version span { flex:1; display:grid; gap:8px; }.co-skeleton__game-version span i:first-child { width:38%; height:15px; }.co-skeleton__game-version span i:last-child { width:64%; height:11px; }.co-skeleton__game-action { width:72px; height:30px; border-radius:var(--copper-radius-control); }
.co-skeleton__document { width: 100%; display: grid; align-content: start; grid-auto-rows: min-content; gap: 20px; overflow: hidden; }
.co-skeleton__document .co-skeleton__heading { width: 42%; height: 22px; }
.co-skeleton__paragraph { display: grid; gap: 9px; }
.co-skeleton__paragraph i { height: 12px; }
.co-skeleton__paragraph i:nth-child(2) { width: 92%; }
.co-skeleton__paragraph i:last-child { width: 68%; }
@media (prefers-reduced-motion: reduce) { .co-skeleton i { animation:none; } }
@keyframes co-skeleton-pulse { 0%,100% { opacity:.45; } 50% { opacity:.8; } }
@media(max-width:640px) { .co-skeleton__aside { display:none; }.co-skeleton__row { padding:16px; }.co-skeleton .co-skeleton__action { width:44px; }.co-skeleton__detail-meta { grid-template-columns:repeat(2,minmax(0,1fr)); }.co-skeleton__game-filter { width:92px; } }
</style>
