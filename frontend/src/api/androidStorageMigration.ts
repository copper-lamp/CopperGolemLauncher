import { call } from "./core";

export type AndroidMigrationAction = "status" | "start" | "pause" | "resume" | "abandon";
export type AndroidMigrationPhase =
  | "unavailable" | "offered" | "scheduled" | "copying" | "paused"
  | "restart_required" | "complete" | "cleaned" | "failed" | "recovery";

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
  interrupted?: boolean;
  startupBlocked?: boolean;
}

export function androidStorageMigration(action: AndroidMigrationAction): Promise<AndroidMigrationSnapshot> {
  return call<AndroidMigrationSnapshot>("android_storage_migration", { action }, {
    timeoutMs: action === "status" ? 5_000 : 30_000,
  });
}
