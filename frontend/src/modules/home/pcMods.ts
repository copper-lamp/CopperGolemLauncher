import { computed, reactive, ref, shallowReactive, watch } from 'vue';
import { listen } from '@tauri-apps/api/event';
import { pcModsApply, pcModsPlan, pcModsUpdates, type ModView, type PcModEntry, type PcModPlan } from '../../api/home';
import { isKernelApiError } from '../../api/core';
import { t } from '../../i18n';

const ttl = 15 * 60_000;
const states = shallowReactive(new Map<string, ReturnType<typeof newState>>());
function newState() {
  return reactive({
    snapshot: '', generation: 0, checked: 0, checking: false, expired: false,
    expires: undefined as number | undefined,
    staleKeys: new Set<string>(), entries: new Map<string, PcModEntry>(), status: 'pending',
    phase: '' as '' | 'planning' | 'queued' | 'running' | 'success' | 'error',
    reason: '', checkReason: '', allowPrerelease: false,
  });
}
function forName(name: string) {
  let state = states.get(name);
  if (!state) {
    state = newState();
    if (name) states.set(name, state);
  }
  return state;
}

type State = ReturnType<typeof newState>;

/** Read a badge without scanning or triggering network from the instance entry. */
export function cachedPcModCount(name: string, environment: string) {
  const state = states.get(name);
  if (!state || state.expired || state.status === 'blocked' || Date.now() - state.checked >= ttl) return 0;
  if (!state.snapshot.startsWith(`[${JSON.stringify(environment)},`)) return 0;
  return [...state.entries.values()].filter(entry => entry.status === 'available' && !state.staleKeys.has(entry.key)).length;
}
function applying(state: State) {
  return state.phase === 'queued' || state.phase === 'running';
}

// Both the home widget and the management view consume the same local snapshot.
// Never invalidate a badge on a change event fired before transaction commit.
export function localSnapshot(mods: ModView[], environment = '') {
  // Native enumeration order is not stable. Sort a copy; do not reorder rows.
  const folders = mods.map(m => [m.path, m.name, m.folder, m.version, m.lip_package, m.source_id]);
  return JSON.stringify([environment, folders.sort((a, b) => String(a[0]).localeCompare(String(b[0])))]);
}

export async function checkPcMods(name: string, mods: ModView[], force = false, environment = '') {
  if (!name) return;
  const state = forName(name);
  if (applying(state)) return;
  const snapshot = localSnapshot(mods, environment);
  if (force) {
    state.phase = '';
    state.reason = '';
  }
  if (state.snapshot !== snapshot) {
    clearTimeout(state.expires);
    state.staleKeys.clear();
    state.snapshot = snapshot;
    state.checkReason = '';
    state.status = 'pending';
    state.entries.clear();
    state.expired = false;
    state.checked = 0;
  } else if (!force && (state.checking || !state.expired && state.status === 'ok' && Date.now() - state.checked < ttl)) return;
  const generation = ++state.generation;
  state.checking = true;
  try {
    const result = await pcModsUpdates(name, force, state.allowPrerelease);
    if (state.generation !== generation) return;
    if ((result.status === 'unavailable' || result.status === 'blocked') && state.checked) {
      state.expired = true;
    } else {
      const next = new Map(result.entries.map(entry => [entry.key, entry]));
      state.staleKeys.clear();
      // A catalog failure is not proof that a previously offered package is current.
      // Retain its last badge, but never include its version in a new plan.
      if (result.status === 'partial') {
        for (const [key, old] of state.entries) {
          const fresh = next.get(key);
          if (old.status === 'available' && (!fresh || fresh.status === 'failed' || fresh.status === 'pending' || fresh.status === 'unavailable')) {
            next.set(key, { ...old, reason: fresh?.reason || 'catalog_unavailable' });
            state.staleKeys.add(key);
          }
        }
      }
      state.entries = next;
      state.checked = result.checked_at;
      clearTimeout(state.expires);
      const remaining = result.checked_at + ttl - Date.now();
      state.expired = remaining <= 0;
      if (!state.expired && typeof window !== 'undefined') {
        state.expires = window.setTimeout(() => { state.expired = true; }, remaining);
      }
    }
    state.status = result.status;
    state.checkReason = result.reason || '';
  } catch {
    if (state.generation === generation) {
      state.expired = !!state.checked;
      state.status = 'failed';
      state.checkReason = '';
    }
  } finally {
    if (state.generation === generation) state.checking = false;
  }
}

