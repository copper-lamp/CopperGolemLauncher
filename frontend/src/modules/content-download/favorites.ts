import { computed, ref } from "vue";
import { useSettings } from "../../composables/useSettings";
import type { JsonValue } from "../../api/types";
import { settingsSet } from "../../api/settings";
import type { ContentItem, ContentSort, ContentType } from "./api";

// Kernel settings are local to the launcher profile and persist across WebView restarts.
const KEY = "content.market.favorites";
const settings = useSettings();
const pending = ref(new Set<string>());
export const favoriteSourceSelected = ref(false);
export const favoriteSearchInput = ref("");
export const favoriteSearch = ref("");
export const favoritePage = ref(0);
export const favoriteType = ref<ContentType | "">("");
export const favoriteSort = ref<ContentSort>("downloads_desc");
const sourcePrefixes = { curseforge: "cf:", lip: "lip:", lla: "lla:", bedrockmod: "bedrockmod:" };
const types = ["behavior_pack", "texture_pack", "shader", "world", "ll_mod", "pack", "unknown"];

function isItem(value: unknown): value is ContentItem {
  if (!value || typeof value !== "object") return false;
  const item = value as Partial<ContentItem>;
  return typeof item.source === "string" && Object.prototype.hasOwnProperty.call(sourcePrefixes, item.source) &&
    typeof item.id === "string" && item.id.startsWith(sourcePrefixes[item.source]) &&
    typeof item.contentType === "string" && types.includes(item.contentType) &&
    typeof item.name === "string" && typeof item.description === "string" &&
    (item.author === null || typeof item.author === "string") &&
    (item.iconUrl == null || typeof item.iconUrl === "string") &&
    Array.isArray(item.categories) && item.categories.every((tag) => typeof tag === "string") &&
    (item.minGameVersion === null || typeof item.minGameVersion === "string") &&
    (item.maxGameVersion === null || typeof item.maxGameVersion === "string") &&
    typeof item.latestVersion === "string" && typeof item.downloadCount === "number" &&
    (item.latestPublishedAt === undefined || typeof item.latestPublishedAt === "string");
}

const favorites = computed(() => {
  const saved = settings.get<unknown>(KEY, []);
  const byId = new Map<string, ContentItem>();
  if (Array.isArray(saved)) {
    for (const item of saved) if (isItem(item)) byId.set(item.id, item);
  }
  return byId;
});
let writes: Promise<unknown> = Promise.resolve();

function toggleFavorite(item: ContentItem): Promise<"added" | "removed" | "failed" | "ignored"> {
  if (pending.value.has(item.id)) return Promise.resolve("ignored");
  pending.value.add(item.id);
  // Different stars can be pressed before either write completes. Merge each write
  // with the latest settings snapshot rather than dropping the other pending change.
  const operation = writes.then(async () => {
    if (!settings.snapshotReady.value) await settings.reloadSnapshot();
    const next = new Map(favorites.value);
    const removed = next.delete(item.id);
    if (!removed) next.set(item.id, item);
    const value: JsonValue = Array.from(next.values(), (entry) => ({ ...entry }));
    await settingsSet(KEY, value);
    // Mirror the committed value immediately; settings.changed also synchronizes external changes.
    settings.snapshot.value[KEY] = value;
    return removed ? "removed" : "added";
  }).catch(() => "failed" as const).finally(() => { pending.value.delete(item.id); });
  writes = operation;
  return operation;
}

export function useMarketFavorites() {
  return { favorites, pending, toggleFavorite };
}
