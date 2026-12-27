<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { Check, CircleCheck, Copy, ExternalLink, Link, LogIn, Plus, RotateCw, ShieldCheck, Trash2, UserRound, X } from "@lucide/vue";
import { call } from "../api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { accountList, accountRemove, accountWamSignIn } from "../api/account";
import { useAccount } from "../composables/useAccount";
import { useI18n } from "../i18n";
import CoButton from "./ui/CoButton.vue";

type System = { state: "found" | "missing" | "unavailable"; gamertag?: string; xuid?: string; avatar_url?: string };
type LicenseState = "authorized" | "denied" | "trial" | "device_full";
const channels = ["release", "preview"] as const;
type StoreStatus = Record<typeof channels[number], LicenseState | null> & { login_required: boolean };
type RetryIssue = { channel: typeof channels[number] | null; reason: string };
type RetryResult = { status: StoreStatus | null; issues: RetryIssue[] };
type Row = { id: string | null; name: string; avatar?: string | null; reauth?: boolean };
type DisplayCache = { id: string | null; name: string; source?: string; image?: string; systemXuid?: string };
const cacheKey = "copper.windows.lastSelectedAccount.v1";
function readDisplayCache(): DisplayCache | null {
  try {
    const raw = localStorage.getItem(cacheKey);
    if (!raw || raw.length > 360_000) return null;
    const c = JSON.parse(raw) as DisplayCache;
    if (!c || (c.id !== null && typeof c.id !== "string") || typeof c.name !== "string" || !c.name || c.name.length > 256) return null;
    if (typeof c.image !== "string" || !/^data:image\/(png|jpeg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(c.image)) delete c.image;
    return c;
  } catch { return null; }
}
const displayCache = ref(readDisplayCache());
const accountsReady = ref(false);
const { t } = useI18n();
const a = useAccount();
const key = (s: string) => `account.windows.${s}`;
const trigger = ref<HTMLButtonElement>();
const panel = ref<HTMLElement>();
const loginClose = ref<HTMLButtonElement>();
let opener: HTMLElement | undefined;
const opened = ref(false);
const system = ref<System>();
const selection = ref<string | null>(null);
const saved = ref<Awaited<ReturnType<typeof accountList>>>([]);
const brokenAvatars = ref(new Set<string>());
const accountError = ref("");
const storeFeedback = ref("");
const store = ref<StoreStatus | null>();
const statusBusy = ref(false);
const retryBusy = ref(false);
const retryIssues = ref<RetryIssue[]>([]);
const deviceLinkFailed = ref(false);
const deviceLink = "https://account.microsoft.com/devices/content";
const pendingChannels = computed(() => store.value ? channels.filter(channel => store.value![channel] !== "authorized") : []);
const storeNotices = computed(() => {
  const notices = retryIssues.value.map(issue => t(key("retry_" + issue.reason), {
    versions: issue.channel ? t(key(issue.channel)) : pendingChannels.value.map(channel => t(key(channel))).join(" / "),
  }));
  if (!store.value) return notices;
  const groups = new Map<string, string[]>();
  for (const channel of pendingChannels.value) {
    const state = store.value[channel];
    if (!state && retryIssues.value.length) continue;
    const group = state === "device_full" ? "device_full" : state ? "no_full_license" : "pending";
    groups.set(group, [...(groups.get(group) ?? []), t(key(channel))]);
  }
  for (const [group, labels] of groups) notices.push(t(key("retry_" + group), { versions: labels.join(" / ") }));
  return notices;
});
const hasFullDeviceGroup = computed(() => pendingChannels.value.some(channel => store.value?.[channel] === "device_full"));
const needsStoreSignIn = computed(() => retryIssues.value.some(issue => issue.reason === "interaction"));
const loginError = ref("");
const pendingRemove = ref<Row>();
const busy = ref(false);
const storeBusy = ref(false);
const loginOpen = ref(false);
const loginStarting = ref(false);
const loginFinished = ref(false);
const requestClose = ref(false);
const copied = ref<"code" | "link" | null>(null);
const loginAccount = ref<string>();

const rows = computed<Row[]>(() => {
  const xuid = system.value?.xuid;
  const duplicate = xuid ? saved.value.find(row => row.xuid === xuid) : undefined;
  const seen = new Set(xuid ? [xuid] : []);
  const list: Row[] = [{ id: null, name: system.value?.gamertag || t(key("system")),
    avatar: system.value?.avatar_url || duplicate?.avatar_url }];
  for (const account of saved.value) {
    if (account.xuid && seen.has(account.xuid)) continue;
    if (account.xuid) seen.add(account.xuid);
    list.push({ id: account.id, name: account.gamertag, avatar: account.avatar_url,
      reauth: Boolean(account.needs_login && account.xuid) });
  }
  return list;
});
const selected = computed(() => rows.value.find(row => row.id === selection.value) ?? rows.value[0]!);
const titleAccount = computed<Row>(() => {
  const live = selected.value;
  const cached = displayCache.value;
  if (!cached) return live;
  if (!accountsReady.value || (live.id === null && selection.value === null && cached.id === null
    && (!system.value || system.value.state === "unavailable"))) {
    return { id: cached.id, name: cached.name, avatar: cached.image };
  }
  const avatarMatches = live.id === cached.id && live.avatar === cached.source
    && (live.id !== null || system.value?.xuid === cached.systemXuid);
  return { ...live, avatar: avatarMatches ? cached.image || live.avatar : live.avatar };
});
function saveDisplayCache(c: DisplayCache | null) {
  displayCache.value = c;
  try { if (c) localStorage.setItem(cacheKey, JSON.stringify(c)); else localStorage.removeItem(cacheKey); } catch { /* display cache only */ }
}
let displayUpdate = 0;
watch([selected, accountsReady, system], async ([row, ready, systemAccount]) => {
  const revision = ++displayUpdate;
  if (!ready) return;
  if (row.id === null && (!systemAccount || systemAccount.state === "unavailable")) {
    if (displayCache.value?.id != null) saveDisplayCache(null);
    return;
  }
  if (row.id === null && systemAccount?.state !== "found") { saveDisplayCache(null); return; }
  const source = row.avatar || undefined;
  const systemXuid = row.id === null ? systemAccount?.xuid : undefined;
  const old = displayCache.value;
  const same = old?.id === row.id && old.source === source && old.systemXuid === systemXuid;
  const cached = { id: row.id, name: row.name, source, systemXuid, image: same ? old?.image : undefined };
  saveDisplayCache(cached);
  if (!source || cached.image) return;
  try {
    const image = await call<string | null>("account_windows_avatar_preview", { url: source });
    if (image && revision === displayUpdate) saveDisplayCache({ ...cached, image });
  } catch { /* keep the name and let the normal image URL render */ }
});
function hasAvatar(row: Row) { return row.avatar && !brokenAvatars.value.has(row.avatar); }
function markBroken(row: Row) { if (row.avatar) brokenAvatars.value.add(row.avatar); }
async function reloadAccounts() {
  try {
    const [accounts, active] = await Promise.all([accountList(), call<string | null>("account_windows_xbox_selection")]);
    saved.value = accounts; selection.value = active; accountsReady.value = true; accountError.value = "";
  } catch { accountError.value = "account_read_failed"; }
}
async function probe() {
  try { system.value = await call<System>("account_windows_system_probe"); }
  catch { system.value = { state: "unavailable" }; }
}
async function toggle() {
  if (opened.value) { close(); return; }
  opened.value = true;
  brokenAvatars.value.clear();
  void Promise.all([reloadAccounts(), probe(), refreshStore()]);
  await nextTick(); panel.value?.focus();
}
function close() {
  if (loginOpen.value) { void stopLogin(); return; }
  if (pendingRemove.value) { pendingRemove.value = undefined; return; }
  opened.value = false;
  trigger.value?.focus();
}
async function select(row: Row) {
  if (busy.value || row.id === selected.value.id) return;
  busy.value = true; accountError.value = "";
  try {
    await call("account_windows_select_xbox", { accountId: row.id });
    selection.value = row.id;
  } catch { accountError.value = "account_write_failed"; }
  finally { busy.value = false; }
}
async function remove() {
  const id = pendingRemove.value?.id;
  if (!id || busy.value) return;
  busy.value = true;
  try { await accountRemove(id); pendingRemove.value = undefined; await reloadAccounts(); }
  catch { accountError.value = "account_write_failed"; }
  finally { busy.value = false; }
}
async function add(accountId?: string) {
  if (loginStarting.value || storeBusy.value || retryBusy.value) return;
  loginStarting.value = true; loginFinished.value = false; requestClose.value = false;
  if (!loginOpen.value) opener = document.activeElement instanceof HTMLElement ? document.activeElement : undefined;
  loginAccount.value = accountId; loginOpen.value = true; loginError.value = ""; copied.value = null;
  await nextTick();
  loginClose.value?.focus();
  try { await a.startDeviceLogin(accountId); }
  finally { loginStarting.value = false; if (requestClose.value) void stopLogin(); }
}
async function stopLogin() {
  if (loginStarting.value) { requestClose.value = true; return; }
  loginOpen.value = false;
  if (a.loginWaiting.value) await a.cancelLogin(); else a.dismissLogin();
  await reloadAccounts();
  await nextTick();
  if (opener?.isConnected) opener.focus(); else panel.value?.focus();
  opener = undefined;
}
async function copyDevice(part: "code" | "link") {
  const code = a.deviceCode.value;
  if (!code) return;
  try {
    await navigator.clipboard.writeText(part === "code" ? code.user_code : code.verification_uri);
    copied.value = part; loginError.value = "";
  } catch { loginError.value = part === "code" ? "copy_failed" : "copy_link_failed"; }
}
async function refreshStore() {
  if (statusBusy.value || retryBusy.value) return;
  statusBusy.value = true; storeFeedback.value = "";
  try { store.value = await call<StoreStatus | null>("account_windows_store_status"); }
  catch { storeFeedback.value = "store_status_failed"; }
  finally { statusBusy.value = false; }
}
async function retryStore() {
  if (retryBusy.value || storeBusy.value || statusBusy.value || !pendingChannels.value.length) return;
  retryBusy.value = true; retryIssues.value = []; storeFeedback.value = "";
  try {
    const result = await call<RetryResult>("account_windows_retry_store");
    store.value = result.status; retryIssues.value = result.issues;
  } catch { retryIssues.value = [{ channel: null, reason: "transient" }]; }
  finally { retryBusy.value = false; }
}
async function openDeviceLink() {
  try { await openUrl(deviceLink); deviceLinkFailed.value = false; }
  catch { deviceLinkFailed.value = true; }
}
async function loginStore() {
  if (storeBusy.value || loginOpen.value || retryBusy.value) return;
  storeBusy.value = true; storeFeedback.value = "";
  try {
    await accountWamSignIn();
    retryIssues.value = [];
    await Promise.all([reloadAccounts(), probe(), refreshStore()]);
  } catch (error) {
    const message = typeof error === "object" && error !== null && "message" in error ? String(error.message) : String(error);
    storeFeedback.value = message.includes("已取消") ? "cancelled" : "picker_failed";
  } finally { storeBusy.value = false; }
}
watch(a.loginState, state => {
  if (loginOpen.value && state === "done") {
    loginFinished.value = true;
    const id = a.loginAccountId.value;
    void (async () => {
      await reloadAccounts();
      const target = saved.value.find(row => row.id === id);
      if (!target) return;
      const row = rows.value.find(row => row.id === target.id) ?? rows.value[0];
      if (row) await select(row);
    })();
  }
});
watch(a.account, () => { if (opened.value && !storeBusy.value) void refreshStore(); });
function openFromWidget() { if (!opened.value) void toggle(); else panel.value?.focus(); }
onMounted(() => {
  window.addEventListener("copper:open-windows-accounts", openFromWidget);
  void Promise.all([reloadAccounts(), probe()]);
});
onBeforeUnmount(() => {
  window.removeEventListener("copper:open-windows-accounts", openFromWidget);
  if (loginOpen.value) void stopLogin();
});
</script>

<template>
  <div class="win-account" @keydown.esc.stop.prevent="close">
    <button ref="trigger" type="button" class="win-account__trigger" :aria-expanded="opened" :aria-label="t(key('title'))" @click="toggle">
      <span class="win-account__avatar win-account__avatar--small">
        <img v-if="hasAvatar(titleAccount)" :src="titleAccount.avatar!" alt="" referrerpolicy="no-referrer" @error="markBroken(titleAccount)" />
        <UserRound v-else :size="14" aria-hidden="true" />
      </span>
      <span class="win-account__name">{{ titleAccount.name }}</span>
    </button>
    <div v-if="opened" ref="panel" class="win-account__panel" tabindex="-1" :aria-label="t(key('title'))">
      <section class="win-account__section" aria-labelledby="windows-xbox-heading">
        <header class="win-account__heading"><h2 id="windows-xbox-heading">{{ t(key("title")) }}</h2><button class="win-account__icon" type="button" :aria-label="t(key('close'))" @click="close"><X :size="16" /></button></header>
        <ul class="win-account__list">
          <li v-for="row in rows" :key="row.id ?? 'system'" class="win-account__row" :class="{ 'is-selected': selected.id === row.id }">
            <button class="win-account__identity" type="button" :aria-pressed="selected.id === row.id" :disabled="busy" @click="select(row)">
              <span class="win-account__avatar">
                <img v-if="hasAvatar(row)" :src="row.avatar!" alt="" referrerpolicy="no-referrer" @error="markBroken(row)" />
                <UserRound v-else :size="18" aria-hidden="true" />
              </span>
              <span class="win-account__name" :title="row.name">{{ row.name }}</span>
            </button>
            <div v-if="row.id" class="win-account__row-actions">
              <button v-if="row.reauth" type="button" class="win-account__icon" :title="t(key('reauth'))" :aria-label="t(key('reauth'))" :disabled="busy || loginOpen || storeBusy" @click="add(row.id)"><RotateCw :size="16" /></button>
              <button type="button" class="win-account__icon win-account__remove" :title="t(key('remove'))" :aria-label="t(key('remove'))" :disabled="busy || loginOpen || storeBusy" @click="pendingRemove = row"><Trash2 :size="16" /></button>
            </div>
          </li>
        </ul>
        <div v-if="pendingRemove" class="win-account__notice">
          <p>{{ t(key("remove_confirm"), { name: pendingRemove.name }) }}</p>
          <div class="win-account__actions"><CoButton size="sm" variant="danger" :disabled="busy" @click="remove">{{ t(key("remove")) }}</CoButton><CoButton size="sm" @click="pendingRemove = undefined">{{ t(key("cancel")) }}</CoButton></div>
        </div>
        <div v-if="accountError" class="win-account__notice" role="alert"><p>{{ t(key(accountError)) }}</p><CoButton size="sm" @click="reloadAccounts">{{ t(key("retry")) }}</CoButton></div>
        <CoButton v-if="!loginOpen" class="win-account__action" variant="primary" :disabled="busy || storeBusy || retryBusy" @click="add()"><Plus :size="17" />{{ t(key("add")) }}</CoButton>
        <div v-if="loginOpen" class="win-account__login" aria-labelledby="windows-device-heading">
      <header class="win-account__heading"><h3 id="windows-device-heading">{{ t(key(loginAccount ? "reauth" : "add_xbox")) }}</h3><button class="win-account__icon" type="button" ref="loginClose" :aria-label="t(key('close'))" @click="stopLogin"><X :size="16" /></button></header>
      <div class="win-account__device-body">
        <template v-if="loginFinished"><p role="status">{{ t(key("added")) }}</p><CoButton variant="primary" @click="stopLogin">{{ t(key("done")) }}</CoButton></template>
        <template v-else-if="loginStarting"><p role="status">{{ t(key("loading")) }}</p></template>
        <template v-else-if="a.loginPhase.value === 'failed'"><p role="alert">{{ t(a.loginErrorCode.value ? `account.login_error_${a.loginErrorCode.value}` : key("login_failed")) }}</p><CoButton variant="primary" @click="add(loginAccount)">{{ t(key("new_code")) }}</CoButton></template>
        <template v-else-if="a.deviceCode.value">
          <p class="win-account__device-hint">{{ t(key("device_hint")) }}</p>
          <div class="win-account__code-line">
            <code class="win-account__code">{{ a.deviceCode.value.user_code }}</code>
            <button class="win-account__icon" type="button" :title="t(key('copy'))" :aria-label="t(key('copy'))" @click="copyDevice('code')"><Check v-if="copied === 'code'" :size="17" /><Copy v-else :size="17" /></button>
          </div>
          <p class="win-account__device-hint" role="status">{{ t(key(copied ? (copied === "code" ? "copied" : "link_copied") : (a.loginState.value === "authorized" ? "verifying" : "waiting_browser"))) }}</p>
          <CoButton class="win-account__action" variant="primary" @click="a.openLoginPage(false)"><ExternalLink :size="16" />{{ t(key("prefill")) }}</CoButton>
          <CoButton variant="ghost" size="sm" @click="copyDevice('link')"><Link :size="14" />{{ t(key("copy_link")) }}</CoButton>
          <p v-if="loginError" class="win-account__feedback" role="alert">{{ t(key(loginError)) }} <span v-if="loginError === 'copy_link_failed'" class="win-account__manual-url">{{ a.deviceCode.value.verification_uri }}</span></p>
        </template>
        <p v-else role="status">{{ t(key("loading")) }}</p>
      </div>
        </div>
      </section>
      <section class="win-account__section win-account__store" aria-labelledby="windows-store-heading">
        <header class="win-account__heading">
          <h2 id="windows-store-heading"><ShieldCheck :size="16" aria-hidden="true" />{{ t(key("store")) }}</h2>
          <button v-if="storeFeedback === 'store_status_failed'" class="win-account__icon" type="button" :title="t(key('refresh_status'))" :aria-label="t(key('refresh_status'))" :disabled="statusBusy" @click="refreshStore"><RotateCw :size="15" /></button>
        </header>
        <dl v-if="store" class="win-account__statuses" :aria-busy="statusBusy">
          <div v-for="channel in channels" :key="channel" class="win-account__status-row">
            <dt>{{ t(key(channel)) }}</dt>
            <dd :class="{ 'is-authorized': store[channel] === 'authorized' }"><CircleCheck v-if="store[channel] === 'authorized'" :size="14" aria-hidden="true" />{{ t(key(`status_${store[channel] ?? 'unknown'}`)) }}</dd>
          </div>
        </dl>
        <CoButton v-if="store === null || storeBusy || (store?.login_required && pendingChannels.length)" class="win-account__action" :disabled="storeBusy || loginOpen" @click="loginStore"><LogIn :size="17" />{{ t(storeBusy ? key("checking") : "account.login") }}</CoButton>
        <p v-else-if="statusBusy" class="win-account__feedback" role="status">{{ t(key("loading")) }}</p>
        <div v-if="pendingChannels.length || retryIssues.length" class="win-account__store-help" aria-live="polite">
          <p v-for="notice in storeNotices" :key="notice" class="win-account__feedback">{{ notice }}</p>
          <div v-if="pendingChannels.length && !store?.login_required" class="win-account__store-actions">
            <CoButton size="sm" :disabled="retryBusy || statusBusy || storeBusy || loginOpen" @click="retryStore"><RotateCw :size="15" aria-hidden="true" />{{ t(key(retryBusy ? "retry_working" : "retry_authorization")) }}</CoButton>
            <CoButton v-if="hasFullDeviceGroup" size="sm" variant="ghost" @click="openDeviceLink"><ExternalLink :size="14" aria-hidden="true" />{{ t(key("device_page")) }}</CoButton>
            <CoButton v-if="needsStoreSignIn" size="sm" variant="ghost" :disabled="storeBusy || retryBusy" @click="loginStore">{{ t(key("reauth")) }}</CoButton>
          </div>
          <p v-if="deviceLinkFailed && hasFullDeviceGroup" class="win-account__feedback" role="alert">{{ t(key("open_failed")) }} <span class="win-account__manual-url">{{ deviceLink }}</span></p>
        </div>
        <p v-if="storeFeedback" class="win-account__feedback" role="status">{{ t(key(storeFeedback)) }}</p>
      </section>
    </div>

  </div>
</template>

<style scoped>
.win-account { position: relative; min-width: 0; -webkit-app-region: no-drag; }
.win-account__trigger, .win-account__identity, .win-account__icon { display: flex; align-items: center; color: inherit; background: transparent; border: 0; cursor: pointer; }
.win-account__trigger { max-width: 170px; gap: 8px; padding: 5px 9px; border-radius: var(--copper-radius-control); }
.win-account__trigger:hover, .win-account__icon:hover { background: var(--copper-surface-3); }
.win-account__panel { position: absolute; inset-inline-end: 0; top: calc(100% + 8px); z-index: 100; width: min(320px, 90vw); max-height: calc(100vh - 72px); overflow: auto; display: grid; gap: 12px; padding: 12px; border-radius: 16px; background: var(--copper-surface); color: var(--copper-text); box-shadow: var(--copper-shadow-popover, 0 12px 36px rgb(0 0 0 / .28)); }
.win-account__section { display: grid; gap: 9px; min-width: 0; }
.win-account h2 { margin: 1px 4px; font-size: 14px; font-weight: 650; }
.win-account__list { display: grid; gap: 3px; padding: 0; margin: 0; list-style: none; }
.win-account__row { position: relative; display: flex; align-items: center; min-height: 48px; border-radius: 9px; }
.win-account__row:not(.is-selected):hover { background: color-mix(in srgb, var(--copper-text) 4%, transparent); }
.win-account__row.is-selected { background: color-mix(in srgb, var(--copper-text) 8%, transparent); }
.win-account__identity { flex: 1; min-width: 0; align-self: stretch; gap: 10px; padding: 6px 9px; text-align: start; border-radius: inherit; font: inherit; }
.win-account__avatar { flex: none; display: grid; place-items: center; inline-size: 34px; block-size: 34px; overflow: hidden; border-radius: 50%; background: var(--copper-surface-3); color: var(--copper-text-secondary); }
.win-account__avatar--small { inline-size: 24px; block-size: 24px; }
.win-account__avatar img { width: 100%; height: 100%; object-fit: cover; }
.win-account__name { min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; font-size: 13px; font-weight: 550; }
.win-account__row-actions { display: flex; flex: none; gap: 2px; margin-inline-end: 5px; }
.win-account__icon { display: grid; place-items: center; inline-size: 30px; block-size: 30px; border-radius: 8px; color: var(--copper-text-secondary); }
.win-account__remove { opacity: 0; pointer-events: none; }
.win-account__row:hover .win-account__remove, .win-account__remove:focus-visible { opacity: 1; pointer-events: auto; }
.win-account__remove:hover { color: var(--copper-danger); }
.win-account button:focus-visible { outline: 2px solid var(--copper-accent); outline-offset: -2px; }
.win-account button:disabled { opacity: .55; cursor: default; }
.win-account__remove:disabled:not(:focus-visible) { opacity: 0; }
.win-account__action { width: 100%; }
.win-account__heading, .win-account__actions { display: flex; justify-content: space-between; align-items: center; gap: 6px; }
.win-account__store { padding-top: 4px; gap: 5px; }
.win-account__heading h2 { display: flex; align-items: center; gap: 7px; }
.win-account__heading h2 svg { color: var(--copper-accent); }
.win-account__notice { padding: 9px; border-radius: 10px; background: var(--copper-surface-2); font-size: 13px; }
.win-account__statuses { display: grid; gap: 0; margin: 0; padding: 0 4px; }
.win-account__status-row { display: flex; justify-content: space-between; align-items: center; gap: 10px; min-height: 30px; font-size: 13px; }
.win-account__status-row dd { display: flex; align-items: center; gap: 5px; margin: 0; color: var(--copper-text-secondary); }
.win-account__status-row .is-authorized { color: var(--copper-success); }
.win-account__login { min-width: 0; padding: 4px; }
.win-account__login h3 { margin: 0; font-size: 16px; }
.win-account__device-body { display: grid; justify-items: center; gap: 12px; padding-top: 12px; text-align: center; font-size: 13px; }
.win-account p { margin: 0; }
.win-account__code-line { display: flex; align-items: center; gap: 9px; }
.win-account__code { user-select: text; font-family: ui-monospace, monospace; font-size: clamp(24px, 8vw, 32px); font-weight: 700; letter-spacing: .07em; }
.win-account__device-hint, .win-account__feedback { font-size: 12px; color: var(--copper-text-secondary); overflow-wrap: anywhere; }
.win-account__manual-url { user-select: text; }
.win-account__store-help { display: grid; gap: 7px; padding: 4px 4px 1px; }
.win-account__store-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
</style>
