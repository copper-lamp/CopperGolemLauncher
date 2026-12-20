<script setup lang="ts">
import { computed, onMounted, onScopeDispose, ref, watch } from "vue";
import { HardDrive } from "@lucide/vue";
import { useRoute } from "vue-router";
import { formatBytes } from "../api/download";
import { waitForIpcBridge } from "../boot";
import { useAndroidStorageMigration } from "../composables/useAndroidStorageMigration";
import { useKernelReady } from "../composables/useKernelReady";
import { usePlatform } from "../composables/usePlatform";
import { diagnosticOpen } from "../diag";
import { useI18n } from "../i18n";
import { acquireModal, activeModalId, guardModalFocus } from "../services/modalCoordinator";
import CoButton from "./ui/CoButton.vue";
import CoProgress from "./ui/CoProgress.vue";

const modalId = "android-storage-migration";
const offerKey = "copper.androidStorageMigration.offerSeen.v1";
const { t, locale } = useI18n();
const { isKernelReady } = useKernelReady();
const { isAndroid } = usePlatform();
const route = useRoute();
const { snapshot, phase, working, checking, busy, statusError, actionError, dialog, homeReady, maintenance, maintenanceFinished,
  refresh, run, openFromHome, close } = useAndroidStorageMigration();
const panel = ref<HTMLElement | null>(null);
const confirmation = ref<"abandon" | "commit" | "cleanup" | null>(null);
const visible = computed(() => !!dialog.value && activeModalId.value === modalId);
const text = (key: string, params?: Record<string, string | number>) => t("androidStorageMigration." + key, params);

function readSeenOffer() {
  try { return localStorage.getItem(offerKey) === "1"; }
  catch { return false; }
}
const offerSeen = ref(readSeenOffer());
const homeVisible = computed(() => isAndroid.value && isKernelReady.value && homeReady.value && route.name === "home");
let disposed = false;
onScopeDispose(() => { disposed = true; });

// This probe is read-only and does not depend on kernel_info. Recovery must be visible
// even when the kernel did not initialize; a normal offer still waits for a usable Home.
onMounted(async () => {
  if (!isAndroid.value && !/Android/i.test(navigator.userAgent)) return;
  if (await waitForIpcBridge(10_000) && !disposed) await refresh();
});
watch([isAndroid, isKernelReady], ([android, ready]) => {
  if (android && ready) void refresh();
});
watch(homeVisible, (isVisible) => {
  if (isVisible && !offerSeen.value) void refresh();
}, { flush: "post" });
watch([homeVisible, phase, activeModalId, checking, statusError, dialog, diagnosticOpen], () => {
  if (homeVisible.value && phase.value === "offered" && !diagnosticOpen.value && !activeModalId.value && !checking.value && !statusError.value && !dialog.value && !offerSeen.value) {
    openFromHome();
  }
}, { flush: "post" });
watch([visible, phase], ([isVisible, nextPhase]) => {
  if (!isVisible || nextPhase !== "offered" || offerSeen.value) return;
  offerSeen.value = true;
  try { localStorage.setItem(offerKey, "1"); } catch { /* Best effort; no migration state is persisted here. */ }
}, { flush: "post" });

// Recovery must be seen above boot diagnostics. Ordinary prompts yield to the privacy notice.
watch([dialog, diagnosticOpen], ([source, diagnostics], _, onCleanup) => {
  if (source === "standalone" || (source && !diagnostics)) {
    onCleanup(acquireModal(modalId, source === "standalone" ? 120 : -10));
  }
}, { flush: "sync" });
watch([visible, panel], ([isVisible, element], _, onCleanup) => {
  if (isVisible && element) onCleanup(guardModalFocus(modalId, () => panel.value, dismiss));
}, { flush: "post" });
watch([phase, dialog], () => { confirmation.value = null; });
watch([phase, confirmation, busy], () => {
  if (visible.value && panel.value && !panel.value.contains(document.activeElement)) panel.value.focus();
}, { flush: "post" });

// Only poll while showing a moving phase. There is
// no overlapping status call, and closing the dialog does not affect native work.
watch([visible, phase, busy], ([isVisible, , changing], _, onCleanup) => {
  if (!isVisible || changing || !working.value) return;
  const timer = window.setInterval(() => {
    if (!document.hidden) void refresh();
  }, 800);
  onCleanup(() => window.clearInterval(timer));
});

