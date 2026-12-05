// Google Play 正版下载 API（仅 Android）。
//
// 失败信息由内核带稳定前缀（play_not_purchased / play_unauthorized …），
// 页面据此给出可操作提示，而不是把英文协议错误直接抛给用户。

import { invoke } from "@tauri-apps/api/core";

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
}

export interface PlayImportResult {
  instanceName: string;
  packageInfo: {
    package_name: string;
    version_code: number;
    version_name: string;
    abi: string;
    has_splits: boolean;
  };
}

export function playAccountStatus(): Promise<PlayAccountStatus> {
  return invoke("play_account_status");
}

export function playSignIn(): Promise<PlayAccountStatus> {
  return invoke("play_sign_in");
}

export function playSignOut(): Promise<void> {
  return invoke("play_sign_out");
}

export function playDetails(): Promise<PlayAppDetails> {
  return invoke("play_details");
}

/** Public catalog: available without a Google account. */
export function playVersionCatalog(): Promise<PlayCatalogVersion[]> {
  return invoke("play_version_catalog");
}

export function playDownloaded(): Promise<PlayDownloadedVersion[]> {
  return invoke("play_downloaded");
}

export function playDownload(details: PlayAppDetails): Promise<PlayDownloadedVersion> {
  return invoke("play_download", { details });
}

/** Download a catalog build by version code. */
export function playDownloadVersion(
  versionCode: number,
  versionName: string,
): Promise<PlayDownloadedVersion> {
  return invoke("play_download_version", { versionCode, versionName });
}

export function playCancelDownload(versionCode: number): Promise<void> {
  return invoke("play_cancel_download", { versionCode });
}

export function playDeleteDownload(versionCode: number): Promise<void> {
  return invoke("play_delete_download", { versionCode });
}

export function playInstall(versionCode: number, name: string): Promise<PlayImportResult> {
  return invoke("play_install", { versionCode, name });
}

/** 把内核错误前缀映射到页面提示；未知错误原样返回。 */
export function playErrorKey(error: unknown): string {
  const text = String(error).replace(/^Error:\s*/, "");
  if (text.includes("play_not_purchased")) return "not_purchased";
  if (text.includes("play_unauthorized")) return "unauthorized";
  if (text.includes("play_not_available")) return "not_available";
  if (text.includes("play_unsupported_platform")) return "unsupported";
  if (text.includes("play_network")) return "network";
  if (text.includes("play_rate_limited")) return "rate_limited";
  if (text.includes("play_sign_in_timeout")) return "sign_in_timeout";
  if (text.includes("play_sign_in_failed")) return "sign_in_failed";
  return "";
}
