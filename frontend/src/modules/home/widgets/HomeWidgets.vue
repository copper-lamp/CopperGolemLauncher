<script setup lang="ts">
// 开始页 · 小组件栏宿主。
//
// 内置和模块注册的小组件共用这一层外壳与顺序：
// - 顺序与显隐来自内核设置 `home.widgets`（见 docs/模块/开始页/小组件数据契约.md）；
// - 平时只有干净的卡片，管理控件只在「编辑态」出现；
// - 桌面右键空白处打开管理菜单，触屏用常驻的「管理小组件」按钮——卡片全隐藏时
//   仍要留得下恢复入口，否则用户会把自己锁在空栏里；
// - 拖拽只从卡头拖柄开始，卡片正文里的链接、日期格、输入框的指针手势不受影响。
//
// 小组件自身只负责内容与数据；排序、显隐、拖拽、菜单都在这里，避免每个组件各做一套。

import "./widgets.css";

import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  ArrowDown,
  ArrowUp,
  Check,
  Eye,
  EyeOff,
  GripVertical,
  RotateCcw,
  SlidersHorizontal,
} from "@lucide/vue";

import { useI18n } from "../../../i18n";
import { useSettings } from "../../../composables/useSettings";
import type { VersionView } from "../../../api/home";
import CompanionWidget from "./CompanionWidget.vue";
import ModsWidget from "./ModsWidget.vue";
import ContentWidget from "./ContentWidget.vue";
import PlaytimeWidget from "./PlaytimeWidget.vue";
import CalendarWidget from "./CalendarWidget.vue";
import FixedInstanceWidget from "./FixedInstanceWidget.vue";
import { usePlatform } from "../../../composables/usePlatform";
import { getAddonHomeWidgets } from "../../homeWidgetRegistry";
import { BUILTIN_WIDGET_ORDER, completeWidgetOrder, isBuiltinWidget, readWidgetLayout, replaceActiveWidgetOrder } from "./widgetLayout";

const props = defineProps<{
  /** 当前实例名；空字符串表示还没有实例。 */
  selectedName: string;
  /** 当前实例视图（内容卡按它的能力决定显示哪些类型入口）。 */
  version: VersionView | null;
  versions: VersionView[];
  stopping: boolean;
}>();
const emit = defineEmits<{ "select-instance": [name: string]; "stop-instance": [name: string] }>();

const { t } = useI18n();
const settings = useSettings();

type WidgetId = string;
const SETTINGS_KEY = "home.widgets";
const addonWidgets = getAddonHomeWidgets();
const { platform } = usePlatform();
const defaultOrder = computed(() => [
  ...BUILTIN_WIDGET_ORDER.filter(id => id !== "fixed" || platform.value === "windows-x86_64"),
  ...addonWidgets.keys(),
]);
const active = computed(() => new Set(defaultOrder.value));
// Stored preferences survive even when the corresponding widget is unregistered.
const savedOrder = ref<WidgetId[]>([]);
const hidden = ref<WidgetId[]>([]);
const hiddenIds = computed(() => new Set(hidden.value));
const order = computed(() => completeWidgetOrder(savedOrder.value, active.value).filter((id) => active.value.has(id)));
const editing = ref(false);
const dragging = ref<WidgetId | null>(null);
const dropTarget = ref<{ id: WidgetId; after: boolean } | null>(null);
const menu = ref<{ x: number; y: number } | null>(null);
const root = ref<HTMLElement | null>(null);
const widgetList = ref<HTMLElement | null>(null);
let masonryObserver: ResizeObserver | undefined;

