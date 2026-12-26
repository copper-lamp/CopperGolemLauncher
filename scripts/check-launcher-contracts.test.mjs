import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';

const script = 'scripts/check-launcher-contracts.mjs';
const pack = 'src-tauri/src/modules/bepack/sample.rs';
const ui = 'frontend/src/test.ts';

test('launcher guard accepts public ports and rejects missing contracts and cross-layer internals', async () => {
  const root = await mkdtemp(join(tmpdir(), 'launcher-contracts-'));
  try {
    const put = async (path, text) => {
      const target = join(root, path);
      await mkdir(dirname(target), { recursive: true });
      await writeFile(target, text);
    };
    const run = () => spawnSync(process.execPath, [join(root, script)], { encoding: 'utf8' });
    await put('scripts/launcher-dependency-baseline.json', '{}');
    await copyFile(new URL('./check-launcher-contracts.mjs', import.meta.url), join(root, script));
    await put('src-tauri/src/lib.rs', [
      '#[tauri::command]', 'fn show_startup_window() {}', '#[tauri::command]', 'fn not_registered() {}',
      'generate_handler![', 'show_startup_window,', 'not_declared,', 'commands::home::home_list,', '])',
      'fn sample() { bus.publish("version.installed", item); app.emit_to(window, "module-v5-stopped", payload); }',
    ].join('\n'));
    await put('src-tauri/src/registry/job.rs', [
      'const EVENT: &str = "module.market.install.job";', 'const UNUSED_EVENT: &str = "unused.event";',
      'fn report() { kernel.events().publish(EVENT, payload); }',
    ].join('\n'));
    await put(ui, 'call("home_list"); invoke("show_startup_window"); listen("version-installed", handler); listen("module-v5-stopped", handler); listen("module-market-install-job", handler);');
    await put(pack, 'use crate::{error::KernelError, modules::{game_download::install_api, content_download::pack_source}};');
    const good = run();
    assert.equal(good.status, 0, good.stderr || String(good.error));
    assert.match(good.stdout, /2 literal IPC calls, 3 literal subscriptions, 0 existing dependency exceptions/);

    await put(ui, 'call("missing_handler"); listen("missing-event", handler); invoke("not_declared"); invoke("not_registered"); listen("unused-event", handler);');
    await put(pack, 'use crate::{error::KernelError, modules::{game_download::{install_api, installer}, content_download::pack_source}};');
    const bad = run();
    assert.equal(bad.status, 1, bad.stderr || String(bad.error));
    assert.match(bad.stderr, /call has no matching Rust contract: missing_handler/);
    assert.match(bad.stderr, /listen has no matching Rust contract: missing-event/);
    assert.match(bad.stderr, /invoke has no matching Rust contract: not_declared/);
    assert.match(bad.stderr, /invoke has no matching Rust contract: not_registered/);
    assert.match(bad.stderr, /listen has no matching Rust contract: unused-event/);
    assert.match(bad.stderr, /sample\.rs -> game_download \(1 > 0\)/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
