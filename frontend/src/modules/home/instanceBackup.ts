import { ref } from "vue";
import { call } from "../../api/core";
import { showToast } from "../../composables/useToast";
import { t } from "../../i18n";

// Module-level so closing and reopening instance settings does not start a second job.
export const instanceBackupBusy = ref(false);

export async function backUpInstance(name: string): Promise<void> {
  if (instanceBackupBusy.value) return;
  instanceBackupBusy.value = true;
  const date = new Date();
  const pad = (value: number) => String(value).padStart(2, "0");
  const timestamp = `${pad(date.getFullYear() % 100)}-${pad(date.getMonth() + 1)}${pad(date.getDate())}-${pad(date.getHours())}${pad(date.getMinutes())}${pad(date.getSeconds())}`;
  try {
    const saved = await call<boolean>("game_download_backup_instance", { name, timestamp });
    if (saved) showToast(t("module.home.basic.instance_backup_done"), "success");
  } catch (error) {
    showToast(t("module.home.basic.instance_backup_failed", { message: String(error) }), "error");
  } finally {
    instanceBackupBusy.value = false;
  }
}