function layoutWidgets(): void {
  const list = widgetList.value;
  if (!list) return;
  const cards = list.querySelectorAll<HTMLElement>(":scope > [data-widget-id]");
  const style = getComputedStyle(list);
  if (style.getPropertyValue("--widget-masonry").trim() !== "1") return;
  const gap = Math.ceil(parseFloat(style.columnGap) || 0);
  // Measure at the current column width before writing grid positions.
  const sizes = Array.from(cards, (card) => ({ card, height: Math.max(1, Math.ceil(card.getBoundingClientRect().height)) }));
  const ends = [0, 0];
  for (const { card, height } of sizes) {
    const column = ends[0] <= ends[1] ? 0 : 1;
    const row = `${ends[column] + 1} / span ${height}`;
    const gridColumn = String(column + 1);
    if (card.style.getPropertyValue("--widget-column") !== gridColumn) card.style.setProperty("--widget-column", gridColumn);
    if (card.style.getPropertyValue("--widget-row") !== row) card.style.setProperty("--widget-row", row);
    ends[column] += height + gap;
  }
}

function observeWidgetLayout(): void {
  const list = widgetList.value;
  if (!list || !masonryObserver) return;
  masonryObserver.disconnect();
  masonryObserver.observe(list);
  for (const card of list.querySelectorAll(":scope > [data-widget-id]")) masonryObserver.observe(card);
  layoutWidgets();
}

watch(settings.snapshotReady, (ready) => {
  if (!ready) return;
  const layout = readWidgetLayout(settings.get<unknown>(SETTINGS_KEY, null));
  savedOrder.value = layout.order;
  hidden.value = layout.hidden;
}, { immediate: true });

let pendingWrite = Promise.resolve();
function persist(): void {
  const layout = { order: completeWidgetOrder(savedOrder.value, active.value), hidden: [...hidden.value] };
  savedOrder.value = layout.order;
  // Keep rapid visibility/sort edits in interaction order across async settings writes.
  pendingWrite = pendingWrite.then(async () => { await settings.set(SETTINGS_KEY, layout); });
}

const visible = computed(() => order.value.filter((id) => !hiddenIds.value.has(id)));
const builtinComponents = {
  companion: CompanionWidget,
  mods: ModsWidget,
  content: ContentWidget,
  playtime: PlaytimeWidget,
  calendar: CalendarWidget,
  fixed: FixedInstanceWidget,
};

function titleOf(id: WidgetId): string {
  if (isBuiltinWidget(id)) return t('module.home.widget.' + id + '.title');
  try {
    const title = addonWidgets.get(id)?.title;
    const label = typeof title === "function" ? title() : title;
    return typeof label === "string" && label.trim() ? label : id;
  } catch {
    return id;
  }
}

const componentOf = (id: WidgetId) => isBuiltinWidget(id) ? builtinComponents[id] : addonWidgets.get(id)?.component;

function widgetProps(id: WidgetId): Record<string, unknown> {
  if (id === "fixed") return { versions: props.versions, stopping: props.stopping, onStopInstance: (name: string) => emit("stop-instance", name) };
  if (id === "mods" || id === "content") return { selectedName: props.selectedName, version: props.version };
  if (id === "playtime") return { selectedName: props.selectedName };
  if (id === "calendar") return { versions: props.versions, onSelectInstance: (name: string) => {
    if (props.versions.some((version) => version.name === name)) emit("select-instance", name);
  } };
  return {};
}

// ---------------------------------------------------------------- 显隐

function toggleVisible(id: WidgetId): void {
  if (!active.value.has(id)) return;
  hidden.value = hiddenIds.value.has(id) ? hidden.value.filter((item) => item !== id) : [...hidden.value, id];
  persist();
}

function isVisible(id: WidgetId): boolean {
  return !hiddenIds.value.has(id);
}

function restoreDefaults(): void {
  savedOrder.value = replaceActiveWidgetOrder(savedOrder.value, active.value, defaultOrder.value);
  hidden.value = hidden.value.filter((id) => !active.value.has(id));
  persist();
}

// ---------------------------------------------------------------- 顺序

function saveOrder(list: readonly WidgetId[]): void {
  savedOrder.value = replaceActiveWidgetOrder(savedOrder.value, active.value, list);
  persist();
}

function move(id: WidgetId, delta: number): void {
  const list = [...order.value];
  const from = list.indexOf(id);
  const to = from + delta;
  if (from < 0 || to < 0 || to >= list.length) return;
  list.splice(to, 0, ...list.splice(from, 1));
  saveOrder(list);
}

