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
    await put('src-tauri/src/lib.rs', 'generate_handler![\ncommands::home::home_list,\n])\nfn sample() { bus.publish("version.installed", item); }');
    await put(ui, 'call("home_list"); listen("version-installed", handler);');
    await put(pack, 'use crate::{error::KernelError, modules::{game_download::install_api, content_download::pack_source}};');
    const good = run();
    assert.equal(good.status, 0, good.stderr || String(good.error));
    assert.match(good.stdout, /1 literal IPC calls, 1 literal subscriptions, 0 existing dependency exceptions/);

    await put(ui, 'call("missing_handler"); listen("missing-event", handler);');
    await put(pack, 'use crate::{error::KernelError, modules::{game_download::{install_api, installer}, content_download::pack_source}};');
    const bad = run();
    assert.equal(bad.status, 1, bad.stderr || String(bad.error));
    assert.match(bad.stderr, /call has no matching Rust contract: missing_handler/);
    assert.match(bad.stderr, /listen has no matching Rust contract: missing-event/);
    assert.match(bad.stderr, /sample\.rs -> game_download \(1 > 0\)/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
