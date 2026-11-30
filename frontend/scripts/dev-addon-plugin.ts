import { normalizePath, searchForWorkspaceRoot, type Plugin } from "vite";
// @ts-expect-error type error without @types/node package
import { readFileSync, realpathSync, statSync } from "node:fs";
// @ts-expect-error type error without @types/node package
import { isAbsolute, resolve } from "node:path";

const virtualId = "virtual:copper-dev-addon";
const resolvedId = "\0" + virtualId;

/** Explicit local directory only. This plugin is never constructed for builds. */
export function devAddonPlugin(frontendRoot: string, configuredRoot?: string): Plugin {
  let root: string | undefined;
  let manifestFile: string | undefined;
  let entry: string | undefined;
  let manifest: { id: string; namespace: string } | undefined;
  if (configuredRoot) {
    if (!isAbsolute(configuredRoot)) throw new Error("COPPER_DEV_MODULE must be an absolute module repository path");
    // Use native canonicalization so Windows short paths and their long names
    // cannot become different module graph / watcher identities.
    root = normalizePath(realpathSync.native(configuredRoot));
    manifestFile = resolve(root, "module.json");
    const entryFile = realpathSync.native(resolve(root, "src/register.ts"));
    if (!statSync(entryFile).isFile()) throw new Error("COPPER_DEV_MODULE requires a file at src/register.ts");
    entry = normalizePath(entryFile);
    if (!entry.startsWith(root + "/")) throw new Error("COPPER_DEV_MODULE entry must be inside the module repository");
    const parsed = JSON.parse(readFileSync(manifestFile, "utf8").replace(/^\uFEFF/, ""));
    if (parsed?.schema_version !== "3" || parsed.frontend?.sdk_version !== 1
      || typeof parsed.id !== "string" || !/^[a-z0-9][a-z0-9._-]{0,127}$/.test(parsed.id)
      || typeof parsed.i18n_namespace !== "string" || !/^[a-z0-9][a-z0-9-]{0,63}$/.test(parsed.i18n_namespace)) {
      throw new Error("COPPER_DEV_MODULE requires a schema 3 manifest with a valid id, i18n_namespace, and frontend.sdk_version 1");
    }
    manifest = { id: parsed.id, namespace: parsed.i18n_namespace };
  }
  return {
    name: "copper-dev-addon-source",
    apply: "serve",
    config: () => root ? {
      server: { fs: { allow: [searchForWorkspaceRoot(frontendRoot), root] } },
      optimizeDeps: { include: ["vue", "vue-router"] },
    } : undefined,
    configureServer(server) {
      if (entry) server.watcher.add(entry);
      if (manifestFile) server.watcher.add(manifestFile);
    },
    resolveId(id) { if (id === virtualId) return resolvedId; },
    load(id) {
      if (id !== resolvedId) return;
      if (!manifest || !entry) return "export const devManifest = undefined; export const subscribe = () => () => {};";
      const entrySpecifier = JSON.stringify(entry);
      return [
        'import * as initial from ' + entrySpecifier + ';',
        'export const devManifest = ' + JSON.stringify(manifest) + ';',
        'let current = initial;',
        'const listeners = new Set();',
        'export function subscribe(change) { listeners.add(change); change(current); return () => listeners.delete(change); }',
        'if (import.meta.hot) {',
        '  import.meta.hot.accept(' + entrySpecifier + ', (next) => {',
        '    if (!next || next === current) return;',
        '    current = next;',
        '    for (const change of listeners) change(next);',
        '  });',
        '}',
      ].join("\n");
    },
  };
}
