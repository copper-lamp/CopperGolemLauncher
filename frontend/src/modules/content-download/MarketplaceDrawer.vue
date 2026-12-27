<script setup lang="ts">
import { onBeforeUnmount, ref, watchPostEffect } from "vue";
import { X } from "@lucide/vue";

const props = defineProps<{ id: string; title: string; closeLabel: string; modal: boolean }>();
const open = defineModel<boolean>({ required: true });
const dialog = ref<HTMLElement | null>(null);
const panel = ref<HTMLElement | null>(null);
const scrim = ref<HTMLElement | null>(null);
const closeButton = ref<HTMLButtonElement | null>(null);
const bodyEl = ref<HTMLElement | null>(null);

function dismiss() {
  open.value = false;
}

let backdropPressed = false;
function onPointerDown(event: PointerEvent) {
  backdropPressed = event.target === event.currentTarget;
}
function onBackdropClick() {
  if (backdropPressed) dismiss();
}

function trackViewport(el: HTMLDialogElement) {
  // Mobile WebViews can shrink only the visual viewport when the IME opens.
  const viewport = window.visualViewport;
  if (!viewport) return;
  const resize = () => {
    el.style.setProperty("--market-drawer-height", viewport.height + "px");
    el.style.setProperty("--market-drawer-top", viewport.offsetTop + "px");
  };
  resize();
  viewport.addEventListener("resize", resize);
  viewport.addEventListener("scroll", resize);
  return () => {
    viewport.removeEventListener("resize", resize);
    viewport.removeEventListener("scroll", resize);
    el.style.removeProperty("--market-drawer-height");
    el.style.removeProperty("--market-drawer-top");
  };
}

let activeDialog: HTMLDialogElement | null = null;
let stopTrackingViewport: (() => void) | undefined;

function closeDialog() {
  const el = activeDialog;
  activeDialog = null;
  stopTrackingViewport?.();
  stopTrackingViewport = undefined;
  el?.classList.remove("market-drawer--visible");
  if (el?.open) el.close();
}

watchPostEffect((onCleanup) => {
  const el = dialog.value;
  const panelEl = panel.value;
  const scrimEl = scrim.value;
  if (activeDialog && activeDialog !== el) closeDialog();
  if (!(el instanceof HTMLDialogElement) || !panelEl || !scrimEl) return;

  if (open.value) {
    backdropPressed = false;
    if (!el.open) {
      // Commit the offscreen styles in the top layer before transitioning in (Chrome 95).
      el.showModal();
      activeDialog = el;
      stopTrackingViewport = trackViewport(el);
      panelEl.getBoundingClientRect();
    }
    el.classList.add("market-drawer--visible");
    closeButton.value?.focus({ preventScroll: true });
    if (bodyEl.value) bodyEl.value.scrollTop = 0;
    return;
  }

  if (!el.open) return;
  el.classList.remove("market-drawer--visible");
  const transitions = [...panelEl.getAnimations(), ...scrimEl.getAnimations()];
  if (!transitions.length) {
    closeDialog();
    return;
  }

  // A reopen reverses the CSS transitions; an earlier leave must not close it.
  let current = true;
  onCleanup(() => { current = false; });
  void Promise.allSettled(transitions.map((transition) => transition.finished)).then(() => {
    if (current && !open.value && activeDialog === el) closeDialog();
  });
});

onBeforeUnmount(closeDialog);
</script>

<template>
  <Teleport to="body" :disabled="!props.modal">
    <component
      :is="props.modal ? 'dialog' : 'div'"
      :id="props.id"
      ref="dialog"
      :class="props.modal ? 'market-drawer' : 'market-drawer-inline'"
      :aria-labelledby="props.modal ? props.id + '-heading' : undefined"
      @pointerdown="onPointerDown"
      @click.self="onBackdropClick"
      @cancel.prevent="dismiss"
    >
      <div v-if="props.modal" ref="scrim" class="market-drawer__scrim" aria-hidden="true" />
      <div ref="panel" class="market-drawer__panel">
        <header v-if="props.modal" class="market-drawer__header">
          <h2 :id="props.id + '-heading'">{{ props.title }}</h2>
          <button ref="closeButton" type="button" :aria-label="props.closeLabel" :title="props.closeLabel" autofocus @click="dismiss">
            <X :size="20" />
          </button>
        </header>
        <div ref="bodyEl" class="market-drawer__body">
          <slot />
        </div>
      </div>
    </component>
  </Teleport>
</template>

<style scoped>
.market-drawer-inline,
.market-drawer-inline > .market-drawer__panel,
.market-drawer-inline > .market-drawer__panel > .market-drawer__body {
  display: contents;
}

.market-drawer {
  --market-drawer-motion: var(--copper-motion-component-exit);
  position: fixed;
  inset: var(--market-drawer-top, 0px) 0 auto;
  width: 100%;
  height: var(--market-drawer-height, 100vh);
  max-width: none;
  max-height: none;
  margin: 0;
  padding: 0;
  border: 0;
  overflow: hidden;
  overflow: clip;
  overscroll-behavior: contain;
  background: transparent;
  color: var(--copper-text);
}

@supports (height: 100dvh) {
  .market-drawer {
    height: var(--market-drawer-height, 100dvh);
  }
}

.market-drawer[open] {
  display: flex;
  justify-content: flex-end;
}

.market-drawer::backdrop {
  background: transparent;
}

/* An element uses the kernel's reduced-motion rules on Chrome 95, unlike ::backdrop. */
.market-drawer > .market-drawer__scrim {
  position: absolute;
  inset: 0;
  pointer-events: none;
  background: var(--copper-overlay);
  opacity: 0;
  transition: opacity var(--market-drawer-motion) var(--copper-easing);
}

.market-drawer > .market-drawer__panel {
  display: flex;
  flex-direction: column;
  width: min(420px, 100%);
  min-width: 0;
  min-height: 0;
  padding: max(var(--copper-space-3), var(--copper-safe-top))
    max(var(--copper-space-3), env(safe-area-inset-right, 0px))
    max(var(--copper-space-3), var(--copper-safe-bottom))
    max(var(--copper-space-3), env(safe-area-inset-left, 0px));
  background: var(--copper-material-wallpaper-popover-tint, var(--copper-bg));
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  box-shadow: var(--copper-shadow-raised);
  transform: translateX(100%);
  transition: transform var(--market-drawer-motion) var(--copper-easing);
}

.market-drawer--visible {
  --market-drawer-motion: var(--copper-motion-component-enter);
}

.market-drawer--visible > .market-drawer__scrim {
  opacity: 1;
}

.market-drawer--visible > .market-drawer__panel {
  transform: translateX(0);
}

.market-drawer__header {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--copper-space-3);
  padding-bottom: var(--copper-space-2);
}

.market-drawer__header h2 {
  margin: 0;
  font-size: var(--copper-font-size-lg);
  overflow-wrap: anywhere;
}

.market-drawer__header button {
  flex: 0 0 44px;
  display: grid;
  place-items: center;
  width: 44px;
  height: 44px;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  cursor: pointer;
}

.market-drawer__header button:hover {
  background: var(--copper-surface-3);
}

.market-drawer__body {
  flex: 1;
  min-height: 0;
  overflow: auto;
  overscroll-behavior: contain;
  padding: 2px;
}
</style>
