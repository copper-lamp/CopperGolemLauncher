<script setup lang="ts">
import { computed, ref } from "vue";
import eulaZh from "../../../../EULA.md?raw";
import eulaEn from "../../../../EULA.en.md?raw";
import license from "../../../../LICENSE?raw";
import CoButton from "../../components/ui/CoButton.vue";
import CoSwitch from "../../components/ui/CoSwitch.vue";
import { useSettings } from "../../composables/useSettings";
import { useUsageAnalyticsPrivacy } from "../../composables/useUsageAnalyticsPrivacy";
import { useI18n } from "../../i18n";
import SettingRow from "./SettingRow.vue";
import SettingSection from "./SettingSection.vue";

const { t, locale } = useI18n();
const eula = computed(() => locale.value.startsWith('zh') ? eulaZh : eulaEn);
const { snapshotReady, enabled, saving, setEnabled } = useUsageAnalyticsPrivacy();
const { reloadSnapshot } = useSettings();
const saveFailed = ref(false);
const retrying = ref(false);

async function retryLoad() {
  retrying.value = true;
  try {
    await reloadSnapshot();
  } catch {
    // Keep the unavailable message and retry button visible.
  } finally {
    retrying.value = false;
  }
}

async function changeEnabled(value: boolean) {
  saveFailed.value = !await setEnabled(value);
}
</script>

<template>
  <div>
    <SettingSection title-key="settings.tabs.privacy">
      <SettingRow label-key="settings.privacy.analytics">
        <CoSwitch
          :model-value="enabled"
          :label="t('settings.privacy.analytics')"
          :disabled="!snapshotReady || saving"
          :aria-disabled="!snapshotReady || saving"
          @update:model-value="changeEnabled"
        />
      </SettingRow>
      <p class="privacy__summary">{{ t("settings.privacy.analytics_summary") }}</p>
      <p v-if="saveFailed" class="privacy__error" role="alert">{{ t("settings.privacy.save_failed") }}</p>
      <div v-if="!snapshotReady" class="privacy__unavailable">
        <p class="privacy__summary" role="status">{{ t(retrying ? "common.loading" : "settings.privacy.settings_unavailable") }}</p>
        <CoButton size="sm" :disabled="retrying" @click="retryLoad">{{ t("settings.privacy.retry") }}</CoButton>
      </div>
    </SettingSection>
    <SettingSection title-key="settings.privacy.agreements">
      <details v-for="[key, text] in [['eula', eula], ['open_source_license', license]]" :key="key" class="privacy__agreement">
        <summary>{{ t(`settings.privacy.${key}`) }}</summary>
        <pre>{{ text }}</pre>
      </details>
    </SettingSection>
  </div>
</template>

<style scoped>
.privacy__summary { padding: var(--copper-space-2) 0; color: var(--copper-text-secondary); line-height: 1.6; }
.privacy__unavailable { display: flex; flex-wrap: wrap; align-items: center; gap: var(--copper-space-2); }
.privacy__agreement { padding: var(--copper-space-3) 0; }
.privacy__agreement summary { cursor: pointer; }
.privacy__agreement pre { white-space: pre-wrap; overflow-wrap: anywhere; font: inherit; line-height: 1.65; color: var(--copper-text-secondary); }
.privacy__error { color: var(--copper-danger); }
</style>
