import { call } from "./core";

export type AndroidMigrationAction = "status" | "start" | "pause" | "resume" | "abandon" | "commit" | "cleanup";
export type AndroidMigrationPhase =
  | "unavailable" | "offered" | "preparing" | "copying" | "verifying" | "paused"
  | "ready" | "restart_required" | "complete" | "cleaned" | "failed" | "recovery";

export interface AndroidMigrationSnapshot {
  phase: AndroidMigrationPhase;
  source?: string;
  target?: string;
  doneBytes?: number;
  totalBytes?: number;
  doneFiles?: number;
  totalFiles?: number;
  error?: string;
  maintenance?: boolean;
  manifestReady?: boolean;
  interrupted?: boolean;
  scanFiles?: number;
  scanBytes?: number;
  startupBlocked?: boolean;
}

export function androidStorageMigration(action: AndroidMigrationAction): Promise<AndroidMigrationSnapshot> {
  return call<AndroidMigrationSnapshot>("android_storage_migration", { action }, {
    // Final verification and deletion can traverse large installation trees.
    timeoutMs: action === "status" ? 5_000 : action === "commit" || action === "cleanup" ? 1_800_000 : 120_000,
  });
}
