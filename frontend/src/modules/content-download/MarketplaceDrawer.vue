<script setup lang="ts">
import { onBeforeUnmount, ref, watchPostEffect } from "vue";
import { X } from "@lucide/vue";

const props = defineProps<{ id: string; title: string; closeLabel: string; modal: boolean }>();
const open = defineModel<boolean>({ required: true });
const dialog = ref<HTMLElement | null>(null);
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

watchPostEffect((onCleanup) => {
  const el = dialog.value;
  if (!(el instanceof HTMLDialogElement)) return;
  if (!open.value) {
    if (el.open) el.close();
    return;
  }

  // A body-level modal avoids the route transition's clipping and blocks background focus.
  if (!el.open) {
    backdropPressed = false;
    el.showModal();
  }
  closeButton.value?.focus({ preventScroll: true });
  if (bodyEl.value) bodyEl.value.scrollTop = 0;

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
  onCleanup(() => {
    viewport.removeEventListener("resize", resize);
    viewport.removeEventListener("scroll", resize);
    el.style.removeProperty("--market-drawer-height");
    el.style.removeProperty("--market-drawer-top");
  });
});

onBeforeUnmount(() => {
  const el = dialog.value;
  if (el instanceof HTMLDialogElement && el.open) el.close();
});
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
      <div class="market-drawer__panel">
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
  position: fixed;
  inset: var(--market-drawer-top, 0px) 0 auto;
  width: 100%;
  height: var(--market-drawer-height, 100dvh);
  max-width: none;
  max-height: none;
  margin: 0;
  padding: 0;
  border: 0;
  overflow: hidden;
  overscroll-behavior: contain;
  background: transparent;
  color: var(--copper-text);
}

.market-drawer[open] {
  display: flex;
  justify-content: flex-end;
}

.market-drawer::backdrop {
  background: var(--copper-overlay);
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
  background: var(--copper-bg);
  box-shadow: var(--copper-shadow-raised);
}

.market-drawer[open] .market-drawer__panel {
  animation: market-drawer-enter var(--copper-motion-component-enter) var(--copper-easing) both;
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

@keyframes market-drawer-enter {
  from { transform: translateX(100%); }
}
</style>
