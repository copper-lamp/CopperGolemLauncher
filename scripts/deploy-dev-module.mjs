#!/usr/bin/env node
import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { createReadStream, createWriteStream } from 'node:fs';
import { mkdir, readFile, rename, rm, stat } from 'node:fs/promises';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import { Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { setTimeout as delay } from 'node:timers/promises';

const androidPackage = 'com.copperlamp.coppergolem';
const androidRoot = 'files/copper-module-dev';
const inboxName = 'dev-module-deploy';
const serialPattern = /^[A-Za-z0-9_.:%\[\]-]+$/;
const usage = [
  'node scripts/deploy-dev-module.mjs windows <module.cglm> [--data-dir <root>] [--launcher <debug.exe>] [--timeout <seconds>]',
  'node scripts/deploy-dev-module.mjs android --initialize [--serial <serial>]',
  'node scripts/deploy-dev-module.mjs android <module.cglm> [--serial <serial>] [--timeout <seconds>]',
  '',
  'Windows: pass an explicit isolated root (--data-dir or COPPER_DATA_DIR). Start the debug',
  'host with COPPER_DEV_MODULE_DEPLOY=1 and that root, or supply --launcher for cold start.',
  'Use dev.cmd separately if the debug host needs the Vite development server.',
  'Android: use ADB and the currently installed debuggable APK. --initialize explicitly',
  'enables the private development inbox and restarts the APK. Native updates can also',
  'restart the APK once; save your work first.',
  '--timeout sets the receipt wait per phase, in seconds (default 90).',
].join('\n');

function fail(message) { throw new Error(message); }

function parse([platform, ...args]) {
  if (args.length === 0 && ['--help', '-h'].includes(platform)) return null;
  if (platform !== 'windows' && platform !== 'android') fail('Specify windows or android. Use --help for usage.');
  const opts = { platform, timeout: 90 };
  const fields = new Map([
    ['--timeout', 'timeout'],
    ...(platform === 'windows' ? [['--data-dir', 'dataDir'], ['--launcher', 'launcher']] : [['--serial', 'serial'], ['--initialize', 'initialize']]),
  ]);
  const seen = new Set();
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (!arg.startsWith('-')) {
      if (opts.module) fail('Specify just one .cglm file.');
      opts.module = path.resolve(arg);
      continue;
    }
    const field = fields.get(arg);
    if (!field || seen.has(arg)) fail('Unknown or duplicate option: ' + arg);
    seen.add(arg);
    if (field === 'initialize') opts.initialize = true;
    else {
      const value = args[++i];
      if (!value || value.startsWith('--')) fail('Missing value for ' + arg);
      opts[field] = value;
    }
  }
  if (opts.initialize && (opts.module || seen.has('--timeout'))) fail('Use android --initialize separately from deployment.');
  if (!opts.initialize && !opts.module?.toLowerCase().endsWith('.cglm')) fail('Specify a .cglm file.');
  if (!/^\d+$/.test(String(opts.timeout)) || Number(opts.timeout) < 1 || Number(opts.timeout) > 3600) fail('--timeout must be 1–3600 seconds.');
  opts.timeout = Number(opts.timeout) * 1000;
  if (opts.serial && !serialPattern.test(opts.serial)) fail('Invalid ADB serial.');
  return opts;
}

async function requireFile(file, label) {
  const info = await stat(file).catch(error => fail(label + ': ' + error.message));
  if (!info.isFile() || info.size === 0) fail(label + ' must be a non-empty file: ' + file);
}

function packageTransfer(file) {
  const hash = createHash('sha256');
  let size = 0;
  return {
    streams: [createReadStream(file), new Transform({ transform(chunk, _encoding, done) {
      size += chunk.length;
      hash.update(chunk);
      done(null, chunk);
    } })],
    digest: () => hash.digest('hex'),
    size: () => size,
  };
}

async function poll(read, timeout, fallback) {
  const begin = performance.now();
  const deadline = begin + timeout;
  while (performance.now() < deadline) {
    const receipt = await read(deadline);
    if (receipt) return receipt;
    if (fallback && performance.now() - begin >= Math.min(1500, timeout / 3)) {
      await fallback();
      fallback = undefined;
    }
    await delay(Math.min(350, Math.max(0, deadline - performance.now())));
  }
  return null;
}

