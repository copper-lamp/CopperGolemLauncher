/// <reference types="vite/client" />

declare module "*.vue" {
  import type { DefineComponent } from "vue";
  const component: DefineComponent<{}, {}, any>;
  export default component;
}

declare module "virtual:copper-dev-addon" {
  export const devManifest: { id: string; namespace: string } | undefined;
  export function subscribe(change: (entry: unknown) => void): () => void;
}
