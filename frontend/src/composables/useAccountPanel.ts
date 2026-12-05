// Shared open state for the title-bar account panel.
//
// Google sign-in lives only in that panel. Other pages may point at it (for
// example the download page's "登录" button) but must not render their own
// account form.

import { ref } from "vue";

export type AccountPanelSection = "play" | "xbox";

const open = ref(false);
const section = ref<AccountPanelSection>("xbox");

export function useAccountPanel() {
  function show(target: AccountPanelSection = "xbox") {
    section.value = target;
    open.value = true;
  }

  function hide() {
    open.value = false;
  }

  function toggle(target: AccountPanelSection = "xbox") {
    if (open.value) {
      hide();
      return;
    }
    show(target);
  }

  return { open, section, show, hide, toggle };
}
