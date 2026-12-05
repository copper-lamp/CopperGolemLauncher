import { call } from './core';

/** Kernel-inspected, temporary ticket. Source paths never authorize a commit. */
export interface ImportPreview {
  ticket: string;
  filename: string;
  kind: 'pack' | 'addon' | 'world' | 'template' | 'module' | 'llomd' | 'bepack' | 'native_module' | 'mod';
  name: string;
  version: string | null;
  permissions: string[];
  moduleId: string | null;
  publisherVerified: boolean;
  installedVersion: string | null;
  sha256: string;
  bepack?: { gameVersion: string; loaderVersion: string | null; resources: number; overrides: number; runsCode: boolean };
  nativeBackend?: boolean;
  nativeCapabilities?: string[];
}

/** 单个文件的预检失败；`code` 用于前端翻译。 */
export interface ImportFailure {
  filename: string;
  code: string;
  detail?: string | null;
}

/** 一次扫描的结果：预览、失败、取消互不覆盖。 */
export interface ImportScan {
  previews: ImportPreview[];
  failures: ImportFailure[];
  cancelled: boolean;
}

export const importsPick = () => call<ImportScan>('imports_pick', undefined, { timeoutMs: 180_000 });
export const importsPending = () => call<ImportScan>('imports_pending', undefined, { timeoutMs: 180_000 });
export const importsDrop = (paths: string[]) => call<ImportScan>('imports_drop', { paths }, { timeoutMs: 180_000 });
export const importsCancel = (ticket: string) => call<void>('imports_cancel', { ticket });
export const importsCommit = (ticket: string, instance: string | null, replace: boolean, acknowledgeRisk: boolean) =>
  call<void>('imports_commit', { ticket, instance, replace, acknowledgeRisk }, { timeoutMs: 3_900_000 });