function parseReceipt(json, sha256) {
  let receipt;
  try { receipt = JSON.parse(json); } catch { fail('Host returned an invalid JSON receipt.'); }
  if (!receipt || !['applied', 'restart_required', 'error'].includes(receipt.status)) fail('Host returned an unknown deployment status.');
  if (receipt.status === 'error') fail(typeof receipt.message === 'string' && receipt.message ? receipt.message : 'The host rejected the module.');
  if (receipt.status === 'applied' && (!['id', 'version'].every(key => typeof receipt[key] === 'string' && receipt[key].trim()) || receipt.sha256 == null)) {
    fail('Applied receipt must include the module ID, version and SHA-256.');
  }
  if (receipt.sha256 != null && (typeof receipt.sha256 !== 'string' || receipt.sha256.toLowerCase() !== sha256)) {
    fail('Host receipt SHA-256 does not match the submitted package.');
  }
  return receipt;
}

function printSuccess({ status, id, version }, sha256) {
  console.log(JSON.stringify({ status, id, version, sha256 }));
}

async function deployWindows(opts, uuid) {
  if (process.platform !== 'win32') fail('The Windows target requires a Windows host.');
  const explicitRoot = opts.dataDir ?? process.env.COPPER_DATA_DIR;
  if (!explicitRoot?.trim()) fail('Supply --data-dir or COPPER_DATA_DIR for an isolated development root.');
  const root = path.resolve(explicitRoot);
  const inbox = path.join(root, inboxName);
  const launcher = opts.launcher ? path.resolve(opts.launcher) : null;
  if (launcher) {
    if (path.extname(launcher).toLowerCase() !== '.exe') fail('--launcher must point to a debug .exe; use dev.cmd separately if needed.');
    await requireFile(launcher, 'Debug launcher');
  }
  await mkdir(inbox, { recursive: true });
  const staging = path.join(inbox, uuid + '.part');
  const transfer = packageTransfer(opts.module);
  try {
    await pipeline(...transfer.streams, createWriteStream(staging, { flags: 'wx' }));
    if (!transfer.size()) fail('Module package is empty.');
    await rename(staging, path.join(inbox, uuid + '.cglm'));
  } catch (error) {
    await rm(staging, { force: true }).catch(() => {});
    throw error;
  }
  const sha256 = transfer.digest();
  const receiptPath = path.join(inbox, uuid + '.json');
  console.error('Queued ' + uuid + ' in ' + inbox);
  const receipt = await poll(async () => {
    try { return parseReceipt(await readFile(receiptPath, 'utf8'), sha256); }
    catch (error) { if (error.code === 'ENOENT') return null; throw error; }
  }, opts.timeout, launcher ? async () => {
    const webview = path.join(root, 'webview2');
    await mkdir(webview, { recursive: true });
    const child = spawn(launcher, [], {
      cwd: path.dirname(launcher), detached: true, stdio: 'ignore',
      env: { ...process.env, COPPER_DEV_MODULE_DEPLOY: '1', COPPER_DATA_DIR: root,
        WEBVIEW2_USER_DATA_FOLDER: webview, COPPER_VERSIONS_DIR: path.join(root, 'versions') },
    });
    await new Promise((resolve, reject) => { child.once('spawn', resolve); child.once('error', reject); });
    child.unref();
  } : undefined);
  if (!receipt) fail('Timed out waiting for ' + receiptPath + '. Ensure the debug launcher is opted in and uses this exact root. A running launcher with a different root can block desktop single-instance startup; close it and start the debug host. The queued request was not deleted.');
  if (receipt.status === 'restart_required') fail('The Windows host requires a manual restart; queued request: ' + uuid + '.');
  printSuccess(receipt, sha256);
}

// Only fixed shell syntax, validated device/user selectors and generated UUIDs
// go to Android. The host path is never interpreted by either shell.
const shellQuote = value => "'" + value.replaceAll("'", "'\"'\"'") + "'";

