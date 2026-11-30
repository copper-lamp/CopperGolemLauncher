import type { Router } from "vue-router";
import { waitForIpcBridge } from "../boot";
import { createAddonRouteRefresh } from "./addonRouteRefresh";
import { createAddonScope, type AddonScope } from "./addonScope";
import { activateSdkAddon } from "./addonSdkAdapter";

export async function startDevAddon(router: Router, onError: (error: unknown) => void): Promise<string | undefined> {
  const { devManifest, subscribe } = await import("virtual:copper-dev-addon");
  if (!devManifest) return;
  const { id, namespace } = devManifest;
  // In WebView the native bridge can be injected just after the host scripts.
  // Plain Vite stays useful for UI work and offers no kernel capabilities.
  await waitForIpcBridge(600);
  const routeRefresh = createAddonRouteRefresh(router);
  let scope: AddonScope | undefined;
  const unsubscribe = subscribe((entry) => {
    // The virtual boundary receives extension entry edits. A Vue SFC is its
    // own HMR boundary, so it never enters this replacement path.
    scope?.dispose();
    scope = createAddonScope(id);
    try {
      activateSdkAddon(router, { id, namespace, sdk_version: 1, frontend_events: [], entry_url: "", style_urls: [] }, entry, scope, routeRefresh);
    } catch (error) {
      scope.dispose();
      onError(error);
    }
  });
  import.meta.hot?.dispose(() => { unsubscribe(); scope?.dispose(); });
  return id;
}
