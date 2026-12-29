import { defineComponent, h, onErrorCaptured, onScopeDispose, ref, shallowRef, watch, type Component } from "vue";
import CoButton from "../components/ui/CoButton.vue";
import "./inWindowView.css";
import { t, useLocaleRef } from "../i18n";
import type { InWindowPublication } from "./inWindowHost";
import type { InWindowKind, InWindowView } from "./startInWindowAddon";

export function inWindowView(kind: InWindowKind, id: string, current: () => InWindowPublication | undefined, activate: () => Promise<void>) {
  return defineComponent({
    name: "InstalledInWindowView",
    setup() {
      const locale = useLocaleRef(), loading = ref(false), attempts = ref(0);
      const child = shallowRef<{ component: Component; view: InWindowView; key: number }>();
      let mountKey = 0;
      let alive = true, opening = false;
      let closeView: (() => void) | undefined;
      onScopeDispose(() => { alive = false; });
      onErrorCaptured((error) => {
        console.warn("[addons] in-window view failed", id, error);
        closeView?.(); child.value = undefined;
        return false;
      });
      watch([attempts, current], ([attempt, owner], _, cleanup) => {
        child.value = undefined;
        if (!attempt || !owner) return;
        const lifetime = new AbortController();
        let release: (() => void) | undefined;
        const close = () => { lifetime.abort(); release?.(); release = undefined; };
        closeView = close;
        cleanup(() => { if (closeView === close) closeView = undefined; close(); });
        try {
          release = owner.retain();
          const view: InWindowView = {
            get locale() { return locale.value; }, signal: lifetime.signal,
            call: (method, params) => owner.call(method, params, lifetime.signal),
          };
          child.value = { component: owner.component(kind, id), view: Object.freeze(view), key: ++mountKey };
        } catch (error) {
          close();
          console.warn("[addons] in-window view unavailable", id, error);
        }
      }, { flush: "sync" });
      async function open() {
        if (opening) return;
        opening = true; loading.value = true;
        attempts.value++;
        try { await activate(); }
        catch (error) { if (alive) console.warn("[addons] activation failed", id, error); }
        finally { opening = false; if (alive) loading.value = false; }
      }
      if (kind === "route") void open();
      return () => h("section", { class: ["in-window-addon-view", kind === "route" && "in-window-addon-view--route"], "aria-busy": loading.value },
        !attempts.value ? [h(CoButton, { onClick: open }, () => t("extensionView.expand"))]
          : child.value ? [h(child.value.component, { key: child.value.key, view: child.value.view })]
          : loading.value ? [h("p", { role: "status" }, t("extensionView.loading"))]
          : [h("p", { role: "alert" }, t("extensionView.failure")), h(CoButton, { onClick: open }, () => t("extensionView.retry"))]);
    },
  });
}
