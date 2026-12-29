<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { Gamepad2, Play, Square, UserRound, Users } from "@lucide/vue";
import CoSelect from "../../../components/ui/CoSelect.vue";
import CoButton from "../../../components/ui/CoButton.vue";
import { homeLaunch, type VersionView } from "../../../api/home";
import { useAccount } from "../../../composables/useAccount";
import { ensureGamePrerequisites } from "../../../composables/useGamePrerequisites";
import { isInstanceOccupied, isInstanceRunning, refreshRunningInstances } from "../../../composables/useRunningInstances";
import { isSessionBusy } from "../../../composables/useGameSession";
import { useSettings } from "../../../composables/useSettings";
import { showToast } from "../../../composables/useToast";
import { useI18n } from "../../../i18n";

const props = defineProps<{ versions: VersionView[]; stopping: boolean; onStopInstance: (name: string) => void }>();
const { t } = useI18n();
const key = "module.home.widget.fixed.";
const settings = useSettings();
const { accounts, loginWaiting } = useAccount();
function openAccountManager() { window.dispatchEvent(new Event("copper:open-windows-accounts")); }
const submitting = ref(false);
const instance = ref("");
const login = ref("");
const preference = "home.fixedInstance";
watch(settings.snapshotReady, ready => {
  if (!ready) return;
  const saved = settings.get<{ instance?: string; login?: string }>(preference, {});
  instance.value = typeof saved.instance === "string" ? saved.instance : "";
  login.value = typeof saved.login === "string" ? saved.login : "";
}, { immediate: true });

let saving = Promise.resolve();
function choose(field: "instance" | "login", value: string) {
  if (field === "instance") instance.value = value;
  else login.value = value;
  const next = { instance: instance.value, login: login.value };
  saving = saving.then(async () => { await settings.set(preference, next); });
}
const identity = (v: VersionView) => JSON.stringify([v.folder, v.created_at]);
const instances = computed(() => props.versions.filter(v => !v.is_android && !v.source));
const instanceOptions = computed(() => instances.value.map(v => ({
  value: identity(v), label: v.display_name ?? v.name, image: v.logo_data_url, icon: v.logo_data_url ? undefined : Gamepad2,
})));
const selected = computed(() => instances.value.find(v => identity(v) === instance.value));
const accountOptions = computed(() => [
  { value: "system", label: t(key + "system"), icon: UserRound },
  ...accounts.value.map(a => ({ value: `account:${a.id}`, label: a.gamertag, icon: UserRound })),
]);
const busy = computed(() => submitting.value || loginWaiting.value || !settings.snapshotReady.value);
const running = computed(() => !!selected.value && isInstanceRunning(selected.value.name));
const notice = computed(() => {
  const v = selected.value;
  if (!v) return instance.value ? t(key + "gone") : "";
  if (running.value) return t(key + "running");
  if (v.compatibility && !v.compatibility.capabilities.launch) return t(key + "unavailable");
  if (login.value && login.value !== "system") {
    if (!accountOptions.value.some(o => o.value === login.value)) return t(key + "removed");
    if (!v.copper_account_supported) return t(key + "limited");
    if (!v.use_copper_account) return t(key + "managed_disabled");
  }
  if (isInstanceOccupied(v.name) || isSessionBusy(v.name)) return t(key + "wait");
  return "";
});
const canStart = computed(() => !props.stopping && !busy.value && !!selected.value && !!login.value && !notice.value);

async function launch() {
  const version = selected.value;
  if (!canStart.value || !version) return;
  const choice = login.value;
  submitting.value = true;
  try {
    if (!await ensureGamePrerequisites(version.name)) return;
    if (selected.value !== version || login.value !== choice || notice.value) return;
    await homeLaunch(version.name, choice === "system"
      ? { mode: "system" }
      : { mode: "managed", account_id: choice.slice("account:".length) });
    await refreshRunningInstances();
  } catch (error) {
    const message = error instanceof Error ? error.message
      : typeof error === "object" && error !== null && "message" in error ? String(error.message) : String(error);
    showToast(t("module.home.toast.launch_failed", { message }), "error");
  } finally { submitting.value = false; }
}
</script>

<template>
  <div class="fixed-instance">
    <header class="home-widget__head">
      <h3 class="home-widget__title">{{ t(key + "heading") }}</h3>
      <button class="home-widget__action" type="button" @click="openAccountManager">
        <Users :size="14" aria-hidden="true" /><span>{{ t(key + "manage") }}</span>
      </button>
    </header>
    <CoSelect solid-down :model-value="instance" :options="instanceOptions" :disabled="busy || stopping || !instances.length"
      :placeholder="t(key + (instances.length ? 'instance' : 'missing'))" :label="t(key + 'instance')"
      @update:model-value="choose('instance', $event)" />
    <CoSelect :model-value="login" :options="accountOptions" :disabled="busy"
      :placeholder="t(key + 'account')" :label="t(key + 'account')" @update:model-value="choose('login', $event)" />
    <p v-if="notice" role="status">{{ notice }}</p>
    <CoButton v-if="running" variant="primary" :disabled="stopping" :aria-busy="stopping"
      @click="selected && onStopInstance(selected.name)">
      <Square :size="16" aria-hidden="true" />{{ t("module.home.stop") }}
    </CoButton>
    <CoButton v-else variant="primary" :disabled="!canStart" :aria-busy="submitting" @click="launch">
      <Play :size="16" aria-hidden="true" />{{ t(submitting ? "module.home.launching" : "module.home.play") }}
    </CoButton>
  </div>
</template>

<style scoped>
.fixed-instance { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--copper-space-2); }
.fixed-instance :deep(.co-select__caption) { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
.fixed-instance p { margin: 0; color: var(--copper-text-secondary); font-size: var(--copper-type-label); overflow-wrap: anywhere; }
</style>
