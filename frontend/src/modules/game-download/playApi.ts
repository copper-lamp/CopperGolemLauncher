// Google Play 正版下载 API（仅 Android）。
//
// 内核在结构化错误上下文中返回稳定码，提示文案独立脱敏。

import { call, isKernelApiError } from "../../api/core";
import type { ApkImportResult } from "./api";

export interface PlayAccountStatus {
  signedIn: boolean;
  email: string | null;
  gsfId: string | null;
}

export interface PlayAppDetails {
  packageName: string;
  title: string;
  versionCode: number;
  versionName: string;
  downloadSize: number;
  updatedOn: string;
  offerType: number;
}

/** Public Bedrock build catalog row. */
export interface PlayCatalogVersion {
  versionCode: number;
  versionName: string;
  beta: boolean;
}

export interface PlayDownloadedVersion {
  versionCode: number;
  versionName: string;
  size: number;
  downloadedAt: number;
  files: string[];
}

export interface PlayDownloadEvent {
  versionCode: number;
  versionName: string;
  state: "resolving" | "downloading" | "verifying" | "done" | "failed" | "cancelled";
  bytesDone: number;
  bytesTotal: number;
  error: string | null;
  errorCode: string | null;
}

export function playAccountStatus(): Promise<PlayAccountStatus> {
  return call("play_account_status");
}

export function playSignIn(): Promise<PlayAccountStatus> {
  return call("play_sign_in");
}

export function playSignOut(): Promise<void> {
  return call("play_sign_out");
}

export function playDetails(): Promise<PlayAppDetails> {
  return call("play_details");
}

/** Public catalog: available without a Google account. */
export function playVersionCatalog(): Promise<PlayCatalogVersion[]> {
  return call("play_version_catalog");
}

export function playDownloaded(): Promise<PlayDownloadedVersion[]> {
  return call("play_downloaded");
}

export function playDownload(details: PlayAppDetails): Promise<PlayDownloadedVersion> {
  return call("play_download", { details });
}

/** Download a catalog build by version code. */
export function playDownloadVersion(
  versionCode: number,
  versionName: string,
): Promise<PlayDownloadedVersion> {
  return call("play_download_version", { versionCode, versionName });
}

export function playCancelDownload(versionCode: number): Promise<void> {
  return call("play_cancel_download", { versionCode });
}

export function playDeleteDownload(versionCode: number): Promise<void> {
  return call("play_delete_download", { versionCode });
}

export function playInstall(versionCode: number, name: string): Promise<ApkImportResult> {
  return call("play_install", { versionCode, name });
}

/** 将稳定错误码映射到本地化提示，不从可读文本推导分类。 */
export function playErrorKey(error: unknown): string {
  if (!isKernelApiError(error)) return "";
  switch (error.context.code) {
    case "play_not_purchased": return "not_purchased";
    case "play_unauthorized": return "unauthorized";
    case "play_not_available": return "not_available";
    case "play_unsupported_platform": return "unsupported";
    case "play_network": return "network";
    case "play_rate_limited": return "rate_limited";
    case "play_sign_in_timeout": return "sign_in_timeout";
    case "play_sign_in_failed": return "sign_in_failed";
    default: return "";
  }
}

export function playErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
