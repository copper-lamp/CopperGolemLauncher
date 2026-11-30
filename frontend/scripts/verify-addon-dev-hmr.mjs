// Requires a local Playwright install with Chromium. Optional PLAYWRIGHT_MODULE points to its index.mjs.
import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { createServer } from "vite";

const playwrightModule = process.env.PLAYWRIGHT_MODULE;
const { chromium } = await import(playwrightModule ? pathToFileURL(playwrightModule).href : "playwright");
const root = fileURLToPath(new URL("../", import.meta.url));
const fixture = await mkdtemp(join(process.env.ADDON_HMR_FIXTURE_PARENT ?? tmpdir(), "copper-addon-fixture-"));
const route = "/modules/test.hmr";
const entry = (title) => `
import { defineComponent, h } from "vue";
import Screen from "./Screen.vue";
export function activate(host) {
  const probe = window.__addonProbe ??= { activations: 0, cleanups: 0 };
  probe.activations++;
  probe.noIpc = host.getCapability("launcher", 1) === undefined;
  probe.globalAbsent = !("__COPPER_HOST__" in window) && !("invoke" in host);
  host.onCleanup(() => probe.cleanups++);
  host.i18n.register({ "en-US": { title: ${JSON.stringify(title)} } });
  host.ui.addRoute({ id: "main", path: ${JSON.stringify(route)}, title: () => host.i18n.t("title"), component: defineComponent(() => () => h(Screen, { target: host.ui.titlebarTarget })) });
  host.ui.addSettingsSection({ id: "test", title: "SDK settings", component: defineComponent(() => () => h("p", "SDK settings content")) });
}
`;
const screen = (heading) => `
<script setup>
import { ref } from 'vue';
import { useRoute } from 'vue-router';
defineProps(['target']);
const clicks = ref(0);
const route = useRoute();
</script>
<template><section><h1>${heading}</h1><div id="route-context">{{ route.path }}</div><button id="counter" @click="clicks++">{{ clicks }}</button><Teleport :to="target"><button id="titlebar-test">Fixture action</button></Teleport></section></template>
`;
let server;
let browser;
let page;
const pageErrors = [];
try {
  await mkdir(join(fixture, "src"));
  await writeFile(join(fixture, "module.json"), JSON.stringify({ schema_version: "3", id: "test.hmr", i18n_namespace: "test-hmr", frontend: { sdk_version: 1 } }));
  const registration = join(fixture, "src", "register.ts");
  const pageSource = join(fixture, "src", "Screen.vue");
  await writeFile(registration, entry("Fixture One"));
  await writeFile(pageSource, screen("Original heading"));
  process.env.COPPER_DEV_MODULE = fixture;
  server = await createServer({ root, server: { host: "127.0.0.1", port: Number(process.env.ADDON_HMR_TEST_PORT ?? 1437) } });
  await server.listen();
  browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL });
  page = await browser.newPage();
  page.setDefaultTimeout(15000);
  page.on("pageerror", error => pageErrors.push(error.message));
  page.on("requestfailed", request => console.warn("Resource failed:", request.failure()?.errorText, request.url()));
  page.on("console", message => { if (message.type() === "error" || /Teleport/.test(message.text())) console.warn("Browser:", message.text()); });
  await page.goto(server.resolvedUrls.local[0], { waitUntil: "commit" });
  console.log("Browser connected to host Vite");
  const nav = page.locator('.side-nav a[href="#' + route + '"]');
  await nav.waitFor({ timeout: 90000, state: "attached" });
  await nav.evaluate(link => link.click());
  await page.getByRole("heading", { name: "Original heading" }).waitFor();
  assert.equal(await page.locator("#route-context").textContent(), route, "route injection is shared with the host");
  await page.locator("#copper-titlebar-actions #titlebar-test").waitFor({ state: "attached" });
  await page.locator("#counter").evaluate(button => button.click());
  const timeOrigin = await page.evaluate(() => performance.timeOrigin);
  const probe = () => page.evaluate(() => window.__addonProbe);
  assert.deepEqual(await probe(), { activations: 1, cleanups: 0, noIpc: true, globalAbsent: true });

  await writeFile(pageSource, screen("Updated heading"));
  await page.getByRole("heading", { name: "Updated heading" }).waitFor();
  assert.equal(await page.locator("#counter").textContent(), "1", "template-only updates preserve Vue instance state");
  assert.equal((await probe()).activations, 1);
  console.log("PASS: SFC changes preserve component state and registration");

  await writeFile(registration, entry("Fixture Two"));
  await page.locator('.side-nav a[href="#' + route + '"][aria-label="Fixture Two"]').waitFor({ state: "attached" });
  await page.waitForFunction(() => window.__addonProbe.cleanups === 1);
  const refreshed = await probe();
  assert.deepEqual(refreshed, { activations: 2, cleanups: 1, noIpc: true, globalAbsent: true });
  assert.equal(await page.locator('.side-nav a[href="#' + route + '"]').count(), 1, "no duplicate navigation");
  assert.equal(await page.locator("#copper-titlebar-actions #titlebar-test").count(), 1, "no duplicate Teleport");
  assert.equal(await page.evaluate(() => performance.timeOrigin), timeOrigin, "no page reload");
  assert.equal(await page.evaluate(() => location.hash), "#" + route, "stay on the addon route");
  assert.deepEqual(pageErrors, []);
  console.log("PASS: register.ts replacement cleans up and activates exactly once without reloading");

  await page.evaluate(() => { location.hash = "#/settings?tab=modules"; });
  await page.getByText("SDK settings content").waitFor();
  assert.equal(await page.locator("#titlebar-test").count(), 0, "leaving route unmounts titlebar Teleport");
  assert.equal(await page.getByText("SDK settings content").count(), 1);
  console.log("PASS: settings contribution uses the host Settings surface");
} catch (error) {
  console.warn("Page errors:", pageErrors);
  if (page) console.warn("Browser snapshot:", await page.evaluate(() => ({ url: location.href, text: document.body.innerText.slice(0, 1500), probe: window.__addonProbe, titlebar: document.querySelector(".titlebar")?.outerHTML.slice(0, 500), action: document.querySelector("#titlebar-test")?.outerHTML })).catch(() => null));
  throw error;
} finally {
  await browser?.close();
  await server?.close();
  await rm(fixture, { recursive: true, force: true });
}
