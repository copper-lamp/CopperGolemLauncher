// Public Copper addon contract. Keep this file independent of kernel internals.
import type { Component, Ref } from "vue";

export type Cleanup = () => void;
export type AddonJson = null | boolean | number | string | AddonJson[] | { [key: string]: AddonJson };
export type AddonTitle = string | (() => string);

export interface AddonBreadcrumbV1 {
  title: string;
  navigate?: () => void;
}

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

export interface AddonHomeWidgetV1 {
  /** Stable ID within this module: 1–64 ASCII letters, digits, underscores or hyphens. */
  id: string;
  /** Management label; use a function for reactive SDK translations. */
  title: AddonTitle;
  /** Mounted on the default home page only. No host props are injected. */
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
  remove(key: string): Promise<boolean>;
  list(prefix?: string): Promise<string[]>;
}

/** Public game catalog model. Addon code never depends on kernel internal field names. */
export interface AddonGameVersionV1 {
  id: string;
  kind: "release" | "preview";
  packageType: "gdk" | "uwp" | "play";
  gameVersion: string;
  hasLoader: boolean;
  downloaded: boolean;
  installed?: boolean;
}

export interface AddonGameManifestV1 {
  latestRelease: AddonGameVersionV1 | null;
  latestPreview: AddonGameVersionV1 | null;
  releases: AddonGameVersionV1[];
  previews: AddonGameVersionV1[];
}

export interface AddonVersionSourceInputV1 {
  refresh: boolean;
  manifest: AddonGameManifestV1;
}

/**
 * Read-only source view extension. Providers may filter, order or otherwise select
 * catalog entries, but must return complete existing entries. They never supply
 * download URLs or bypass kernel installation and integrity checks.
 */
export interface AddonVersionSourceV1 {
  label: string | (() => string);
  transform(input: AddonVersionSourceInputV1): Promise<AddonGameManifestV1> | AddonGameManifestV1;
}

export interface AddonExtensionsV1 {
  "game.version-source": AddonVersionSourceV1;
}

/** Native-call rejections expose a machine-readable code; message is for diagnostics. */
export interface ModuleBackendErrorV1 extends Error {
  readonly code: string;
}

export interface ModuleBackendV1 {
  /**
   * Available only to installed native addons on a compatible host. The host
   * checks the method against this addon's manifest. Abort and timeout do not
   * guarantee that an already dispatched operation was rolled back.
   */
  call(method: string, params: AddonJson, options?: { signal?: AbortSignal; timeoutMs?: number }): Promise<AddonJson>;
}

export type NativeScopeKindV1 = "file" | "directory";
export type NativeScopeLifetimeV1 = "once" | "workspace";

export interface NativeScopeV1 {
  readonly handle: string;
  readonly kind: NativeScopeKindV1;
  readonly lifetime: NativeScopeLifetimeV1;
  /** Stable identifier for a workspace. Use its current handle, not this ID, for access or revocation. */
  readonly workspaceId?: string;
}

export interface NativeCredentialStatusV1 {
  readonly configured: boolean;
}

/** Each operation requires the corresponding manifest capability. Rejections expose a stable code. */
export interface NativeAccessV1 {
  /** Persistent workspace grants are available for directories only. */
  selectScope(kind: "directory", lifetime: NativeScopeLifetimeV1): Promise<NativeScopeV1>;
  selectScope(kind: NativeScopeKindV1, lifetime: "once"): Promise<NativeScopeV1>;
  listWorkspaces(): Promise<NativeScopeV1[]>;
  revokeScope(handle: string): Promise<void>;
  openBrowser(url: string): Promise<void>;
  /** Credential keys are 1–64 lowercase ASCII letters, digits, or the characters -_.. */
  credentialStatus(key: string): Promise<NativeCredentialStatusV1>;
  /** Opens the system prompt. The frontend neither supplies nor receives the secret. */
  setCredential(key: string): Promise<NativeCredentialStatusV1>;
  deleteCredential(key: string): Promise<NativeCredentialStatusV1>;
}

export interface AddonGameV1 {
  /** Current kernel catalog, always the built-in source. */
  listVersions(): Promise<AddonGameManifestV1>;
  /** Available loader versions for one game build. */
  loaders(versionId: string): Promise<{ lipAvailable: boolean; versions: { version: string; compatible: boolean }[] }>;
  /** Submit a kernel-owned install; callers never handle files or launch the installer. */
  install(versionId: string, instanceName: string, loader?: string | null): Promise<number>;
}

export interface AddonEventsV1 {
  "version-installed": { name: string };
  "version-removed": { name: string };
  "versions-changed": { gameDirectory: string };
}

export interface CopperCapabilitiesV1 {
  launcher: LauncherV1;
  moduleBackend?: ModuleBackendV1;
  nativeAccess?: NativeAccessV1;
  storage: StorageV1;
  game: AddonGameV1;
  events: { on<K extends keyof AddonEventsV1>(event: K, handler: (payload: AddonEventsV1[K]) => void): Cleanup };
  intents: { request(intent: "instances.list"): Promise<LauncherInstanceV1[]> };
}

export interface CopperHostSdkV1 {
  readonly sdkVersion: 1;
  readonly moduleId: string;
  onCleanup(cleanup: Cleanup): void;
  getCapability<K extends keyof CopperCapabilitiesV1>(name: K, version: number): CopperCapabilitiesV1[K] | undefined;
  readonly ui: {
    /** Stable host components; modules use these instead of copying kernel internals. */
    readonly components: Readonly<Record<string, Component>>;
    registerExtension<K extends keyof AddonExtensionsV1>(point: K, extension: AddonExtensionsV1[K]): Cleanup;
    addRoute(route: AddonRouteV1): Cleanup;
    addSettingsSection(section: AddonSettingsSectionV1): Cleanup;
    /** Removes the widget on cleanup or module stop; absent on older SDK v1 hosts. */
    addHomeWidget?(widget: AddonHomeWidgetV1): Cleanup;
    readonly titlebarTarget: string;
    /** Supplies the active page hierarchy for a view managed inside an addon route. */
    setBreadcrumbs?(items: readonly AddonBreadcrumbV1[]): Cleanup;
  };
  readonly i18n: {
    readonly locale: Readonly<Ref<string>>;
    register(packs: Record<string, Record<string, string>>): Cleanup;
    t(key: string, params?: Record<string, string | number>): string;
  };
  /** Components inherit --copper-* tokens and the resolved data-theme on the host root. */
  /** 内核吐司：模块与宿主共用同一条提示队列。 */
  toast?(message: string, kind?: "info" | "success" | "error"): void;
  readonly theme: Readonly<{ mode: "dark" | "light" | "auto" | "time"; accent: string }>;
}

export type ActivateAddonV1 = (host: CopperHostSdkV1) => void | Cleanup;