/** 拖拽落点：把拖起项移动到目标项之前 / 之后。 */
function applyDrop(): void {
  const draggingId = dragging.value;
  const target = dropTarget.value;
  dragging.value = null;
  dropTarget.value = null;
  if (!draggingId || !active.value.has(draggingId) || !target || draggingId === target.id) return;
  const list = order.value.filter((id) => id !== draggingId);
  const index = list.indexOf(target.id);
  if (index < 0) return;
  list.splice(target.after ? index + 1 : index, 0, draggingId);
  saveOrder(list);
}

// ---------------------------------------------------------------- 拖拽（指针）

let activePointer: number | null = null;
let scrollParent: HTMLElement | null = null;
let autoScrollTimer: number | undefined;
let lastPointerX = 0;
let lastPointerY = 0;
const DROP_EDGE = 56;

function findScrollParent(element: HTMLElement | null): HTMLElement | null {
  let node = element?.parentElement ?? null;
  while (node) {
    const style = getComputedStyle(node);
    if (/(auto|scroll)/.test(style.overflowY) && node.scrollHeight > node.clientHeight) return node;
    node = node.parentElement;
  }
  return null;
}

function updateDropTarget(clientX: number, clientY: number): void {
  const list = widgetList.value?.querySelectorAll<HTMLElement>(":scope > [data-widget-id]");
  if (!list) return;
  let best: { id: WidgetId; after: boolean } | null = null;
  for (const element of list) {
    const id = element.dataset.widgetId;
    if (id === undefined || !active.value.has(id)) continue;
    if (id === dragging.value) continue;
    const rect = element.getBoundingClientRect();
    if (clientX < rect.left || clientX > rect.right || clientY < rect.top || clientY > rect.bottom) continue;
    best = { id, after: clientY > rect.top + rect.height / 2 };
    break;
  }
  dropTarget.value = best;
}

/** 指针靠近可视区上下边缘时自动滚动，避免长栏拖不到头。 */
function autoScroll(): void {
  if (dragging.value === null) return;
  const container = scrollParent;
  if (!container) return;
  const rect = container.getBoundingClientRect();
  const delta =
    lastPointerY < rect.top + DROP_EDGE
      ? -14
      : lastPointerY > rect.bottom - DROP_EDGE
        ? 14
        : 0;
  if (delta === 0) {
    stopAutoScroll();
    return;
  }
  container.scrollTop += delta;
  updateDropTarget(lastPointerX, lastPointerY);
  if (autoScrollTimer === undefined) {
    autoScrollTimer = window.setInterval(() => {
      if (dragging.value === null) {
        stopAutoScroll();
        return;
      }
      container.scrollTop += lastPointerY < container.getBoundingClientRect().top + DROP_EDGE ? -14 : 14;
      updateDropTarget(lastPointerX, lastPointerY);
    }, 60);
  }
}

function stopAutoScroll(): void {
  if (autoScrollTimer !== undefined) {
    window.clearInterval(autoScrollTimer);
    autoScrollTimer = undefined;
  }
}

function startDrag(event: PointerEvent, id: WidgetId): void {
  if (!event.isPrimary || event.button !== 0) return;
  const handle = event.currentTarget as HTMLElement;
  handle.setPointerCapture(event.pointerId);
  activePointer = event.pointerId;
  dragging.value = id;
  dropTarget.value = null;
  lastPointerX = event.clientX;
  lastPointerY = event.clientY;
  scrollParent = findScrollParent(root.value);
  event.preventDefault();
}

function moveDrag(event: PointerEvent): void {
  if (dragging.value === null || event.pointerId !== activePointer) return;
  lastPointerX = event.clientX;
  lastPointerY = event.clientY;
  updateDropTarget(event.clientX, event.clientY);
  autoScroll();
}

function finishDrag(event: PointerEvent): void {
  if (dragging.value === null || event.pointerId !== activePointer) return;
  activePointer = null;
  stopAutoScroll();
  applyDrop();
}

