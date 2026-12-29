<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue';
import { useRoute } from 'vue-router';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { PackageOpen, ShieldAlert, Upload, X } from '@lucide/vue';
import { importsCancel, importsCommit, importsDrop, importsPending } from '../api/imports';
import { homeVersionsList, type VersionView } from '../api/home';
import { isKernelApiError } from '../api/core';
import { useSettings } from '../composables/useSettings';
import CoSelect from './ui/CoSelect.vue';
import { useKernelReady } from '../composables/useKernelReady';
import { showToast } from '../composables/useToast';
import { cancelImportPicking, dismissImportFailures, enqueueImports, importFailures, importPicking, importPickTimedOut, importQueue, retireImport, retryGlobalImport } from '../services/import-queue';
import { useImportText, useImportFailureText } from '../services/import-messages';
import { compareImportVersions } from '../services/import-version';
import { acquireModal, activeModalId, isModalActive } from '../services/modalCoordinator';
const text = useImportText();
const failureText = useImportFailureText();
let releaseModal: (() => void) | undefined;
const route = useRoute();
const settings = useSettings();
const { isKernelReady } = useKernelReady();
const current = computed(() => importQueue.value[0] ?? null);
const panel = ref<HTMLElement | null>(null);
const lockedInstance = computed(() => current.value?.context?.instance ?? '');
const waiting = computed(() => importPicking.value || importPickTimedOut.value);
const statusPanel = computed(() => !current.value && (waiting.value || importFailures.value.length > 0));
const modalOpen = computed(() => !!current.value || statusPanel.value);
watch(modalOpen, value => { if (value) { if (!releaseModal) releaseModal = acquireModal('global-import', 10); } else { releaseModal?.(); releaseModal = undefined; } }, { immediate: true });
watch(activeModalId, async id => { if (id === 'global-import') { await nextTick(); panel.value?.focus(); } });
const instances = ref<VersionView[]>([]);
const instance = ref('');
const loading = ref(false);
const busy = ref(false);
const conflict = ref(false);
const errorText = ref('');
const dragging = ref(false);
const kernelImportDisabled = computed(() => route.path === '/version-settings/mods' || route.path === '/version-settings/client');
const bepack = computed(() => current.value?.bepack);
const name = ref('');
const modulePackage = computed(() => current.value?.kind === 'module');
const unsupportedPackage = computed(() => current.value?.kind === 'llomd');
const versionChange = computed(() => {
  const value = current.value;
  if (!value?.installedVersion || !value.version) return text('versionUnknown');
  const comparison = compareImportVersions(value.version, value.installedVersion);
  return text(comparison === null ? 'versionUnknown' : comparison > 0 ? 'upgrade' : comparison < 0 ? 'downgrade' : 'reinstall');
});
const replacementRequired = computed(() => conflict.value || (modulePackage.value && !!current.value?.installedVersion));
const actionLabel = computed(() => text(busy.value ? 'working'
  : modulePackage.value ? (replacementRequired.value ? 'replaceExtension' : 'installExtension')
  : replacementRequired.value ? 'replaceContent' : 'commit'));
