// Run with Node 22+ against the launcher started via dev.cmd, with WebView2 CDP enabled.
// Save any editor changes before running. The source file is temporarily modified.
import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { setTimeout as delay } from 'node:timers/promises';
import { randomUUID } from 'node:crypto';

const [source, route, port = '9521', devOrigin = 'http://localhost:1420'] = process.argv.slice(2);
assert(source?.endsWith('.vue') && route?.startsWith('/'),
  'Usage: node scripts/verify-module-hmr.mjs COMPONENT.vue /module-route [CDP-port] [Vite-origin]');
const original = await readFile(source, 'utf8');
const template = original.search(/^<template\b/mu);
const heading = original.indexOf('</h1>', template);
assert(template >= 0 && heading > template, 'Use a Vue route component with an h1 in its template');
const token = randomUUID();
const at = heading + '</h1>'.length;
const updated = original.slice(0, at) + '<span data-copper-hmr-probe="' + token + '">' + token + '</span>' + original.slice(at);
const targets = await fetch('http://127.0.0.1:' + port + '/json/list', {
  signal: AbortSignal.timeout(5000),
}).then((response) => {
  assert(response.ok, 'WebView2 discovery returned HTTP ' + response.status);
  return response.json();
});
const pages = targets.filter((item) => item.type === 'page' && new URL(item.url).origin === devOrigin);
assert.equal(pages.length, 1, 'Expected exactly one launcher WebView2 dev page');
const socket = new WebSocket(pages[0].webSocketDebuggerUrl);
const pending = new Map();
let sequence = 0;
let changed = false;
try {
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('WebView2 CDP connection timed out')), 5000);
    socket.addEventListener('open', () => { clearTimeout(timer); resolve(); }, { once: true });
    socket.addEventListener('error', () => { clearTimeout(timer); reject(new Error('WebView2 CDP connection failed')); }, { once: true });
  });
  socket.addEventListener('message', ({ data }) => {
    const packet = JSON.parse(data);
    const entry = pending.get(packet.id);
    if (!entry) return;
    clearTimeout(entry.timer);
    pending.delete(packet.id);
    if (packet.error) entry.reject(new Error(packet.error.message));
    else entry.resolve(packet.result);
  });
  function send(method, params) {
    return new Promise((resolve, reject) => {
      const id = ++sequence;
      const timer = setTimeout(() => { pending.delete(id); reject(new Error(method + ' timed out')); }, 5000);
      pending.set(id, { resolve, reject, timer });
      socket.send(JSON.stringify({ id, method, params }));
    });
  }
  async function evaluate(expression) {
    const response = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    assert(!response.exceptionDetails, JSON.stringify(response.exceptionDetails));
    return response.result.value;
  }
  async function until(expression, description) {
    const deadline = Date.now() + 12000;
    while (Date.now() < deadline) {
      const result = await evaluate(expression);
      if (result) return result;
      await delay(150);
    }
    throw new Error('Timed out waiting for ' + description);
  }
  const selector = JSON.stringify('.side-nav a[href="#' + route + '"]');
  await until('!!document.querySelector(' + selector + ') && !!window.__TAURI_INTERNALS__?.invoke', 'module navigation and Tauri IPC');
  const ipc = await evaluate("window.__TAURI_INTERNALS__.invoke('kernel_info').then(Boolean)");
  assert.equal(ipc, true, 'Kernel IPC is required');
  await evaluate('document.querySelector(' + selector + ').click()');
  const marker = JSON.stringify('[data-copper-hmr-probe="' + token + '"]');
  const expectedHash = JSON.stringify('#' + route);
  await until('location.hash === ' + expectedHash + ' && !!document.querySelector("h1")', 'module route');
  const baseline = await evaluate('({ hash: location.hash, timeOrigin: performance.timeOrigin, heading: document.querySelector("h1").textContent.trim() })');
  await evaluate('window.__copperHmrProbe = ' + JSON.stringify(token));
  assert.equal(await readFile(source, 'utf8'), original, 'Module was edited during probe setup');
  changed = true;
  const started = Date.now();
  await writeFile(source, updated);
  await until('document.querySelector(' + marker + ')?.textContent', 'Vue template update');
  const elapsedMs = Date.now() - started;
  const inspect = () => evaluate('({ hash: location.hash, timeOrigin: performance.timeOrigin, heading: document.querySelector("h1").textContent.trim(), token: window.__copperHmrProbe })');
  assert.deepEqual(await inspect(), { ...baseline, token }, 'Launcher document or module route changed during hot update');
  assert.equal(await readFile(source, 'utf8'), updated, 'Module was edited during the probe');
  await writeFile(source, original);
  changed = false;
  await until('!document.querySelector(' + marker + ')', 'reverted Vue template');
  assert.deepEqual(await inspect(), { ...baseline, token }, 'Launcher document or module route changed during revert');
  await evaluate('delete window.__copperHmrProbe');
  console.log(JSON.stringify({ route, heading: baseline.heading, elapsedMs, sameDocument: true, sourceRestored: true, kernelIpc: true }));
} finally {
  socket.close();
  if (changed && await readFile(source, 'utf8') === updated) await writeFile(source, original);
}
