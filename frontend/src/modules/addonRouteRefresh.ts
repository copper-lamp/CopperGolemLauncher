import type { Router } from "vue-router";

/** Flush route changes after synchronous rollback/replacement has finished. */
export function createAddonRouteRefresh(router: Router): () => void {
  let scheduled = false;
  let navigating = false;
  let dirty = false;
  async function refresh(): Promise<void> {
    scheduled = false;
    if (navigating) return;
    navigating = true;
    try {
      while (dirty) {
        dirty = false;
        const current = router.currentRoute.value;
        const next = router.resolve(current.fullPath);
        if (current.matched.length === next.matched.length && current.matched.every((record, index) => record === next.matched[index])) continue;
        if (next.matched.length) {
          await router.replace({ path: current.path, query: current.query, hash: current.hash, force: true });
        } else if (current.matched.length) {
          await router.replace({ path: "/", force: true });
        }
      }
    } catch (error) {
      console.warn("[addons] route reconciliation failed", error);
    } finally {
      navigating = false;
    }
  }
  return () => {
    dirty = true;
    if (!scheduled && !navigating) {
      scheduled = true;
      queueMicrotask(() => void refresh());
    }
  };
}
