import type { SettingsCategory } from "../../services/settings-categories";

export interface SettingsSearchEntry {
  category: SettingsCategory;
  anchor?: string;
  titleKey?: string;
  hintKey?: string;
  terms?: string;
  platform?: "android" | "desktop";
}

type Entry = Omit<SettingsSearchEntry, "category">;
const row = (titleKey: string, hintKey?: string, platform?: Entry["platform"], terms?: string): Entry =>
  ({ anchor: "row-" + titleKey, titleKey, hintKey, platform, terms });
const section = (titleKey: string, terms?: string): Entry =>
  ({ anchor: "section-" + titleKey, titleKey, terms });
const custom = (anchor: string, titleKey: string, terms?: string): Entry => ({ anchor, titleKey, terms });

// Explicit public metadata only. Never index the rendered DOM, setting values, credentials,
// extension content, account names, local paths, version lists or other runtime data.
const catalog = {
  general: [
    row("settings.general.language", "settings.general.language_hint", undefined, "language"),
    row("settings.general.android_safe_compensation", "settings.general.android_safe_compensation_hint", "android"),
    row("settings.general.github_proxy_enabled", "settings.general.github_proxy_enabled_hint", undefined, "proxy"),
    section("settings.general.llm", "llm"),
  ],
  appearance: [
    section("settings.appearance.theme_section", "theme"),
    section("settings.general.accent_color", "accent"),
    section("settings.wallpaper.title", "wallpaper"),
    row("settings.wallpaper.directory", undefined, "desktop", "wallpaper_directory"),
    row("settings.wallpaper.managed_image", "settings.wallpaper.managed_image_hint", "android"),
    { ...custom("section-settings.wallpaper.title", "settings.wallpaper.order", "wallpaper_order"), platform: "desktop" },
    custom("section-settings.wallpaper.title", "settings.wallpaper.fit", "wallpaper_fit"),
    custom("section-settings.wallpaper.title", "settings.wallpaper.image_adjustments", "wallpaper_adjustments"),
    row("settings.wallpaper.base", undefined, undefined, "wallpaper_base"),
    section("settings.material.title", "material"),
    row("settings.material.presets", undefined, undefined, "material_presets"),
    row("settings.material.surface_opacity"),
    row("settings.material.surface_blur"),
    row("settings.material.overlay_opacity"),
    row("settings.material.readability", "settings.material.readability_hint"),
    section("settings.appearance.motion", "motion"),
  ],
  storage: [
    row("settings.storage.game_dir", "settings.storage.game_dir_hint", "desktop", "directory"),
    custom("storage-usage", "settings.storage.usage.title", "usage"),
    custom("storage-cleanup", "settings.storage.cleanup.title", "cleanup"),
  ],
  launch: [
    row("settings.launch.default_version", "settings.launch.default_version_hint"),
    row("settings.launch.args", "settings.launch.args_hint", undefined, "arguments"),
    row("settings.launch.environment", "settings.launch.environment_hint", undefined, "environment"),
    row("settings.launch.use_launcher_account", "settings.launch.use_launcher_account_hint", "android"),
    row("settings.launch.android_native_mods", "settings.launch.android_native_mods_hint", "android"),
    row("settings.launch.after_launch", "settings.launch.after_launch_hint", "desktop"),
    row("settings.launch.after_game_exit", "settings.launch.after_game_exit_hint", "desktop"),
  ],
  download: [
    row("settings.general.completion_badge", "settings.general.completion_badge_hint"),
    row("settings.general.download_history", "settings.general.download_history_hint"),
    row("settings.version.installer_retention"),
    row("settings.general.download_fallback_dir", "settings.general.download_fallback_dir_hint"),
  ],
  translation: [
    custom("translation-target", "module.translation-ui.target", "language"),
    { ...custom("translation-cache", "module.translation-ui.cache", "cache"), hintKey: "module.translation-ui.cacheHint" },
    custom("translation-test", "module.translation-ui.test"),
    custom("translation-clear", "module.translation-ui.clear", "cleanup"),
  ],
  modules: [
    { ...section("settings.modules.installed_section"), titleKey: "settings.modules.import_local" },
    custom("extension-market", "settings.modules.available_section"),
  ],
  components: [row("components.lipStatus")],
  privacy: [row("settings.privacy.analytics", undefined, undefined, "privacy"), section("settings.privacy.agreements", "agreements")],
  update: [row("settings.about.auto_check", "settings.about.auto_check_hint"), row("settings.about.update_channel"), custom("update-check", "update.check_now")],
  about: [
    row("settings.about.version"),
    row("settings.about.logs.title", undefined, undefined, "logs"),
    row("settings.about.sponsor_channel", "settings.about.sponsor_hint"),
    row("settings.about.open_source"),
  ],
} satisfies Record<SettingsCategory, Entry[]>;

export const settingsSearchIndex: SettingsSearchEntry[] = (Object.keys(catalog) as SettingsCategory[])
  .flatMap((category) => [{ category }, ...catalog[category].map((entry) => ({ ...entry, category }))]);

export function normalizeSettingsSearch(text: string): string {
  return text.normalize("NFKC").toLowerCase().replace(/\s+/g, " ").trim();
}
