import { call } from "./core";

export interface AndroidStorageStatus {
  mode: "unavailable" | "legacy" | "external" | "recovery";
  error?: string;
}

export function readAndroidStorageStatus(): Promise<AndroidStorageStatus> {
  return call<AndroidStorageStatus>("android_storage_status", undefined, { timeoutMs: 5_000 });
}
