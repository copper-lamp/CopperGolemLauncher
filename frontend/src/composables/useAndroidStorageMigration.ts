import { computed, readonly, ref, shallowRef } from "vue";
import { androidStorageMigration, type AndroidMigrationAction, type AndroidMigrationSnapshot } from "../api/androidStorageMigration";

type Mutation = Exclude<AndroidMigrationAction, "status">;
type DialogSource = "home" | "settings" | "standalone";

const snapshot = shallowRef<AndroidMigrationSnapshot | null>(null);
const dialog = ref<DialogSource | null>(null);
const mutation = ref<Mutation | null>(null);
const checking = ref(false);
const statusError = ref(false);
const actionError = ref("");
const homeReady = ref(false);
const maintenanceFinished = ref(false);
let pendingStatus: Promise<void> | undefined;

const busy = computed(() => mutation.value !== null);
const phase = computed(() => snapshot.value?.phase);
const maintenance = computed(() => snapshot.value?.maintenance === true);
const working = computed(() => phase.value === "preparing" || phase.value === "copying" || phase.value === "verifying");

function accept(next: AndroidMigrationSnapshot) {
  if (maintenance.value && !next.maintenance && next.phase !== "recovery") maintenanceFinished.value = true;
  snapshot.value = next;
  statusError.value = false;
  if (next.startupBlocked || next.maintenance) dialog.value = "standalone";
}

function refresh(): Promise<void> {
  if (pendingStatus) return pendingStatus;
  if (busy.value) return Promise.resolve();
  checking.value = true;
  pendingStatus = androidStorageMigration("status").then(accept).catch(() => {
    statusError.value = true;
  }).finally(() => {
    pendingStatus = undefined;
    checking.value = false;
  });
  return pendingStatus;
}

function allowed(action: Mutation): boolean {
  if (statusError.value || maintenanceFinished.value) return false;
  if (maintenance.value) {
    return (action === "commit" || action === "abandon") && (phase.value === "ready" || phase.value === "restart_required");
  }
  switch (action) {
    case "start": return phase.value === "offered";
    case "pause": return working.value;
    case "resume": return phase.value === "paused" || phase.value === "failed";
    case "abandon": return phase.value === "paused" || phase.value === "ready" || phase.value === "failed";
    case "commit": return phase.value === "ready";
    case "cleanup": return phase.value === "complete";
  }
}

async function run(action: Mutation) {
  if (busy.value || !allowed(action)) return;
  mutation.value = action;
  actionError.value = "";
  try {
    // A poll may be in flight as a button is pressed. Check its result before submitting the action.
    await pendingStatus;
    if (!allowed(action)) return;
    accept(await androidStorageMigration(action));
  } catch (error) {
    actionError.value = error instanceof Error ? error.message : String(error);
    // A failed/timed-out reply is not proof that the write failed. Require a fresh status first.
    statusError.value = true;
  } finally {
    mutation.value = null;
  }
  if (statusError.value) await refresh();
}

export function useAndroidStorageMigration() {
  return {
    snapshot: readonly(snapshot), phase, working, checking: readonly(checking), busy,
    maintenance, maintenanceFinished: readonly(maintenanceFinished),
    statusError: readonly(statusError), actionError: readonly(actionError),
    dialog: readonly(dialog), homeReady: readonly(homeReady), refresh, run,
    setHomeReady(ready: boolean) { homeReady.value = ready; },
    openFromHome() { if (!dialog.value) dialog.value = "home"; },
    openFromSettings() {
      if (dialog.value !== "standalone") dialog.value = "settings";
      void refresh();
    },
    close() { if (!busy.value) dialog.value = null; },
  };
}
