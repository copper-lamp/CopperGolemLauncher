<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { Gamepad2, Play, UserRound, Users } from "@lucide/vue";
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

const props = defineProps<{ versions: VersionView[] }>();
const { t } = useI18n();
const key = "module.home.widget.fixed.";
const settings = useSettings();
const { accounts, loginWaiting, beginWamSignIn, removeAccount } = useAccount();
const managing = ref(false);
const removing = ref(false);
const confirmId = ref("");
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
const instances = computed(() => props.versions.filter(v => !v.is_android));
const instanceOptions = computed(() => instances.value.map(v => ({
  value: identity(v), label: v.name, image: v.logo_data_url, icon: v.logo_data_url ? undefined : Gamepad2,
})));
const selected = computed(() => instances.value.find(v => identity(v) === instance.value));
const accountOptions = computed(() => [
  { value: "system", label: t(key + "system"), icon: UserRound },
  ...accounts.value.map(a => ({ value: `account:${a.id}`, label: a.gamertag, icon: UserRound })),
]);
const removingAccount = computed(() => accounts.value.find(a => a.id === confirmId.value));
const busy = computed(() => submitting.value || loginWaiting.value || removing.value || !settings.snapshotReady.value);
const notice = computed(() => {
  const v = selected.value;
  if (login.value && login.value !== "system") {
    return t(key + (accountOptions.value.some(o => o.value === login.value) ? "limited" : "removed"));
  }
  if (!v) return instance.value ? t(key + "gone") : "";
  if (v.compatibility && !v.compatibility.capabilities.launch) return t(key + "unavailable");
  if (isInstanceRunning(v.name)) return t(key + "running");
  if (isInstanceOccupied(v.name) || isSessionBusy(v.name)) return t(key + "wait");
  return "";
});
const canStart = computed(() => !busy.value && !!selected.value && login.value === "system" && !notice.value);

async function launch() {
  const version = selected.value;
  if (!canStart.value || !version) return;
  submitting.value = true;
  try {
    if (!await ensureGamePrerequisites(version.name)) return;
    if (selected.value !== version || login.value !== "system" || notice.value) return;
    await homeLaunch(version.name);
    await refreshRunningInstances();
  } catch (error) {
    showToast(t("module.home.toast.launch_failed", { message: String(error) }), "error");
  } finally { submitting.value = false; }
}
async function remove() {
  const account = removingAccount.value;
  if (!account || busy.value) return;
  removing.value = true;
  try {
    await removeAccount(account.id);
    if (!accounts.value.some(a => a.id === account.id) && login.value === `account:${account.id}`) choose("login", "");
  } finally { removing.value = false; confirmId.value = ""; }
}
</script>

<template>
  <div class="fixed-instance">
    <header class="home-widget__head">
      <h3 class="home-widget__title">{{ t(key + "heading") }}</h3>
      <button class="home-widget__action" type="button" :aria-expanded="managing" @click="managing = !managing; confirmId = ''">
        <Users :size="14" aria-hidden="true" /><span>{{ t(key + "manage") }}</span>
      </button>
    </header>
    <div v-if="managing" class="fixed-instance__accounts">
      <CoButton size="sm" :disabled="busy" @click="beginWamSignIn">{{ t(key + "add") }}</CoButton>
      <div v-for="a in accounts" :key="a.id" class="fixed-instance__row">
        <span :title="a.gamertag">{{ a.gamertag }}</span>
        <CoButton size="sm" variant="ghost" :disabled="busy" @click="confirmId = a.id">{{ t(key + "remove") }}</CoButton>
      </div>
      <template v-if="removingAccount">
        <p role="alert">{{ t(key + "confirm", { name: removingAccount.gamertag }) }}</p>
        <div class="fixed-instance__row">
          <CoButton size="sm" :disabled="busy" @click="confirmId = ''">{{ t(key + "cancel") }}</CoButton>
          <CoButton size="sm" variant="danger" :disabled="busy" @click="remove">{{ t(key + "remove") }}</CoButton>
        </div>
      </template>
    </div>
    <CoSelect :model-value="instance" :options="instanceOptions" :disabled="busy || !instances.length"
      :placeholder="t(key + (instances.length ? 'instance' : 'missing'))" :label="t(key + 'instance')"
      @update:model-value="choose('instance', $event)" />
    <CoSelect :model-value="login" :options="accountOptions" :disabled="busy"
      :placeholder="t(key + 'account')" :label="t(key + 'account')" @update:model-value="choose('login', $event)" />
    <p v-if="notice" role="status">{{ notice }}</p>
    <CoButton variant="primary" :disabled="!canStart" :aria-busy="submitting" @click="launch">
      <Play :size="16" aria-hidden="true" />{{ t(submitting ? "module.home.launching" : "module.home.play") }}
    </CoButton>
  </div>
</template>

<style scoped>
.fixed-instance, .fixed-instance__accounts { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--copper-space-2); }
.fixed-instance :deep(.co-select__caption) { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
.fixed-instance__accounts { padding: var(--copper-space-2); background: var(--copper-material-control); border-radius: var(--copper-radius-control); }
.fixed-instance__row { display: flex; align-items: center; justify-content: space-between; gap: var(--copper-space-2); }
.fixed-instance__row span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.fixed-instance p { margin: 0; color: var(--copper-text-secondary); font-size: var(--copper-type-label); overflow-wrap: anywhere; }
</style>