function cancelDrag(): void {
  activePointer = null;
  dragging.value = null;
  dropTarget.value = null;
  stopAutoScroll();
}

// ---------------------------------------------------------------- 菜单

function openMenu(event: MouseEvent): void {
  // 卡片内部的输入框、链接、日期格有自己的右键语义（例如复制、浏览器菜单），
  // 只有小组件栏的空白表面才归这里管。
  const target = event.target;
  if (target instanceof Element && target.closest("button, a, input, textarea, select, [contenteditable], [data-widget-own-context]")) return;
  event.preventDefault();
  placeMenu(event.clientX, event.clientY);
}

const MENU_WIDTH = 212;
const MENU_MAX_HEIGHT = 320;
const MENU_MARGIN = 8;

function placeMenu(x: number, y: number): void {
  menu.value = {
    x: Math.max(MENU_MARGIN, Math.min(x, window.innerWidth - MENU_WIDTH - MENU_MARGIN)),
    y: Math.max(MENU_MARGIN, Math.min(y, window.innerHeight - MENU_MAX_HEIGHT - MENU_MARGIN)),
  };
}

function openMenuFromButton(event: MouseEvent): void {
  const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
  placeMenu(rect.right - MENU_WIDTH, rect.bottom + 4);
}

function closeMenu(): void {
  menu.value = null;
}

function onDocumentPointerDown(event: PointerEvent): void {
  if (!menu.value) return;
  const target = event.target;
  if (target instanceof Element && target.closest(".home-widgets__menu")) return;
  closeMenu();
}

function onDocumentKeydown(event: KeyboardEvent): void {
  if (event.key === "Escape") {
    if (menu.value) closeMenu();
    else if (dragging.value) cancelDrag();
    else if (editing.value) editing.value = false;
  }
}

watch(visible, (ids) => {
  if (dragging.value !== null && !ids.includes(dragging.value)) cancelDrag();
  if (dropTarget.value && !ids.includes(dropTarget.value.id)) dropTarget.value = null;
  observeWidgetLayout();
}, { flush: "post" });

onMounted(() => {
  masonryObserver = new ResizeObserver(layoutWidgets);
  observeWidgetLayout();
  document.addEventListener("pointerdown", onDocumentPointerDown, true);
  document.addEventListener("keydown", onDocumentKeydown);
});

onBeforeUnmount(() => {
  masonryObserver?.disconnect();
  document.removeEventListener("pointerdown", onDocumentPointerDown, true);
  document.removeEventListener("keydown", onDocumentKeydown);
  stopAutoScroll();
});
</script>

