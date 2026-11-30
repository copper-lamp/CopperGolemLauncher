// Public Copper addon contract. Keep this file independent of kernel internals.
import type { Component, Ref } from "vue";

export type Cleanup = () => void;
export type AddonJson = null | boolean | number | string | AddonJson[] | { [key: string]: AddonJson };
export type AddonTitle = string | (() => string);

export interface AddonRouteV1 {
  id: string;
  path: string;
  component: Component;
  title: AddonTitle;
  icon?: Component;
}

export interface AddonSettingsSectionV1 {
  id: string;
  title: AddonTitle;
  component: Component;
}

export interface LauncherInstanceV1 {
  name: string;
  gameVersion: string;
  versionType: string;
  isAndroid: boolean;
}

export interface LauncherV1 {
  listInstances(): Promise<LauncherInstanceV1[]>;
}

export interface StorageV1 {
  get(key: string): Promise<AddonJson>;
  set(key: string, value: AddonJson): Promise<void>;
}

export interface AddonEventsV1 {
  "version-installed": { name: string };
  "version-removed": { name: string };
  "versions-changed": { gameDirectory: string };
}

export interface CopperCapabilitiesV1 {
  launcher: LauncherV1;
  storage: StorageV1;
  events: { on<K extends keyof AddonEventsV1>(event: K, handler: (payload: AddonEventsV1[K]) => void): Cleanup };
  intents: { request(intent: "instances.list"): Promise<LauncherInstanceV1[]> };
}

export interface CopperHostSdkV1 {
  readonly sdkVersion: 1;
  readonly moduleId: string;
  onCleanup(cleanup: Cleanup): void;
  getCapability<K extends keyof CopperCapabilitiesV1>(name: K, version: number): CopperCapabilitiesV1[K] | undefined;
  readonly ui: {
    addRoute(route: AddonRouteV1): Cleanup;
    addSettingsSection(section: AddonSettingsSectionV1): Cleanup;
    readonly titlebarTarget: string;
  };
  readonly i18n: {
    readonly locale: Readonly<Ref<string>>;
    register(packs: Record<string, Record<string, string>>): Cleanup;
    t(key: string, params?: Record<string, string | number>): string;
  };
  /** Components inherit --copper-* tokens and the resolved data-theme on the host root. */
  readonly theme: Readonly<{ mode: "dark" | "light" | "auto" | "time"; accent: string }>;
}

export type ActivateAddonV1 = (host: CopperHostSdkV1) => void | Cleanup;
