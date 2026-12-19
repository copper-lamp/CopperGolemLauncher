<script setup lang="ts">
import { ref } from "vue";
import UsageAnalyticsNotice from "../../components/UsageAnalyticsNotice.vue";
import CoButton from "../../components/ui/CoButton.vue";
import CoSwitch from "../../components/ui/CoSwitch.vue";
import { useSettings } from "../../composables/useSettings";
import { useUsageAnalyticsPrivacy } from "../../composables/useUsageAnalyticsPrivacy";
import { useI18n } from "../../i18n";
import { useSettingsText } from "../../services/settings-categories";
import SettingRow from "./SettingRow.vue";
import SettingSection from "./SettingSection.vue";

const { t } = useI18n();
const st = useSettingsText();
const { snapshotReady, enabled, noticePending, saving, setEnabled } = useUsageAnalyticsPrivacy();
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
      <SettingRow label-key="settings.privacy.analytics" hint-key="settings.privacy.analytics_description">
        <CoSwitch
          :model-value="enabled"
          :label="t('settings.privacy.analytics')"
          :disabled="!snapshotReady || saving"
          :aria-disabled="!snapshotReady || saving"
          @update:model-value="changeEnabled"
        />
      </SettingRow>
      <p v-if="saveFailed" class="privacy__error" role="alert">{{ t("settings.privacy.save_failed") }}</p>
      <div v-if="!snapshotReady" class="privacy__unavailable">
        <p class="privacy__summary" role="status">{{ t(retrying ? "common.loading" : "settings.privacy.settings_unavailable") }}</p>
        <CoButton size="sm" :disabled="retrying" @click="retryLoad">{{ t("settings.privacy.retry") }}</CoButton>
      </div>
      <p class="privacy__summary">{{ st("privacyBody") }}</p>
    </SettingSection>
    <UsageAnalyticsNotice v-if="noticePending" inline />
  </div>
</template>

<style scoped>
.privacy__summary { padding: var(--copper-space-2) 0; color: var(--copper-text-secondary); line-height: 1.6; }
.privacy__unavailable { display: flex; flex-wrap: wrap; align-items: center; gap: var(--copper-space-2); }
.privacy__error { color: var(--copper-danger); }
</style>
