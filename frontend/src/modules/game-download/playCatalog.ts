// Android build catalog + local Play state.
//
// The catalog comes from the public `mcpelauncher-versiondb` snapshot served by
// the kernel; it is available without a Google account. Downloading and
// installing still require one, so account and downloaded state live here too.
//
// Module-level singleton: the list page and the detail page must agree on the
// same catalog row and the same in-flight download task.

import { computed, readonly, ref } from "vue";
import { listen } from "@tauri-apps/api/event";

import { homeVersionsList } from "../../api/home";
import type { GameVersionView } from "./api";
import {
  playAccountStatus,
  playDownloaded,
  playErrorKey,
  playErrorMessage,
  playVersionCatalog,
  type PlayAccountStatus,
  type PlayCatalogVersion,
  type PlayDownloadEvent,
  type PlayDownloadedVersion,
} from "./playApi";

export const PLAY_ID_PREFIX = "play:";

const catalog = ref<PlayCatalogVersion[]>([]);
const downloaded = ref<PlayDownloadedVersion[]>([]);
const installedGameVersions = ref<Set<string>>(new Set());
const account = ref<PlayAccountStatus | null>(null);
const loading = ref(false);
const error = ref<unknown>(null);
const task = ref<PlayDownloadEvent | null>(null);

let inflight: Promise<void> | null = null;
let eventsReady: Promise<void> | null = null;

export function playVersionId(versionCode: number): string {
  return `${PLAY_ID_PREFIX}${versionCode}`;
}

export function parsePlayVersionId(id: string): number | null {
  if (!id.startsWith(PLAY_ID_PREFIX)) return null;
  const code = Number(id.slice(PLAY_ID_PREFIX.length));
  return Number.isSafeInteger(code) && code > 0 ? code : null;
}

function downloadedMap(): Map<number, PlayDownloadedVersion> {
  return new Map(downloaded.value.map((item) => [item.versionCode, item]));
}

/** Map a catalog row onto the shared version-card view. */
export function catalogView(row: PlayCatalogVersion): GameVersionView {
  const local = downloadedMap().get(row.versionCode);
  return {
    id: playVersionId(row.versionCode),
    kind: row.beta ? "preview" : "release",
    package_type: "play",
    game_version: row.versionName,
    has_loader: false,
    downloaded: Boolean(local),
    installed: installedGameVersions.value.has(row.versionName),
  };
}

/** Resolve a `play:<code>` route id; null for desktop ids. */
export function findPlayVersion(id: string): GameVersionView | null {
  const code = parsePlayVersionId(id);
  if (code === null) return null;
  const row = catalog.value.find((item) => item.versionCode === code);
  return row ? catalogView(row) : null;
}

export function playCatalogErrorText(): string {
  if (!error.value) return "";
  const key = playErrorKey(error.value);
  return key || playErrorMessage(error.value);
}

export function usePlayCatalog() {
  return {
    catalog,
    downloaded: readonly(downloaded),
    account: readonly(account),
    loading: readonly(loading),
    error: readonly(error),
    task: readonly(task),
    taskActive: computed(
      () => task.value !== null && !["done", "failed", "cancelled"].includes(task.value.state),
    ),
  };
}

async function refreshLocalState(): Promise<void> {
  const [files, status, versions] = await Promise.allSettled([
    playDownloaded(),
    playAccountStatus(),
    homeVersionsList(),
  ]);
  if (files.status === "fulfilled") {
    downloaded.value = files.value;
  }
  if (status.status === "fulfilled") {
    account.value = status.value;
  } else {
    account.value = { signedIn: false, email: null, gsfId: null };
  }
  if (versions.status === "fulfilled") {
    installedGameVersions.value = new Set(
      versions.value
        .filter((version) => version.is_android)
        .map((version) => version.game_version),
    );
  }
}

/** Load the catalog (network first, kernel cache/bundle fallback) plus local state. */
export function loadPlayCatalog(): Promise<void> {
  if (inflight) return inflight;
  loading.value = true;
  error.value = null;
  inflight = (async () => {
    try {
      const [rows] = await Promise.all([playVersionCatalog(), refreshLocalState()]);
      catalog.value = rows;
    } catch (cause) {
      error.value = cause;
    } finally {
      loading.value = false;
      inflight = null;
    }
  })();
  return inflight;
}

export async function refreshPlayLocalState(): Promise<void> {
  await refreshLocalState();
}

export function dismissPlayTask(): void {
  if (task.value && !["done", "failed", "cancelled"].includes(task.value.state)) return;
  task.value = null;
}

/** Subscribe once to download/account events for the app lifetime. */
export function initPlayEvents(): Promise<void> {
  if (eventsReady) return eventsReady;
  eventsReady = (async () => {
    await listen<PlayDownloadEvent>("play-download", (event) => {
      task.value = event.payload;
      if (event.payload.state === "done") void refreshLocalState();
    });
    await listen("play-account-changed", () => {
      void refreshLocalState();
    });
  })();
  return eventsReady;
}