<template>
  <div
    ref="root"
    :class="[
      'home-widgets',
      { 'home-widgets--editing': editing, 'home-widgets--empty': visible.length === 0 },
    ]"
    :aria-label="t('module.home.widget.manage.title')"
    @contextmenu="openMenu"
  >
    <section v-if="editing" class="home-widgets__editor" :aria-label="t('module.home.widget.manage.order_hint')">
      <header class="home-widgets__editor-head">
        <span class="home-widgets__editor-title">{{ t("module.home.widget.manage.title") }}</span>
        <button type="button" class="home-widget__action" @click="editing = false">
          <Check :size="14" />
          <span>{{ t("module.home.widget.manage.done") }}</span>
        </button>
      </header>
      <div
        v-for="(id, index) in order"
        :key="`editor-${id}`"
        class="home-widgets__editor-row"
      >
        <span class="home-widgets__editor-label">{{ titleOf(id) }}</span>
        <div class="home-widgets__editor-actions">
          <button
            type="button"
            class="home-widgets__icon-button"
            :title="isVisible(id) ? t('module.home.widget.manage.hide') : t('module.home.widget.manage.show')"
            :aria-label="isVisible(id) ? t('module.home.widget.manage.hide') : t('module.home.widget.manage.show')"
            :aria-pressed="isVisible(id)"
            @click="toggleVisible(id)"
          >
            <Eye v-if="isVisible(id)" :size="15" />
            <EyeOff v-else :size="15" />
          </button>
          <button
            type="button"
            class="home-widgets__icon-button"
            :disabled="index === 0"
            :title="t('module.home.widget.manage.move_up')"
            :aria-label="t('module.home.widget.manage.move_up')"
            @click="move(id, -1)"
          >
            <ArrowUp :size="15" />
          </button>
          <button
            type="button"
            class="home-widgets__icon-button"
            :disabled="index === order.length - 1"
            :title="t('module.home.widget.manage.move_down')"
            :aria-label="t('module.home.widget.manage.move_down')"
            @click="move(id, 1)"
          >
            <ArrowDown :size="15" />
          </button>
        </div>
      </div>
      <button type="button" class="home-widgets__manage-button" @click="restoreDefaults">
        <RotateCcw :size="13" />
        <span>{{ t("module.home.widget.manage.restore") }}</span>
      </button>
    </section>

    <div ref="widgetList" class="home-widgets__list">
      <template v-for="id in visible" :key="id">
        <section
          :data-widget-id="id"
          :class="['home-widget', { 'home-widget--dragging': dragging === id,
            'home-widget--drop-before': dropTarget?.id === id && !dropTarget.after,
            'home-widget--drop-after': dropTarget?.id === id && dropTarget.after,
          }]"
        >
          <button
            v-if="editing"
            type="button"
            class="home-widget__handle"
            :title="t('module.home.widget.manage.drag_hint')"
            :aria-label="t('module.home.widget.manage.drag_hint')"
            @pointerdown="startDrag($event, id)"
            @pointermove="moveDrag"
            @pointerup="finishDrag"
            @pointercancel="cancelDrag"
            @keydown.up.prevent="move(id, -1)"
            @keydown.down.prevent="move(id, 1)"
          >
            <GripVertical :size="14" />
          </button>
          <component :is="componentOf(id)" v-bind="widgetProps(id)" />
        </section>
      </template>
    </div>

    <p v-if="visible.length === 0" class="home-widget__state">
      {{ t("module.home.widget.manage.empty") }}
    </p>

    <div class="home-widgets__manage">
      <button
        type="button"
        class="home-widgets__manage-button"
        :aria-expanded="menu !== null"
        @click="(event) => (menu ? closeMenu() : openMenuFromButton(event))"
      >
        <SlidersHorizontal :size="13" />
        <span>{{ t("module.home.widget.manage.button") }}</span>
      </button>
    </div>

    <Teleport to="body">
      <div
        v-if="menu"
        class="home-widgets__menu"
        role="menu"
        :style="{ left: `${menu.x}px`, top: `${menu.y}px` }"
        @contextmenu.prevent
      >
        <p class="home-widgets__menu-hint">{{ t("module.home.widget.manage.visible_hint") }}</p>
        <button
          v-for="id in order"
          :key="`menu-${id}`"
          type="button"
          class="home-widgets__menu-item"
          role="menuitemcheckbox"
          :aria-checked="isVisible(id)"
          @click="toggleVisible(id)"
        >
          <Check :size="14" class="home-widgets__menu-check" :style="{ opacity: isVisible(id) ? 1 : 0.15 }" />
          <span class="home-widgets__editor-label">{{ titleOf(id) }}</span>
        </button>
        <div class="home-widgets__menu-sep" aria-hidden="true" />
        <button
          type="button"
          class="home-widgets__menu-item"
          role="menuitem"
          @click="closeMenu(); editing = true"
        >
          <GripVertical :size="14" />
          <span>{{ t("module.home.widget.manage.reorder") }}</span>
        </button>
        <button
          type="button"
          class="home-widgets__menu-item"
          role="menuitem"
          @click="restoreDefaults(); closeMenu()"
        >
          <RotateCcw :size="14" />
          <span>{{ t("module.home.widget.manage.restore") }}</span>
        </button>
      </div>
    </Teleport>
  </div>
</template>
