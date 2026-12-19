<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from "vue";
import { ShieldCheck } from "@lucide/vue";
import { useRouter } from "vue-router";
import { useI18n } from "../i18n";
import { useUsageAnalyticsPrivacy } from "../composables/useUsageAnalyticsPrivacy";
import { acquireModal, guardModalFocus } from "../services/modalCoordinator";
import CoButton from "./ui/CoButton.vue";

const props = defineProps<{ inline?: boolean }>();
const { t } = useI18n();
const router = useRouter();
const { saving, acknowledge } = useUsageAnalyticsPrivacy();
const panel = ref<HTMLElement | null>(null);
const navigating = ref(false);
const error = ref("");
let releaseModal: (() => void) | undefined;
let releaseFocus: (() => void) | undefined;

onMounted(() => {
  if (props.inline) return;
  releaseModal = acquireModal("usage-analytics-notice", 110);
  releaseFocus = guardModalFocus("usage-analytics-notice", () => panel.value);
});

onBeforeUnmount(() => {
  releaseModal?.();
  releaseFocus?.();
});

async function openPrivacySettings() {
  if (navigating.value || saving.value) return;
  navigating.value = true;
  error.value = "";
  try {
    await router.push({ name: "settings", query: { tab: "privacy" } });
    if (router.currentRoute.value.name !== "settings" || router.currentRoute.value.query.tab !== "privacy") {
      error.value = "settings.privacy.open_failed";
    }
  } catch {
    error.value = "settings.privacy.open_failed";
  } finally {
    navigating.value = false;
  }
}

async function confirm(optOut: boolean) {
  if (navigating.value || saving.value) return;
  error.value = "";
  if (!await acknowledge(optOut)) error.value = "settings.privacy.save_failed";
}
</script>

<template>
  <Teleport to="body" :disabled="inline">
    <div :class="{ 'usage-notice__overlay': !inline }">
      <section
        ref="panel"
        class="usage-notice__card"
        :role="inline ? undefined : 'dialog'"
        :aria-modal="inline ? undefined : true"
        aria-labelledby="usage-notice-title"
        aria-describedby="usage-notice-description"
        :tabindex="inline ? undefined : -1"
      >
        <h2 id="usage-notice-title"><ShieldCheck :size="20" aria-hidden="true" />{{ t("settings.privacy.notice_title") }}</h2>
        <div id="usage-notice-description" class="usage-notice__copy">
          <p>{{ t("settings.privacy.analytics_description") }}</p>
          <p>{{ t("settings.privacy.notice_choice") }}</p>
        </div>
        <p v-if="error" class="usage-notice__error" role="alert">{{ t(error) }}</p>
        <footer class="usage-notice__actions">
          <CoButton v-if="!inline" :disabled="saving || navigating" @click="openPrivacySettings">
            {{ t("settings.privacy.open_settings") }}
          </CoButton>
          <CoButton :disabled="saving || navigating" @click="confirm(true)">
            {{ t("settings.privacy.opt_out") }}
          </CoButton>
          <CoButton variant="primary" :disabled="saving || navigating" @click="confirm(false)">
            {{ t("settings.privacy.acknowledge") }}
          </CoButton>
        </footer>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.usage-notice__overlay {
  position: fixed;
  inset: 0;
  z-index: 1610;
  display: grid;
  place-items: center;
  padding: var(--copper-space-4);
  background: var(--copper-overlay);
  overflow: auto;
}
.usage-notice__card {
  display: grid;
  gap: var(--copper-space-3);
  width: 100%;
  padding: var(--copper-space-4);
  background: var(--copper-surface);
  color: var(--copper-text);
  border-radius: var(--copper-radius-card);
  box-shadow: var(--copper-shadow-card);
  outline: none;
}
.usage-notice__overlay .usage-notice__card { max-width: 560px; }
.usage-notice__card h2 {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  font-size: var(--copper-font-size-lg);
}
.usage-notice__card h2 svg { flex-shrink: 0; color: var(--copper-accent); }
.usage-notice__copy { display: grid; gap: var(--copper-space-2); color: var(--copper-text-secondary); line-height: 1.6; }
.usage-notice__error { color: var(--copper-danger); }
.usage-notice__actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--copper-space-2); }
</style>
