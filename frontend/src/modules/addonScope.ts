import type { Cleanup } from "./hostSdkV1";

/** One owner per activation, even when the same descriptor is enabled again. */
export function createAddonScope(id: string) {
  const cleanups = new Set<Cleanup>();
  let active = true;
  function assertActive(): void {
    if (!active) throw new Error("Addon is no longer active: " + id);
  }
  function own(cleanup: Cleanup): Cleanup {
    assertActive();
    const once = () => {
      if (cleanups.delete(once)) cleanup();
    };
    cleanups.add(once);
    return once;
  }
  return {
    get active() { return active; },
    assertActive,
    own,
    dispose() {
      if (!active) return;
      active = false;
      for (const cleanup of [...cleanups].reverse()) {
        try { cleanup(); }
        catch (error) { console.warn("[addons] cleanup failed", id, error); }
      }
    },
  };
}

export type AddonScope = ReturnType<typeof createAddonScope>;
