import { computed, ref } from "vue";
import { useSettings } from "./useSettings";

const ENABLED_KEY = "privacy.usage_analytics_enabled";
const NOTICE_SEEN_KEY = "privacy.usage_analytics_notice_seen";
const saving = ref(false);

export function useUsageAnalyticsPrivacy() {
  const { snapshotReady, get, set, setMany } = useSettings();
  const enabled = computed(() => get<boolean>(ENABLED_KEY, true));
  const noticePending = computed(() => snapshotReady.value && get<boolean>(NOTICE_SEEN_KEY, false) !== true);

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

  function acknowledge(optOut = false) {
    if (!noticePending.value) return;
    // A direct opt-out must never open an enabled-and-acknowledged window.
    return save(() => optOut
      ? setMany({ [ENABLED_KEY]: false, [NOTICE_SEEN_KEY]: true })
      : set(NOTICE_SEEN_KEY, true));
  }

  return { snapshotReady, enabled, noticePending, saving, setEnabled, acknowledge };
}
