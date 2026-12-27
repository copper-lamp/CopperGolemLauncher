// Host-owned extension registry. Addon code is trusted; this registry arbitrates
// exclusive extension points and validates returned catalog views before the UI sees them.

import { ref } from "vue";
import type {
  AddonGameManifestV1,
  AddonGameVersionV1,
  AddonVersionSourceV1,
} from "./hostSdkV1";
import type { GameManifestView, GameVersionView } from "./game-download/api";
import { call } from "../api/core";

type VersionSourceClaim = { moduleId: string; provider: AddonVersionSourceV1 };

const versionSources = new Map<string, VersionSourceClaim>();
const changed = ref(0);

export function extensionRevision() {
  return changed;
}

export function versionSourceAvailable(moduleId: string) {
  const claim = versionSources.get("game.version-source");
  return !claim || claim.moduleId === moduleId;
}

export function registerVersionSource(moduleId: string, provider: AddonVersionSourceV1): () => void {
  const existing = versionSources.get("game.version-source");
  if (existing) throw new Error("版本源扩展点已由模块 " + existing.moduleId + " 接管");
  const claim = { moduleId, provider };
  versionSources.set("game.version-source", claim);
  changed.value++;
  return () => {
    if (versionSources.get("game.version-source") !== claim) return;
    versionSources.delete("game.version-source");
    changed.value++;
  };
}

export function activeVersionSourceLabel(): string | null {
  const provider = versionSources.get("game.version-source")?.provider;
  if (!provider) return null;
  try {
    const label = typeof provider.label === "function" ? provider.label() : provider.label;
    return label.trim() || null;
  } catch {
    return null;
  }
}

export function toPublicVersion(version: GameVersionView): AddonGameVersionV1 {
  return {
    id: version.id,
    kind: version.kind,
    packageType: version.package_type,
    gameVersion: version.game_version,
    hasLoader: version.has_loader,
    downloaded: version.downloaded,
    ...(version.installed === undefined ? {} : { installed: version.installed }),
  };
}

export function toPublicManifest(manifest: GameManifestView): AddonGameManifestV1 {
  return {
    latestRelease: manifest.latest_release ? toPublicVersion(manifest.latest_release) : null,
    latestPreview: manifest.latest_preview ? toPublicVersion(manifest.latest_preview) : null,
    releases: manifest.releases.map(toPublicVersion),
    previews: manifest.previews.map(toPublicVersion),
  };
}

function toInternalVersion(version: AddonGameVersionV1): GameVersionView {
  return {
    id: version.id,
    kind: version.kind,
    package_type: version.packageType,
    game_version: version.gameVersion,
    has_loader: version.hasLoader,
    downloaded: version.downloaded,
    ...(version.installed === undefined ? {} : { installed: version.installed }),
  };
}

function sameVersion(candidate: AddonGameVersionV1, original: AddonGameVersionV1): boolean {
  return candidate.id === original.id
    && candidate.kind === original.kind
    && candidate.packageType === original.packageType
    && candidate.gameVersion === original.gameVersion
    && candidate.hasLoader === original.hasLoader
    && candidate.downloaded === original.downloaded
    && candidate.installed === original.installed;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isVersion(value: unknown): value is AddonGameVersionV1 {
  if (!isRecord(value)) return false;
  return typeof value.id === "string"
    && (value.kind === "release" || value.kind === "preview")
    && (value.packageType === "gdk" || value.packageType === "uwp" || value.packageType === "play")
    && typeof value.gameVersion === "string"
    && typeof value.hasLoader === "boolean"
    && typeof value.downloaded === "boolean"
    && (value.installed === undefined || typeof value.installed === "boolean");
}

/**
 * Accept only complete catalog entries that already exist in the kernel view.
 * The latest entry must match the first item in its group, preventing the header
 * and list from describing different versions.
 */
export function acceptManifest(candidate: unknown, baseline: GameManifestView): GameManifestView {
  const publicBaseline = toPublicManifest(baseline);
  const originals = new Map<string, AddonGameVersionV1>();
  for (const version of [...publicBaseline.releases, ...publicBaseline.previews]) originals.set(version.id, version);
  if (!isRecord(candidate)
      || !Array.isArray(candidate.releases)
      || !Array.isArray(candidate.previews)
      || !candidate.releases.every(isVersion)
      || !candidate.previews.every(isVersion)) {
    throw new Error("版本源返回了不完整的版本清单");
  }
  const seen = new Set<string>();
  const check = (list: AddonGameVersionV1[], group: string) => list.map((version) => {
    if (version.kind !== group) throw new Error("版本源改变了版本分组：" + version.id);
    if (seen.has(version.id)) throw new Error("版本源重复列出：" + version.id);
    seen.add(version.id);
    const original = originals.get(version.id);
    if (!original) throw new Error("版本源包含内核未知版本：" + version.id);
    if (!sameVersion(version, original)) throw new Error("版本源修改了内核版本信息：" + version.id);
    return toInternalVersion(version);
  });
  const releases = check(candidate.releases as AddonGameVersionV1[], "release");
  const previews = check(candidate.previews as AddonGameVersionV1[], "preview");
  const latest = (value: unknown, list: GameVersionView[]) => {
    if (list.length === 0) {
      if (value !== null) throw new Error("版本源的最新正式版与列表不一致");
      return null;
    }
    if (!isVersion(value) || value.id !== list[0].id) {
      throw new Error("版本源的最新正式版与列表不一致");
    }
    return toInternalVersion(value);
  };
  const latestRelease = latest(candidate.latestRelease, releases);
  const latestPreview = (() => {
    if (previews.length === 0) {
      if (candidate.latestPreview !== null) throw new Error("版本源的最新测试版与列表不一致");
      return null;
    }
    if (!isVersion(candidate.latestPreview) || candidate.latestPreview.id !== previews[0].id) {
      throw new Error("版本源的最新测试版与列表不一致");
    }
    return toInternalVersion(candidate.latestPreview);
  })();
  return { latest_release: latestRelease, latest_preview: latestPreview, releases, previews };
}

export async function gameCatalog(): Promise<GameManifestView> {
  return call<GameManifestView>("game_download_manifest", { refresh: false });
}

export async function applyVersionSource(
  refresh: boolean,
  baseline: GameManifestView,
): Promise<{ manifest: GameManifestView; label: string | null; fallbackError: string | null }> {
  const provider = versionSources.get("game.version-source")?.provider;
  if (!provider) return { manifest: baseline, label: null, fallbackError: null };
  const label = activeVersionSourceLabel();
  try {
    const candidate = await provider.transform({ refresh, manifest: toPublicManifest(baseline) });
    return { manifest: acceptManifest(candidate, baseline), label, fallbackError: null };
  } catch (error) {
    return {
      manifest: baseline,
      label,
      fallbackError: error instanceof Error ? error.message : String(error),
    };
  }
}
