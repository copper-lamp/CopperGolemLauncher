import { computed, readonly, shallowRef } from "vue";
import { readAndroidStorageStatus, type AndroidStorageStatus } from "../api/androidStorageStatus";

const status = shallowRef<AndroidStorageStatus | null>(null);
// Before kernel_info is available, the WebView UA identifies Android.
export const isAndroidStorageStartup = /Android/i.test(navigator.userAgent);
export const androidStorageStatus = readonly(status);
export const androidStoragePending = computed(() => isAndroidStorageStartup && status.value === null);

/** Checked once before ordinary Android startup probes. */
export async function checkAndroidStorageStatus() {
  status.value = await readAndroidStorageStatus();
  return status.value;
}

export function finishAndroidStorageCheckWithoutStatus() {
  status.value = { mode: "unavailable" };
}