const lockedInstanceLabel = computed(() => {
  const locked = lockedInstance.value;
  if (!locked) return '';
  const found = instances.value.find(item => item.name === locked);
  return found ? instanceLabel(found) : locked;
});
function instanceLabel(item: VersionView): string {
  const source = item.source === "levilauncher" ? "LeviLauncher" : item.source === "bedrockboot" ? "BedrockBoot" : "";
  return `${item.display_name ?? item.name} — ${item.game_version}${source ? ` · ${source}` : ""}`;
}
/** 稳定错误码 → 用户可读原因；不再把英文原始异常直接抛给用户。 */
function describeError(error: unknown): string {
  if (isKernelApiError(error)) return failureText(error.context.code);
  return failureText(null);
}
const allowed = computed(() => !!current.value && !unsupportedPackage.value && !busy.value && !loading.value && (modulePackage.value || (bepack.value ? /^[A-Za-z0-9._-]{1,96}$/.test(name.value) : !!instance.value)));
let previousFocus: HTMLElement | null = null;
let disposed = false;
let pollBusy = false;
let timer: ReturnType<typeof setInterval> | undefined;
let offDrop: (() => void) | undefined;
async function loadInstances() {
  const ticket = current.value?.ticket;
  loading.value = true;
  try {
    const list = await homeVersionsList();
    if (current.value?.ticket !== ticket) return;
    instances.value = list;
    const locked = current.value?.context?.instance;
    if (locked) { instance.value = locked; return; }
    const queryName = typeof route.query.name === 'string' ? route.query.name : '';
    const preferred = list.some(item => item.name === queryName) ? queryName : settings.get<string>('launch.default_version', '');
    instance.value = list.some(item => item.name === preferred) ? preferred : '';
  } catch (error) {
    if (current.value?.ticket === ticket) {
      errorText.value = describeError(error);
      instance.value = current.value?.context?.instance ?? '';
    }
  }
  finally { if (current.value?.ticket === ticket) loading.value = false; }
}
watch(() => current.value?.ticket, async (ticket, oldTicket) => {
  conflict.value = false; errorText.value = ''; instance.value = ''; name.value = ''; loading.value = false;
  if (!ticket) { if (!activeModalId.value) previousFocus?.focus(); return; }
  if (!oldTicket) previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  await nextTick(); if (isModalActive('global-import')) panel.value?.focus();
  if (bepack.value) name.value = (current.value?.name ?? '').replace(/[^A-Za-z0-9._-]+/g, '-').replace(/^[.-]+|[.-]+$/g, '').slice(0, 90).replace(/[.-]+$/g, '') || 'BePack-' + bepack.value.gameVersion;
  else if (!modulePackage.value) await loadInstances();
});
watch(instance, () => { conflict.value = false; errorText.value = ''; });
async function cancel() {
  if (!current.value || busy.value) return;
  busy.value = true;
  try { const ticket = current.value.ticket; await importsCancel(ticket); retireImport(ticket); }
  catch (error) { errorText.value = describeError(error); }
  finally { busy.value = false; }
}
async function commit() {
  if (!current.value || !allowed.value) return;
  busy.value = true; errorText.value = '';
  try {
    const { ticket, nativeBackend } = current.value;
    // The explicitly labeled install/replace button authorizes only this ticket.
    await importsCommit(
      ticket,
      modulePackage.value ? null : bepack.value ? name.value : instance.value,
      replacementRequired.value,
      modulePackage.value || !!bepack.value?.runsCode,
    );
    retireImport(ticket); showToast(text(nativeBackend ? 'nativeSuccess' : 'success'), 'success');
  } catch (error) {
    errorText.value = describeError(error);
    if (isKernelApiError(error) && (error.kind === 'conflict' || error.context.code === 'conflict') && !bepack.value) conflict.value = true;
  } finally { busy.value = false; }
}
function keydown(event: KeyboardEvent) {
  if (!isModalActive('global-import')) return;
  if (event.key === 'Escape') {
    event.preventDefault(); event.stopPropagation();
    if (current.value) void cancel();
    else if (importPicking.value) cancelImportPicking();
    else dismissImportFailures();
    return;
  }
  if (event.key !== 'Tab') return;
  const nodes = panel.value?.querySelectorAll<HTMLElement>('button:not(:disabled),select:not(:disabled),input:not(:disabled),summary,[tabindex="0"]');
  if (!nodes?.length) { event.preventDefault(); return; }
  const first = nodes[0]!; const last = nodes[nodes.length - 1]!;
  if (event.shiftKey && (document.activeElement === first || document.activeElement === panel.value)) { event.preventDefault(); last.focus(); }
  else if (!event.shiftKey && (document.activeElement === last || document.activeElement === panel.value)) { event.preventDefault(); first.focus(); }
}
async function poll() {
  if (kernelImportDisabled.value || !isKernelReady.value || pollBusy || busy.value || importPickingActive()) return;
  pollBusy = true;
  try { const pending = await importsPending(); if (!disposed) enqueueImports(pending); }
  catch (error) {
    // Source inspection/copy failures need visible feedback; bridge outages stay in diagnostics.
    if (isKernelApiError(error) && !['ipc-unavailable', 'timeout'].includes(error.kind)) showToast(describeError(error), 'error');
  }
  finally { pollBusy = false; }
}
function importPickingActive() { return document.visibilityState === 'hidden'; }
const focus = () => { void poll(); };
onMounted(async () => {
  timer = setInterval(() => { void poll(); }, 1000);
  window.addEventListener('focus', focus); void poll();
  try {
    const off = await getCurrentWebview().onDragDropEvent(async ({ payload }) => {
      if (kernelImportDisabled.value) return;
      if (payload.type === 'over' || payload.type === 'enter') dragging.value = true;
      else dragging.value = false;
      if (payload.type === 'drop') {
        try { enqueueImports(await importsDrop(payload.paths)); }
        catch (error) { showToast(String(error), 'error'); }
      }
    });
    if (disposed) off(); else offDrop = off;
  } catch { /* Native file drops are unavailable in a plain browser. */ }
});
onUnmounted(() => { releaseModal?.(); disposed = true; if (timer) clearInterval(timer); offDrop?.(); window.removeEventListener('focus', focus); });
</script>
<template>
  <Teleport to="body">
    <div v-if="dragging && !kernelImportDisabled" class="import-drop" role="status"><Upload :size="32" />{{ text('drop') }}</div>
    <div v-if="isModalActive('global-import') && (current || statusPanel)" class="import-mask" @keydown="keydown">
      <section v-if="current" ref="panel" class="import-panel" role="dialog" aria-modal="true" aria-labelledby="global-import-title" :class="{ 'import-panel--extension': modulePackage }" tabindex="-1" :aria-busy="busy">
        <header><PackageOpen :size="24" /><h2 id="global-import-title">{{ text('title') }}</h2><button :disabled="busy" :aria-label="text('cancel')" @click="cancel"><X :size="18" /></button></header>
        <div class="import-body import-body--preview">
          <div class="import-identity"><PackageOpen :size="30" aria-hidden="true" /><div><p class="import-kind">{{ current.kind === 'llomd' ? text('llomd') : text(current.kind) }}</p><h3>{{ current.name }}</h3><p v-if="current.version" class="import-kind">{{ current.version }}</p></div></div>
          <dl v-if="!modulePackage"><dt>{{ text('filename') }}</dt><dd>{{ current.filename }}</dd></dl>
          <p v-if="unsupportedPackage" class="import-error" role="alert">{{ text('llomdNeedsWorkspace') }}</p>
          <template v-if="modulePackage">
            <div v-if="replacementRequired" class="import-warning">
              <strong>{{ versionChange }}</strong>
              <dl class="import-versions">
                <div><dt>{{ text('installed') }}</dt><dd>{{ current.installedVersion || text('unknown') }}</dd></div>
                <div><dt>{{ text('version') }}</dt><dd>{{ current.version || text('unknown') }}</dd></div>
              </dl>
              <p>{{ text(current.nativeBackend ? 'nativeReplacement' : 'replacement') }}</p>
            </div>
            <div v-if="!current.publisherVerified || current.nativeBackend" class="import-warning">
              <strong v-if="!current.publisherVerified"><ShieldAlert :size="18" aria-hidden="true" />{{ text('unsigned') }}</strong>
              <p>{{ text(current.nativeBackend ? 'nativeRisk' : 'risk') }}</p>
              <p v-if="current.nativeBackend && !replacementRequired">{{ text('nativeDisabled') }}</p>
            </div>
            <div class="import-permissions">
              <section>
                <h4>{{ text('permissions') }}</h4>
                <ul v-if="current.permissions.length"><li v-for="permission in current.permissions" :key="permission">{{ permission }}</li></ul>
                <p v-else>{{ text('noPermissions') }}</p>
              </section>
              <section v-if="current.nativeBackend">
                <h4>{{ text('nativeCapabilities') }}</h4>
                <ul v-if="current.nativeCapabilities?.length"><li v-for="capability in current.nativeCapabilities" :key="capability">{{ capability }}</li></ul>
                <p v-else>{{ text('nativeNone') }}</p>
              </section>
            </div>
            <details class="import-technical"><summary>{{ text('technical') }}</summary><dl><dt>{{ text('filename') }}</dt><dd>{{ current.filename }}</dd><template v-if="current.moduleId"><dt>ID</dt><dd>{{ current.moduleId }}</dd></template><template v-if="current.sha256"><dt>{{ text('hash') }}</dt><dd><code>{{ current.sha256 }}</code></dd></template></dl></details>
          </template>
          <template v-else-if="bepack">
            <dl>
              <dt>{{ text('gameVersion') }}</dt><dd>{{ bepack.gameVersion }}</dd>
              <template v-if="bepack.loaderVersion"><dt>{{ text('loader') }}</dt><dd>LeviLamina {{ bepack.loaderVersion }}</dd></template>
              <dt>{{ text('resourceCount') }}</dt><dd>{{ bepack.resources }}</dd>
              <dt>{{ text('overrides') }}</dt><dd>{{ bepack.overrides }}</dd>
            </dl>
            <label>{{ text('newInstance') }} <input v-model="name" type="text" maxlength="96" :disabled="busy" /></label>
            <div v-if="bepack.runsCode" class="import-warning"><p>{{ text('bepackRisk') }}</p></div>
          </template>
          <template v-else>
            <p v-if="lockedInstance" class="import-locked"><span>{{ text('lockedInstance') }}</span><strong>{{ lockedInstanceLabel }}</strong></p>
            <CoSelect v-else v-model="instance" :label="text('instance')" :placeholder="text('choose')" :options="instances.map(item => ({ value: item.name, label: instanceLabel(item) }))" :disabled="busy || loading" />
            <p v-if="loading" role="status">{{ text('loading') }}</p><p v-else-if="!instances.length">{{ text('noInstances') }} <button :disabled="busy" @click="loadInstances">{{ text('retryInstances') }}</button></p>
            <p v-if="current.kind === 'world'">{{ text('worldCopy') }}</p>
          </template>
          <div v-if="replacementRequired && !modulePackage" class="import-warning"><p>{{ text('conflict') }}</p></div>
          <div v-if="errorText" class="import-error" role="alert"><p>{{ text('failed') }}</p><p>{{ errorText }}</p></div>
        </div>
        <footer><span v-if="importQueue.length > 1">{{ text('next') }}: {{ importQueue.length - 1 }}</span><button :disabled="busy" @click="cancel">{{ text('cancel') }}</button><button class="import-primary" :disabled="!allowed" @click="commit"><Upload :size="16" />{{ actionLabel }}</button></footer>
      </section>
      <section v-else ref="panel" class="import-panel" role="dialog" aria-modal="true" aria-labelledby="import-status-title" tabindex="-1">
        <header><PackageOpen :size="24" /><h2 id="import-status-title">{{ text('title') }}</h2><button v-if="waiting" :aria-label="text('cancel')" @click="cancelImportPicking"><X :size="18" /></button></header>
        <div class="import-body">
          <p v-if="waiting" class="import-waiting" role="status">{{ importPickTimedOut ? text('waitTimedOut') : text('waiting') }}</p>
          <template v-else>
            <h3>{{ text('failureTitle') }}</h3>
            <ul class="import-failures">
              <li v-for="(failure, index) in importFailures" :key="`${failure.filename}-${failure.code}-${index}`">
                <strong>{{ failure.filename || text('unknown') }}</strong>
                <span>{{ failureText(failure.code) }}</span>
                <details v-if="failure.detail"><summary>{{ text('technical') }}</summary><code>{{ failure.detail }}</code></details>
              </li>
            </ul>
          </template>
        </div>
        <footer class="import-status-actions">
          <button v-if="!waiting" class="import-primary" @click="dismissImportFailures">{{ text('dismiss') }}</button>
          <button v-if="waiting && importPickTimedOut" class="import-primary" @click="retryGlobalImport"><Upload :size="16" />{{ text('retryPick') }}</button>
          <button v-if="waiting" @click="cancelImportPicking">{{ text('cancelWaiting') }}</button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>
