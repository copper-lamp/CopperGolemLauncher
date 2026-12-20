<script setup lang="ts">
import { onMounted, ref } from "vue";
import { AlertTriangle } from "@lucide/vue";
import { useI18n } from "../i18n";

defineProps<{ error?: string }>();
const { t } = useI18n();
const title = ref<HTMLElement | null>(null);
onMounted(() => title.value?.focus());
</script>

<template>
  <main class="storage-recovery">
    <section class="storage-recovery__card" aria-labelledby="android-storage-recovery-title">
      <h1 id="android-storage-recovery-title" ref="title" tabindex="-1">
        <AlertTriangle :size="24" aria-hidden="true" />
        {{ t("androidStorageNotice.recoveryTitle") }}
      </h1>
      <p>{{ t("androidStorageNotice.recoveryDetail") }}</p>
      <p v-if="error" class="storage-recovery__error"><bdi>{{ error }}</bdi></p>
      <p><strong>{{ t("androidStorageNotice.uninstall") }}</strong></p>
    </section>
  </main>
</template>

<style scoped>
.storage-recovery {
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  display: grid;
  place-items: safe center;
  overflow: auto;
  padding: max(var(--copper-space-4), var(--copper-safe-top)) max(var(--copper-space-4), var(--copper-safe-right)) max(var(--copper-space-4), var(--copper-safe-bottom)) max(var(--copper-space-4), var(--copper-safe-left));
  background: var(--copper-bg);
}
.storage-recovery__card {
  box-sizing: border-box;
  width: min(100%, 580px);
  display: grid;
  gap: var(--copper-space-3);
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface);
  box-shadow: var(--copper-shadow-card);
  overflow-wrap: anywhere;
}
h1 { display: flex; align-items: center; gap: var(--copper-space-2); margin: 0; font-size: var(--copper-font-size-lg); }
h1 svg { flex: none; color: var(--copper-warning); }
p { margin: 0; color: var(--copper-text-secondary); line-height: 1.5; }
.storage-recovery__error { color: var(--copper-danger); }
</style>
