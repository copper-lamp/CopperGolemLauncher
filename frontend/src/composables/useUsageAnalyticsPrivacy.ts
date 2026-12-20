import { computed, ref } from "vue";
import { useSettings } from "./useSettings";

const ENABLED_KEY = "privacy.usage_analytics_enabled";
const saving = ref(false);

export function useUsageAnalyticsPrivacy() {
  const { snapshotReady, get, set } = useSettings();
  const enabled = computed(() => get<boolean>(ENABLED_KEY, true));

  async function save(write: () => Promise<boolean>): Promise<boolean> {
    if (saving.value) return false;
    saving.value = true;
    try {
      return await write();
    } finally {
      saving.value = false;
    }
  }

  function setEnabled(value: boolean) {
    return save(() => set(ENABLED_KEY, value));
  }

  return { snapshotReady, enabled, saving, setEnabled };
}