function dismiss() {
  if (busy.value) return;
  if (confirmation.value) confirmation.value = null;
  else if (dialog.value !== "standalone") close();
}

async function confirm() {
  const action = confirmation.value;
  if (!action) return;
  confirmation.value = null;
  await run(action);
}

const progress = computed(() => {
  const state = snapshot.value;
  if (!state || state.manifestReady === false || (state.phase !== "copying" && state.phase !== "paused")) return null;
  if (state.doneBytes != null && state.totalBytes != null && state.totalBytes > 0) return state.doneBytes / state.totalBytes;
  if (state.doneFiles != null && state.totalFiles != null && state.totalFiles > 0) return state.doneFiles / state.totalFiles;
  return null;
});
const formatted = computed(() => {
  const { doneBytes, totalBytes, doneFiles, totalFiles } = snapshot.value ?? {};
  if (snapshot.value?.manifestReady === false) return { bytes: "", files: "" };
  const number = new Intl.NumberFormat(locale.value);
  return {
    bytes: doneBytes == null ? "" : totalBytes == null
      ? text("bytesDone", { done: formatBytes(doneBytes) })
      : text("bytesOf", { done: formatBytes(doneBytes), total: formatBytes(totalBytes) }),
    files: doneFiles == null ? "" : totalFiles == null
      ? text("filesDone", { done: number.format(doneFiles) })
      : text("filesOf", { done: number.format(doneFiles), total: number.format(totalFiles) }),
  };
});
const displayPhase = computed(() => phase.value === "recovery" ? "recovery" : maintenance.value ? "maintenance" : maintenanceFinished.value ? "maintenanceFinished" : snapshot.value?.interrupted ? "interrupted" : phase.value ?? "loading");
const detail = computed(() => confirmation.value
  ? text("confirm." + (confirmation.value === "commit" && maintenance.value ? "finalize" : confirmation.value))
  : text(snapshot.value?.manifestReady === false && phase.value === "paused"
    ? "detail." + (snapshot.value.interrupted ? "scanInterrupted" : "scanPaused")
    : "detail." + displayPhase.value));
const canFinalize = computed(() => maintenance.value && (phase.value === "ready" || phase.value === "restart_required"));
const disabled = computed(() => busy.value || statusError.value);
</script>

