import assert from 'node:assert/strict';
import { test } from 'node:test';
import { registerHooks } from 'node:module';
import { computed, ref } from 'vue';

// Exercise the real reactive coordinator without starting the kernel or a webview.
const mocked = {
  '../../api/home': 'export const pcModsUpdates=(...args)=>globalThis.ipc.check(...args), pcModsPlan=(...args)=>globalThis.ipc.plan(...args), pcModsApply=(...args)=>globalThis.ipc.apply(...args);',
  '../../api/core': 'export const isKernelApiError = () => false;',
  '../../i18n': 'export const t = key => key.split(".").at(-1);',
  '@tauri-apps/api/event': 'export async function listen(_, callback) { globalThis.ipc.event = callback; return () => { delete globalThis.ipc.event; }; }',
};
const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (context.parentURL?.endsWith('/pcMods.ts') && Object.hasOwn(mocked, specifier)) {
      return { url: 'data:text/javascript,' + encodeURIComponent(mocked[specifier]), shortCircuit: true };
    }
    return next(specifier, context);
  },
});
const { usePcMods, checkPcMods, cachedPcModCount } = await import('../src/modules/home/pcMods.ts');
hooks.deregister();

const mods = ['left', 'right'].map(folder => ({ folder, lip_package: { key: 'shared', version: '1' } }));
const entry = { key: 'shared', current_version: '1', target_version: '2', status: 'available' };
const result = { checked_at: Date.now(), status: 'ok', entries: [entry] };

test('instance entrance badge passively observes successful checks for this environment', async () => {
  const badge = computed(() => cachedPcModCount('badge-only', 'env'));
  assert.equal(badge.value, 0);
  globalThis.ipc = { check: async () => result };
  await checkPcMods('badge-only', mods, false, 'env');
  assert.equal(badge.value, 1);
  assert.equal(cachedPcModCount('badge-only', 'other-env'), 0);
});

test('late probes cannot overwrite the latest snapshot or another instance', async () => {
  const name = ref('a');
  const page = usePcMods(() => name.value, () => mods);
  const slow = Promise.withResolvers();
  globalThis.ipc = { check: () => slow.promise };
  const first = checkPcMods('a', mods);
  globalThis.ipc.check = async () => result;
  await checkPcMods('a', mods, true);
  assert.equal(page.count.value, 1);
  assert.equal(page.byFolder.value.size, 2);
  name.value = 'b';
  assert.equal(page.count.value, 0);
  slow.resolve({ ...result, entries: [] });
  await first;
  assert.equal(page.count.value, 0);
  name.value = 'a';
  assert.equal(page.count.value, 1);
});

test('manual suggestions remain advisory and cannot become update targets', async () => {
  const list = [{ folder: 'manual' }];
  const page = usePcMods(() => 'manual', () => list);
  globalThis.ipc = { check: async () => ({ ...result, entries: [{ ...entry, status: 'local', folders: ['manual'] }] }) };
  await checkPcMods('manual', list);
  assert.equal(page.byFolder.value.get('manual').status, 'local');
  assert.equal(page.targets(list).size, 0);
});

test('preview pins one version for both folders; retain count until successful commit', async () => {
  const page = usePcMods(() => 'txn', () => mods);
  let applied = Promise.withResolvers();
  globalThis.ipc = {
    check: async () => result,
    plan: async (name, expected) => {
      assert.equal(name, 'txn');
      assert.deepEqual(expected, { shared: '2' });
      return { token: 'confirmed', changes: [{ key: 'shared', from: '1', to: '2' }], notes: [] };
    },
    apply: () => applied.promise,
  };
  await checkPcMods('txn', mods);
  await page.preview(mods);
  assert.equal(page.plan.value.token, 'confirmed');
  const attempt = page.apply();
  assert.equal(page.state.value.phase, 'queued');
  globalThis.ipc.event({ payload: { name: 'txn', token: 'confirmed', phase: 'running' } });
  assert.equal(page.state.value.phase, 'running');
  await checkPcMods('txn', [], true);
  assert.equal(page.count.value, 1);
  applied.reject(new Error('rolled back'));
  await attempt;
  assert.equal(page.state.value.phase, 'error');
  assert.equal(page.count.value, 1);
  applied = Promise.withResolvers();
  await page.preview(mods);
  const retry = page.apply();
  applied.resolve();
  await retry;
  assert.equal(page.state.value.phase, 'success');
  assert.equal(page.count.value, 0);
  assert.equal(globalThis.ipc.event, undefined);
});

test('within 15 minutes avoid duplicate probes; never act on retained offline badges', async () => {
  const page = usePcMods(() => 'cached', () => mods);
  assert.doesNotMatch(page.status.value, /available/);
  let checks = 0;
  globalThis.ipc = { check: async () => { checks++; return { ...result, checked_at: Date.now() - 8 * 60_000 }; } };
  await checkPcMods('cached', mods);
  await checkPcMods('cached', mods);
  assert.equal(checks, 1);
  globalThis.ipc.check = async () => ({ ...result, status: 'partial', entries: [{ ...entry, status: 'failed', target_version: null }] });
  await checkPcMods('cached', mods, true);
  assert.equal(page.count.value, 1);
  assert.equal(page.targets(mods).size, 0);
  assert.match(page.status.value, /stale/);
  globalThis.ipc.check = async () => ({ ...result, status: 'unavailable', entries: [] });
  await checkPcMods('cached', mods, true);
  assert.equal(page.count.value, 1);
  assert.equal(page.targets(mods).size, 0);
  assert.equal(page.byFolder.value.get('left').target_version, '2');
});