async function adb(args, { input, timeout = 15000 } = {}) {
  const child = spawn('adb', args, { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8').on('data', data => { stdout = (stdout + data).slice(-65536); });
  child.stderr.setEncoding('utf8').on('data', data => { stderr = (stderr + data).slice(-65536); });
  const exited = new Promise((resolve, reject) => {
    child.once('error', reject);
    child.once('close', (code, signal) => resolve({ code, signal }));
  });
  const sent = input ? pipeline(...input, child.stdin) : new Promise(resolve => {
    child.stdin.on('error', resolve);
    child.stdin.end(resolve);
  });
  let expired = false;
  const timer = setTimeout(() => { expired = true; child.kill(); }, timeout);
  let exit, transfer;
  try { [exit, transfer] = await Promise.allSettled([exited, sent]); }
  finally { clearTimeout(timer); }
  if (expired) fail('ADB command timed out.');
  if (exit.status === 'rejected') {
    if (exit.reason.code === 'ENOENT') fail('ADB was not found on PATH. Install Android platform-tools.');
    throw exit.reason;
  }
  if (exit.value.code !== 0) fail('ADB command failed: ' + (stderr.trim() || stdout.trim() || exit.value.signal || exit.value.code));
  if (transfer.status === 'rejected') throw transfer.reason;
  return stdout.trim();
}

async function androidSession(requestedSerial) {
  // Pin the serial and active Android user once for every command in this run.
  const serial = await adb([...(requestedSerial ? ['-s', requestedSerial] : []), 'get-serialno']);
  if (!serialPattern.test(serial) || serial === 'unknown') fail('Could not select a unique ADB device; supply --serial.');
  const shell = (command, options) => adb(['-s', serial, 'shell', '-T', command], options);
  const user = await shell('am get-current-user');
  if (!/^\d+$/.test(user)) fail('ADB did not report a valid Android user.');
  const privateShell = (command, options) => shell('run-as ' + androidPackage + ' --user ' + user + ' sh -c ' + shellQuote(command), options);
  try { await privateShell('true'); }
  catch (error) { fail('Cannot enter the installed debuggable ' + androidPackage + ' APK for Android user ' + user + ': ' + error.message); }
  const stop = () => shell('am force-stop --user ' + user + ' ' + androidPackage);
  const start = async () => {
    const output = await shell('am start -W --user ' + user + ' -n ' + androidPackage + '/.MainActivity', { timeout: 30000 });
    if (!/^Status:\s*ok\s*$/im.test(output) || /^Error\b/im.test(output)) fail('Could not start the Android debug launcher: ' + output);
  };
  return { serial, user, privateShell, start, stop };
}

async function deployAndroid(opts, uuid) {
  const { user, serial, privateShell, start, stop } = await androidSession(opts.serial);
  const enabled = androidRoot + '/enabled';
  const inbox = androidRoot + '/' + inboxName;
  if (opts.initialize) {
    const markerPart = androidRoot + '/enabled-' + uuid + '.part';
    await stop();
    await privateShell('umask 077; mkdir -p ' + inbox + ' && : > ' + markerPart + ' && mv ' + markerPart + ' ' + enabled);
    await start();
    console.log('Enabled development deployment for ' + androidPackage + ' on ' + serial + ' (Android user ' + user + ').');
    return;
  }
  const marker = await privateShell('if test -f ' + enabled + '; then printf enabled; fi');
  if (marker !== 'enabled') fail('Development deployment is disabled on ' + serial + '. Run android --initialize for this device first.');
  const staging = inbox + '/' + uuid + '.part';
  const submission = inbox + '/' + uuid + '.cglm';
  const receiptPath = inbox + '/' + uuid + '.json';
  const transfer = packageTransfer(opts.module);
  let sha256;
  try {
    await privateShell('umask 077; mkdir -p ' + inbox + ' && cat > ' + staging, { input: transfer.streams, timeout: opts.timeout });
    if (!transfer.size()) fail('Module package is empty.');
    sha256 = transfer.digest();
    const digest = await privateShell('sha256sum ' + staging, { timeout: opts.timeout });
    if (digest.split(/\s/, 1)[0] !== sha256) fail('Android staging SHA-256 does not match the submitted package.');
    await privateShell('test -f ' + enabled + ' && mv ' + staging + ' ' + submission);
  } catch (error) {
    await privateShell('rm -f ' + staging, { timeout: 3000 }).catch(() => {});
    throw error;
  }
  console.error('Queued ' + uuid + ' on ' + serial + ' (Android user ' + user + ')');
  let restarted = false;
  for (;;) {
    const receipt = await poll(async deadline => {
      const json = await privateShell('if test -f ' + receiptPath + '; then cat ' + receiptPath + '; fi', {
        timeout: Math.min(15000, Math.max(1, deadline - performance.now())),
      });
      if (!json) return null;
      const candidate = parseReceipt(json, sha256);
      return restarted && candidate.status === 'restart_required' ? null : candidate;
    }, opts.timeout, restarted ? undefined : start);
    if (!receipt) fail('Timed out ' + (restarted ? 'after restarting the Android launcher for ' : 'waiting for ') + uuid + '. The queued request was not deleted.');
    if (receipt.status === 'applied') { printSuccess(receipt, sha256); return; }
    console.error('Restarting the Android debug launcher to apply ' + uuid);
    await stop();
    await start();
    restarted = true;
  }
}

try {
  const opts = parse(process.argv.slice(2));
  if (!opts) console.log(usage);
  else {
    if (opts.module) await requireFile(opts.module, 'Module package');
    const uuid = randomUUID();
    if (opts.platform === 'windows') await deployWindows(opts, uuid);
    else await deployAndroid(opts, uuid);
  }
} catch (error) {
  console.error('deploy-dev-module: ' + error.message);
  process.exitCode = 1;
}