<template>
  <Teleport to="body">
    <div v-if="visible" class="migration-overlay" :class="{ 'migration-overlay--standalone': dialog === 'standalone' }">
      <section ref="panel" class="migration-panel" tabindex="-1" role="dialog" aria-modal="true"
        aria-labelledby="migration-title" aria-describedby="migration-detail">
        <h2 id="migration-title"><HardDrive :size="20" aria-hidden="true" />{{ text('title') }}</h2>
        <div class="migration-state" role="status">
          <strong>{{ text('phase.' + displayPhase) }}</strong>
          <p id="migration-detail">{{ detail }}</p>
        </div>

        <dl v-if="snapshot?.source || snapshot?.target" class="migration-paths">
          <dt v-if="snapshot.source">{{ text('source') }}</dt>
          <dd v-if="snapshot.source"><bdi>{{ snapshot.source }}</bdi></dd>
          <dt v-if="snapshot.target">{{ text('target') }}</dt>
          <dd v-if="snapshot.target"><bdi>{{ snapshot.target }}</bdi></dd>
        </dl>
        <div v-if="working || phase === 'paused'" class="migration-progress">
          <CoProgress v-if="working || progress !== null" :value="progress" :aria-label="text(phase === 'copying' || phase === 'paused' ? 'copyProgress' : 'phase.' + phase)" />
          <p v-if="snapshot?.manifestReady === false && snapshot.scanFiles">
            {{ text("scanDiscovered", { files: new Intl.NumberFormat(locale).format(snapshot.scanFiles), bytes: formatBytes(snapshot.scanBytes ?? 0) }) }}
          </p>
          <p v-else-if="formatted.bytes || formatted.files">
            <span v-if="formatted.bytes">{{ formatted.bytes }}</span>
            <span v-if="formatted.files">{{ formatted.files }}</span>
          </p>
        </div>
        <p v-if="busy" role="status">{{ text('working') }}</p>
        <p v-if="statusError" class="migration-error" role="alert">{{ text('statusError') }}</p>
        <p v-if="actionError || snapshot?.error" class="migration-error" role="alert">{{ actionError || snapshot?.error }}</p>

        <footer v-if="confirmation" class="migration-actions">
          <CoButton variant="ghost" @click="dismiss">{{ t('common.cancel') }}</CoButton>
          <CoButton :variant="confirmation === 'commit' ? 'primary' : 'danger'" :disabled="disabled" @click="confirm">
            {{ text('confirmAction.' + (confirmation === 'commit' && maintenance ? 'finalize' : confirmation)) }}
          </CoButton>
        </footer>
        <footer v-else class="migration-actions">
          <CoButton v-if="dialog !== 'standalone'" variant="ghost" :disabled="busy" @click="dismiss">
            {{ phase === 'offered' ? text('later') : t('common.close') }}
          </CoButton>
          <CoButton v-if="statusError || dialog === 'standalone' || phase === 'restart_required'" :disabled="busy || checking" @click="refresh">
            {{ text('refresh') }}
          </CoButton>
          <CoButton v-if="(dialog !== 'standalone' && (phase === 'paused' || phase === 'ready' || phase === 'failed')) || canFinalize" variant="secondary" :disabled="disabled" @click="confirmation = 'abandon'">
            {{ text('abandon') }}
          </CoButton>
          <CoButton v-if="canFinalize" variant="primary" :disabled="disabled" @click="confirmation = 'commit'">{{ text('finalize') }}</CoButton>
          <CoButton v-else-if="dialog !== 'standalone' && phase === 'offered'" variant="primary" :disabled="disabled" @click="run('start')">{{ text('start') }}</CoButton>
          <CoButton v-else-if="dialog !== 'standalone' && working" variant="secondary" :disabled="disabled" @click="run('pause')">{{ text('pause') }}</CoButton>
          <CoButton v-else-if="dialog !== 'standalone' && (phase === 'paused' || phase === 'failed')" variant="primary" :disabled="disabled" @click="run('resume')">{{ text('resume') }}</CoButton>
          <CoButton v-else-if="dialog !== 'standalone' && phase === 'ready'" variant="primary" :disabled="disabled" @click="confirmation = 'commit'">{{ text('commit') }}</CoButton>
          <CoButton v-else-if="dialog !== 'standalone' && phase === 'complete'" variant="secondary" :disabled="disabled" @click="confirmation = 'cleanup'">{{ text('cleanup') }}</CoButton>
        </footer>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.migration-overlay {
  position: fixed;
  inset: 0;
  z-index: 950;
  display: grid;
  place-items: safe center;
  overflow: auto;
  padding: max(var(--copper-space-4), var(--copper-safe-top)) max(var(--copper-space-4), var(--copper-safe-right)) max(var(--copper-space-4), var(--copper-safe-bottom)) max(var(--copper-space-4), var(--copper-safe-left));
  background: var(--copper-overlay);
}
.migration-overlay--standalone { z-index: 1620; }
.migration-panel {
  box-sizing: border-box;
  width: min(100%, 540px);
  display: grid;
  gap: var(--copper-space-3);
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface);
  box-shadow: var(--copper-shadow-card);
  color: var(--copper-text);
  overflow-wrap: anywhere;
  outline: none;
}
h2 { display: flex; align-items: center; gap: var(--copper-space-2); margin: 0; font-size: var(--copper-font-size-lg); }
p, dl { margin: 0; color: var(--copper-text-secondary); line-height: 1.5; }
.migration-paths {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  gap: var(--copper-space-1) var(--copper-space-2);
  min-width: 0;
  padding: var(--copper-space-2);
  border-radius: var(--copper-radius-control);
  background: var(--copper-surface-2);
  font-size: var(--copper-font-size-sm);
}
dt { font-weight: 600; }
dd { margin: 0; }
.migration-progress { display: grid; gap: var(--copper-space-2); }
.migration-progress p, .migration-actions { display: flex; gap: var(--copper-space-2); flex-wrap: wrap; }
.migration-actions { justify-content: flex-end; }
.migration-error { color: var(--copper-danger); }
@media (prefers-reduced-motion: reduce) {
  .migration-progress :deep(.co-progress__fill) { animation: none; transition: none; }
}
</style>
