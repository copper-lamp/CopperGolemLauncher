<script lang="ts">
// The preference only records whether the nonblocking Home notice was shown.
const seenKey = "copper.androidStorageNotice.seen.v1";
let shownOnHome = false;

function hasSeenNotice() {
  if (shownOnHome) return true;
  try { return localStorage.getItem(seenKey) === "1"; }
  catch { return false; }
}
</script>

<script setup lang="ts">
import { onMounted, ref } from "vue";
import { AlertTriangle } from "@lucide/vue";
import { useI18n } from "../i18n";
import CoButton from "./ui/CoButton.vue";

const props = defineProps<{ placement: "home" | "settings" }>();
const { t } = useI18n();
const visible = ref(props.placement === "settings" || !hasSeenNotice());

onMounted(() => {
  if (props.placement !== "home" || !visible.value) return;
  shownOnHome = true;
  try { localStorage.setItem(seenKey, "1"); } catch { /* Still shown only once this session. */ }
});
</script>

<template>
  <aside v-if="visible" class="storage-notice" :class="{ 'storage-notice--floating': placement === 'home' }" :role="placement === 'home' ? 'status' : undefined">
    <AlertTriangle class="storage-notice__icon" :size="20" aria-hidden="true" />
    <div class="storage-notice__body">
      <h2>{{ t("androidStorageNotice.title") }}</h2>
      <p>{{ t("androidStorageNotice.upgrade") }}</p>
      <p><strong>{{ t("androidStorageNotice.uninstall") }}</strong></p>
    </div>
    <CoButton v-if="placement === 'home'" class="storage-notice__dismiss" variant="ghost" size="sm" @click="visible = false">
      {{ t("common.close") }}
    </CoButton>
  </aside>
</template>

<style scoped>
.storage-notice {
  box-sizing: border-box;
  width: min(100%, 840px);
  display: flex;
  align-items: flex-start;
  gap: var(--copper-space-2);
  flex-wrap: wrap;
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  box-shadow: var(--copper-shadow-card);
}
.storage-notice--floating {
  position: fixed;
  z-index: 25;
  inset-block-start: calc(var(--copper-safe-top) + var(--copper-titlebar-h) + var(--copper-space-2));
  inset-inline-start: max(var(--copper-safe-left), var(--copper-space-3));
  inset-inline-end: max(var(--copper-safe-right), var(--copper-space-3));
  width: auto;
  max-width: 840px;
  max-height: calc(100dvh - var(--copper-safe-top) - var(--copper-titlebar-h) - var(--copper-safe-bottom) - var(--copper-space-3));
  margin-inline: auto;
  overflow-y: auto;
}
.storage-notice__icon { flex: none; color: var(--copper-warning); }
.storage-notice__body { flex: 1 1 220px; min-width: 0; display: grid; gap: var(--copper-space-1); }
.storage-notice__dismiss { margin-inline-start: auto; }
h2, p { margin: 0; font-size: var(--copper-font-size-sm); line-height: 1.5; }
p { color: var(--copper-text-secondary); }
</style>