export function pcMessage(code: string) {
  const key = 'module.home.mods.pc.' + code;
  const value = t(key);
  return value === key ? t('module.home.mods.pc.unavailable') : value;
}

function failure(state: State, error: unknown) {
  state.phase = 'error';
  state.reason = isKernelApiError(error) ? String(error.context.code || error.kind) : '';
}

export function usePcMods(instance: () => string, list: () => ModView[], environment: () => string = () => '') {
  const state = computed(() => forName(instance()));
  const plan = ref<PcModPlan | null>(null);
  const busy = computed(() => applying(state.value) || state.value.phase === 'planning');
  const matches = computed(() => state.value.snapshot === localSnapshot(list(), environment()));
  const byFolder = computed(() => {
    const map = new Map<string, PcModEntry>();
    if (!matches.value && !applying(state.value)) return map;
    for (const entry of state.value.entries.values()) {
      for (const folder of entry.folders ?? []) map.set(folder, entry);
    }
    for (const mod of list()) {
      if (mod.lip_package) {
        const entry = state.value.entries.get(mod.lip_package.key);
        if (entry) map.set(mod.folder, entry);
      }
    }
    return map;
  });
  function targets(mods: ModView[]) {
    const keys = new Map<string, string>();
    if (state.value.expired || state.value.status === 'blocked') return keys;
    for (const mod of mods) {
      const entry = byFolder.value.get(mod.folder);
      if (!state.value.staleKeys.has(mod.lip_package?.key || '') && mod.lip_package && entry?.status === 'available' && entry.target_version) keys.set(entry.key, entry.target_version);
    }
    return keys;
  }
  const count = computed(() => new Set(list().flatMap(mod => {
    const entry = byFolder.value.get(mod.folder);
    return mod.lip_package && entry?.status === 'available' && entry.target_version ? [entry.key] : [];
  })).size);
  const status = computed(() => {
    const s = state.value;
    const details = count.value ? [t('module.home.mods.pc.available', { count: count.value })] : [];
    if ((s.expired || s.staleKeys.size) && matches.value) details.push(pcMessage('stale'));
    if (s.phase) details.push(pcMessage(s.phase));
    if (!matches.value && !applying(s)) return [...details, pcMessage('pending')].join(' · ');
    if (s.reason) details.push(pcMessage(s.reason));
    if (s.checking) details.push(pcMessage('checking'));
    else if (s.status !== 'ok') details.push(pcMessage(s.status));
    else if (!count.value && !s.expired) details.push(pcMessage('none'));
    if (s.checkReason) details.push(pcMessage(s.checkReason));
    if (s.checked) details.push(t('module.home.mods.pc.checked', { time: new Date(s.checked).toLocaleTimeString() }));
    return details.join(' · ');
  });
  watch([instance, environment, () => state.value.generation], () => { plan.value = null; }, { flush: 'sync' });

  async function preview(mods: ModView[]) {
    const name = instance();
    const s = state.value;
    const generation = s.generation;
    const expected = targets(mods);
    if (!name || busy.value || !expected.size || s.checking) return;
    if (Date.now() >= s.checked + ttl) { s.expired = true; return; }
    s.phase = 'planning';
    s.reason = '';
    try {
      const result = await pcModsPlan(name, Object.fromEntries(expected), s.allowPrerelease);
      if (s.generation !== generation || name !== instance()) return;
      if (!result.token || !result.changes.length) throw new Error('Empty plan');
      plan.value = result;
    } catch (error) {
      if (s.generation === generation) failure(s, error);
    } finally {
      if (s.phase === 'planning') s.phase = '';
    }
  }

  async function apply() {
    const name = instance();
    const s = state.value;
    if (!plan.value || busy.value || !name) return;
    const token = plan.value.token;
    plan.value = null;

    s.phase = 'queued';
    let off: (() => void) | undefined;
    try {
      off = await listen<{ name: string; token: string; phase: string }>('pc-mods-update-phase', ({ payload }) => {
        if (applying(s) && payload.name === name && payload.token === token && payload.phase === 'running') s.phase = 'running';
      }).catch(() => undefined);
      if (!off) s.phase = 'running';
      await pcModsApply(name, token);
      s.phase = 'success';
      ++s.generation;
      clearTimeout(s.expires);
      s.staleKeys.clear();
      s.expired = false;
      s.entries.clear();
      s.checkReason = '';
      s.checked = 0;
      s.status = 'pending';
    } catch (error) {
      failure(s, error);
    } finally {
      off?.();
    }
  }
  return { state, count, status, byFolder, targets, busy, plan, preview, apply };
}