<style scoped>
.import-mask,.import-drop { position:fixed; inset:0; z-index:1100; display:grid; place-items:center; padding:20px; background:rgb(0 0 0 / .3); backdrop-filter:blur(9px); }
.import-drop { z-index:1090; pointer-events:none; align-content:center; justify-items:center; gap:16px; color:var(--copper-text); font-size:18px; }
.import-panel { box-sizing:border-box; width:min(560px,100%); max-height:calc(100dvh - 24px); display:flex; flex-direction:column; overflow:hidden; padding:24px; background: var(--copper-material-popover); -webkit-backdrop-filter: var(--copper-material-popover-filter); backdrop-filter: var(--copper-material-popover-filter); color:var(--copper-text); border-radius:var(--copper-radius-card,16px); box-shadow:var(--copper-shadow-card); outline:none; }
.import-body { flex:1; min-height:0; overflow-y:auto; padding-right:4px; }
.import-body > :first-child { margin-top:0; }
.import-locked { display:flex; flex-direction:column; gap:4px; padding:12px; border-radius:10px; background:color-mix(in srgb,var(--copper-text) 5%,var(--copper-surface)); }
.import-locked span { color:var(--copper-text-secondary); font-size:12px; }
.import-waiting { padding:24px 0; text-align:center; color:var(--copper-text-secondary); }
.import-failures { list-style:none; margin:0; padding:0; display:flex; flex-direction:column; gap:10px; }
.import-failures li { display:flex; flex-direction:column; gap:4px; padding:12px; border-radius:10px; background:color-mix(in srgb,var(--copper-danger) 8%,var(--copper-surface)); }
.import-failures strong { overflow-wrap:anywhere; }
.import-failures span { color:var(--copper-text-secondary); line-height:1.5; }
.import-status-actions { justify-content:flex-end; }
header,footer { display:flex; align-items:center; gap:12px; flex:none; } h2 { flex:1; margin:0; font-size:19px; } h3 { font-size:22px; margin:8px 0 18px; overflow-wrap:anywhere; } h4 { margin-bottom:8px; } p { line-height:1.6; overflow-wrap:anywhere; } .import-kind,dt { color:var(--copper-text-secondary); font-size:12px; }
dl { display:grid; grid-template-columns:120px minmax(0,1fr); gap:10px; } dd { margin:0; overflow-wrap:anywhere; } label { display:flex; align-items:flex-start; gap:9px; line-height:1.6; } input { margin-top:5px; accent-color:var(--copper-accent); flex-shrink:0; } select { width:100%; box-sizing:border-box; margin-top:8px; background:var(--copper-bg); color:inherit; border:0; padding:11px; border-radius:8px; }
.import-warning,.import-error { margin-top:16px; padding:14px; background:color-mix(in srgb,var(--copper-accent) 9%,var(--copper-surface)); border-radius:10px; } .import-warning strong { display:flex; gap:8px; align-items:center; } .import-error { background:color-mix(in srgb,var(--copper-danger) 9%,var(--copper-surface)); } code { display:block; overflow-wrap:anywhere; margin-top:10px; font-size:11px; } details { margin-top:16px; }
footer { margin-top:22px; justify-content:flex-end; flex-wrap:wrap; } footer span { flex:1; color:var(--copper-text-secondary); font-size:12px; } button { display:inline-flex; align-items:center; justify-content:center; gap:8px; cursor:pointer; border:0; border-radius:var(--copper-radius-control); padding:10px 14px; color:inherit; background:color-mix(in srgb,var(--copper-text) 7%,var(--copper-surface)); } button:hover { background:color-mix(in srgb,var(--copper-accent) 16%,var(--copper-surface)); } button:disabled { opacity:.45; cursor:default; } .import-primary { background:var(--copper-accent); color:var(--copper-accent-foreground); } :is(button,input,select,summary):focus-visible { outline:2px solid var(--copper-accent); outline-offset:3px; }
.import-mask { box-sizing: border-box; grid-template: minmax(0,1fr) / minmax(0,1fr); padding: max(16px,env(safe-area-inset-top)) max(16px,env(safe-area-inset-right)) max(16px,env(safe-area-inset-bottom)) max(16px,env(safe-area-inset-left)); }
.import-panel { max-height: 100%; min-width: 0; min-height: 0; width: min(600px,100%); }
.import-body { overscroll-behavior: contain; min-width: 0; }
.import-body--preview { display: grid; align-content: start; gap: var(--copper-space-3); padding: 2px; }
.import-body--preview > :is(.import-warning, .import-error, details) { margin-top: 0; }
.import-panel--extension h4 { margin: 0; }
.import-versions { grid-template-columns: repeat(2, minmax(0, 1fr)); margin-block: var(--copper-space-2); }
.import-versions dd { font-weight: var(--copper-weight-semibold); }
.import-permissions { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 210px), 1fr)); gap: var(--copper-space-2); }
.import-permissions section, .import-technical {
  min-width: 0;
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-control);
  background: var(--copper-material-inset, var(--copper-surface-2));
}
.import-permissions section { display: grid; align-content: start; gap: var(--copper-space-2); }
.import-permissions ul { list-style: none; display: flex; flex-wrap: wrap; gap: 6px; }
.import-permissions li {
  min-width: 0;
  padding: 3px 8px;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-material-control);
  overflow-wrap: anywhere;
}
.import-technical[open] dl { margin-top: var(--copper-space-2); }
.import-identity { display: grid; grid-template-columns: auto minmax(0,1fr); gap: 14px; align-items: center; background: var(--copper-surface-2); border-radius: var(--copper-radius-control); padding: 12px; }
.import-identity svg { color: var(--copper-accent-text); }
.import-identity :is(h3,p) { margin: 0; }
header { margin-bottom: 12px; }
footer { margin-top: 12px; }
footer button { max-width: 100%; white-space: normal; overflow-wrap: anywhere; }
@media (max-width:600px), (max-height:460px) {
  .import-mask { place-items: end center; padding: env(safe-area-inset-top) env(safe-area-inset-right) 0 env(safe-area-inset-left); }
  .import-panel { width: min(680px,100%); padding: 12px 14px max(12px,env(safe-area-inset-bottom)); border-radius: var(--copper-radius-card,16px) var(--copper-radius-card,16px) 0 0; }
  dl { grid-template-columns: 1fr; gap: 4px; } dd { margin-bottom: 6px; }
  .import-versions { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  header button,footer button { min-height: 44px; }
}
@media (max-width:340px) { footer { gap: 6px; } footer button { flex: 1 1 auto; } }
@media(prefers-reduced-motion:reduce) { .import-mask,.import-drop { backdrop-filter:none; } }
</style>
