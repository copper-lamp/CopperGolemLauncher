<script setup lang="ts">
// 开始页 · 世界卡片列表：可拖拽排序、可置顶、单张手风琴展开。
//
// 交互契约（已与用户确认）：
// - **整张卡片都能拖**：指针移动超过阈值才进入拖拽，单击仍然是展开；
// - **展开是手风琴**：只有被点的那张卡从行高过渡到封面高，下方卡片跟着下移，
//   上方卡片与列表容器背景不动 —— 不再做整列表高度动画、也不整体淡出；
// - **置顶是独立分组**，排在最上方，组内顺序就是置顶顺序；
// - **封面保持原色**：不再叠灰、不套 grayscale，只在底部压一层很轻的黑色渐变，
//   让标题与按钮在亮色封面上也能读。
//
// 排序持久化分两份设置：
// - `home.dashboard.pinned`：置顶条目，顺序即展示顺序；
// - `home.dashboard.order`：用户手动排过的完整顺序。从未排过的条目按
//   「世界先于服务器、名称自然序」补在手动顺序之后，第一次打开也有稳定顺序。
//
// 拖拽使用 motion-v 的 ReorderGroup：它自带「拖到指针下才换位」、拖拽后吞掉 click、
// 以及键盘排序（当前焦点项上空格抓取 / 方向键移动 / Esc 还原）。

import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import {
  Folder,
  Globe2,
  GripVertical,
  LoaderCircle,
  Pin,
  Play,
  Settings2,
} from "@lucide/vue";
import { ReorderGroup, ReorderItem, useDragControls } from "motion-v";

import { useI18n } from "../../i18n";
import { useSettings } from "../../composables/useSettings";
import { motionEnabled } from "../../composables/useVisualPreferences";
import McText from "./McText.vue";
import type { DashboardEntry } from "../../api/home";

const props = defineProps<{
  entries: DashboardEntry[];
  /** 启动 / 停止进行中：封面卡的启动按钮禁用。 */
  busy?: boolean;
}>();

const emit = defineEmits<{ launch: [entry: DashboardEntry] }>();

const { t } = useI18n();
const settings = useSettings();

const SETTINGS_PINNED = "home.dashboard.pinned";
const SETTINGS_ORDER = "home.dashboard.order";

/** 置顶顺序（同时是置顶组的展示顺序）。 */
const pinned = ref<string[]>([]);
/** 用户手动排过的完整顺序；置顶条目在数组里保留占位，取消置顶时回到原位。 */
const order = ref<string[]>([]);

const expandedId = ref<string | null>(null);
const menuFor = ref<string | null>(null);
const previewIndex = ref<Record<string, number>>({});
const flashingId = ref<string | null>(null);

const rootEl = ref<HTMLElement | null>(null);

type GroupKind = "pinned" | "recommended";

function toIds(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter((id): id is string => typeof id === "string");
}

function readSettings() {
  pinned.value = toIds(settings.get<unknown>(SETTINGS_PINNED, []));
  order.value = toIds(settings.get<unknown>(SETTINGS_ORDER, []));
}

// ---------------------------------------------------------------- 排序

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

/** 未排过序时的自动顺序：世界在前、服务器在后，同类按名称自然序。 */
function autoRank(a: DashboardEntry, b: DashboardEntry): number {
  if (a.kind !== b.kind) return a.kind === "world" ? -1 : 1;
  const byName = collator.compare(a.name, b.name);
  if (byName !== 0) return byName;
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/**
 * 完整展示顺序：手动顺序里仍存在的条目在前，没排过的自动条目补在末尾。
 *
 * 「补在末尾」而不是穿插：用户把某张卡拖到第 2 位，之后新增的世界不该把它顶下去。
 */
const ordered = computed<DashboardEntry[]>(() => {
  const byId = new Map(props.entries.map((entry) => [entry.id, entry]));
  const seen = new Set<string>();
  const result: DashboardEntry[] = [];
  for (const id of order.value) {
    const entry = byId.get(id);
    if (!entry || seen.has(id)) continue;
    seen.add(id);
    result.push(entry);
  }
  const fresh = props.entries.filter((entry) => !seen.has(entry.id)).sort(autoRank);
  return [...result, ...fresh];
});

const pinnedEntries = computed<DashboardEntry[]>(() => {
  const byId = new Map(props.entries.map((entry) => [entry.id, entry]));
  return pinned.value
    .map((id) => byId.get(id))
    .filter((entry): entry is DashboardEntry => Boolean(entry));
});

const normalEntries = computed(() =>
  ordered.value.filter((entry) => !pinned.value.includes(entry.id)),
);

const groups = computed(() =>
  [
    { kind: "pinned" as const, label: t("module.home.default.pinned_group"), items: pinnedEntries.value },
    { kind: "recommended" as const, label: t("module.home.default.recommended"), items: normalEntries.value },
  ].filter((group) => group.items.length > 0),
);

/**
 * 把普通组的新顺序合并回完整顺序：置顶条目的槽位原地保留，其余槽位依次换成新序列，
 * 多出来的（刚扫描到的）条目补在末尾。这样置顶卡的绝对位置不会被普通组拖拽带跑。
 */
function mergeOrder(visible: string[]): string[] {
  const existing = new Set(props.entries.map((entry) => entry.id));
  const pinnedSet = new Set(pinned.value);
  const queue = [...visible];
  const result: string[] = [];
  for (const id of order.value) {
    if (!existing.has(id)) continue;
    if (pinnedSet.has(id)) {
      result.push(id);
      continue;
    }
    const next = queue.shift();
    if (next) result.push(next);
  }
  for (const id of queue) if (!result.includes(id)) result.push(id);
  return result;
}

function reorder(kind: GroupKind, values: unknown) {
  const next = toIds(values);
  if (kind === "pinned") {
    pinned.value = next;
    void settings.set(SETTINGS_PINNED, next);
    return;
  }
  const merged = mergeOrder(next);
  order.value = merged;
  void settings.set(SETTINGS_ORDER, merged);
}

// ---------------------------------------------------------------- 置顶

function isPinned(entry: DashboardEntry): boolean {
  return pinned.value.includes(entry.id);
}

let flashTimer = 0;

function flash(id: string) {
  flashingId.value = id;
  window.clearTimeout(flashTimer);
  flashTimer = window.setTimeout(() => {
    flashingId.value = null;
  }, 520);
}

function togglePin(entry: DashboardEntry) {
  const wasPinned = pinned.value.includes(entry.id);

  // 置顶前先把「当前位置」固化进完整顺序：没排过序的条目本来不在 order 里，
  // 取消置顶时会掉到自动排序的末尾。固化之后它能回到原来的槽位。
  if (!wasPinned && !order.value.includes(entry.id)) {
    const base = ordered.value.map((item) => item.id);
    order.value = base;
    void settings.set(SETTINGS_ORDER, base);
  }

  const next = wasPinned
    ? pinned.value.filter((id) => id !== entry.id)
    : [entry.id, ...pinned.value];
  pinned.value = next;
  menuFor.value = null;
  flash(entry.id);
  void settings.set(SETTINGS_PINNED, next);
}

// ---------------------------------------------------------------- 预览图

function previewOf(entry: DashboardEntry): string | null {
  const images = entry.images ?? [];
  if (images.length === 0) return entry.image_data_url;
  const index = previewIndex.value[entry.id] ?? 0;
  return images[index % images.length] ?? entry.image_data_url;
}

function cyclePreview(entry: DashboardEntry) {
  const images = entry.images ?? [];
  if (images.length <= 1) return;
  const index = previewIndex.value[entry.id] ?? 0;
  previewIndex.value = { ...previewIndex.value, [entry.id]: (index + 1) % images.length };
}

function toggleMenu(entry: DashboardEntry) {
  menuFor.value = menuFor.value === entry.id ? null : entry.id;
}

// ---------------------------------------------------------------- 展开 / 拖拽

/**
 * 拖拽结束后的短时间窗口内忽略 click。
 *
 * ReorderGroup 只会吞掉「真的换过位」的 click；拖了一下又回到原位时浏览器仍会补一个
 * click，那会把卡片误展开。拖拽开始与结束都刷新这个窗口，指针拖动本身也有 3px 阈值，
 * 所以正常单击不会被挡。
 */
let dragGuardUntil = 0;
let layoutTimer = 0;

// ---------------------------------------------------------------- 长按拖拽

/**
 * 长按 350ms 才进入拖拽；短按仍然是展开/收起。
 *
 * ReorderItem 的 dragListener 默认会在 pointerdown 时立刻启动拖拽，指针稍微一动
 * 卡片就被拎起来，单击手感很差。这里关掉内置监听，改为长按计时结束后通过
 * dragControls.start 显式启动；每张卡使用独立的控制器，避免一个控制器同时拖动
 * 整个列表。
 */
const LONG_PRESS_MS = 350;
const LONG_PRESS_TOLERANCE = 8;

const dragControlsById = new Map<string, ReturnType<typeof useDragControls>>();
const holdingId = ref<string | null>(null);

let pressTimer = 0;
let pressEntryId: string | null = null;
let pressPointerId = -1;
let pressStartX = 0;
let pressStartY = 0;
let pressEvent: PointerEvent | null = null;
let longPressTriggered = false;
let touchGuardElement: HTMLElement | null = null;
/** 长按或拖拽结束后，浏览器补发的 click 不能改变展开状态。 */
let suppressClickUntil = 0;

function dragControlsFor(id: string) {
  let controls = dragControlsById.get(id);
  if (!controls) {
    controls = useDragControls();
    dragControlsById.set(id, controls);
  }
  return controls;
}

function clearPressTimer() {
  window.clearTimeout(pressTimer);
  pressTimer = 0;
}

/**
 * 长按成立后阻断触摸滚动。
 *
 * 手指按住卡片时，浏览器仍把这一串触摸当作潜在滚动：一旦判定为滚动就发出
 * pointercancel，拖拽会话当场结束，手感就是「长按刚拎起来就松手了」。
 * 这里在长按成立的那一帧挂上非 passive 的 touchmove 并 preventDefault，
 * 浏览器不再接管手势，卡片才能真正跟手移动；松手或取消时立刻摘掉。
 */
function blockTouchScroll(event: TouchEvent) {
  if (longPressTriggered && event.cancelable) event.preventDefault();
}

function attachTouchGuard() {
  // 仅阻止当前被长按的卡片上的滚动手势，不能在 window 上全局拦截：
  // 若某些 Android WebView 未发送对应 pointerup/cancel，全局守卫会连页面滚动一起禁掉。
  if (!touchGuardElement) return;
  touchGuardElement.addEventListener("touchmove", blockTouchScroll, { passive: false });
  touchGuardElement.addEventListener("touchend", detachTouchGuard, { once: true });
  touchGuardElement.addEventListener("touchcancel", detachTouchGuard, { once: true });
}

function detachTouchGuard() {
  window.removeEventListener("blur", detachTouchGuard);
  const element = touchGuardElement;
  if (!element) return;
  element.removeEventListener("touchmove", blockTouchScroll);
  element.removeEventListener("touchend", detachTouchGuard);
  element.removeEventListener("touchcancel", detachTouchGuard);
  touchGuardElement = null;
}

function releasePressListeners() {
  window.removeEventListener("pointermove", onPressMove);
  window.removeEventListener("pointerup", onPressEnd);
  window.removeEventListener("pointercancel", onPressEnd);
}

/** 长按计时期间先划动就按滚动/普通点击处理，不进入拖拽。 */
function onPressMove(event: PointerEvent) {
  if (event.pointerId !== pressPointerId || longPressTriggered) return;
  const moved = Math.hypot(event.clientX - pressStartX, event.clientY - pressStartY);
  if (moved <= LONG_PRESS_TOLERANCE) return;
  clearPressTimer();
  releasePressListeners();
  detachTouchGuard();
  pressEvent = null;
  pressEntryId = null;
  pressPointerId = -1;
}

function onPressEnd(event: PointerEvent) {
  if (event.pointerId !== pressPointerId) return;
  clearPressTimer();
  releasePressListeners();
  detachTouchGuard();
  if (longPressTriggered) {
    // 长按本身不是点击：松手后的 click 不能切换展开状态。
    suppressClickUntil = performance.now() + 500;
  }
  holdingId.value = null;
  pressEvent = null;
  pressEntryId = null;
  pressPointerId = -1;
}

function onCardPointerDown(entry: DashboardEntry, event: PointerEvent) {
  if (event.pointerType === "mouse" && event.button !== 0) return;
  const target = event.target as HTMLElement | null;
  // 按钮、菜单、输入控件保留原生交互，不启动长按。
  if (target?.closest("button, a, input, textarea, select, [role='button'], [data-no-drag]")) return;
  // 展开卡内部是操作区，暂不参与拖拽；折叠卡可以长按拖动。
  if (expandedId.value === entry.id) return;

  clearPressTimer();
  releasePressListeners();

  pressEntryId = entry.id;
  pressPointerId = event.pointerId;
  pressStartX = event.clientX;
  pressStartY = event.clientY;
  pressEvent = event;
  longPressTriggered = false;
  touchGuardElement = event.currentTarget instanceof HTMLElement ? event.currentTarget : null;

  // 用 window 监听移动/松手：指针移出卡片、移出窗口也能正确收尾。
  window.addEventListener("pointermove", onPressMove, { passive: true });
  window.addEventListener("pointerup", onPressEnd);
  window.addEventListener("pointercancel", onPressEnd);
  window.addEventListener("blur", detachTouchGuard, { once: true });

  pressTimer = window.setTimeout(() => {
    pressTimer = 0;
    if (!pressEvent || pressEntryId !== entry.id) return;
    longPressTriggered = true;
    holdingId.value = entry.id;
    suppressClickUntil = performance.now() + 1200;
    // 必须在启动拖拽前挂上：晚一帧浏览器就可能已经接管手势。
    attachTouchGuard();
    dragControlsFor(entry.id).start(pressEvent, { snapToCursor: true });
  }, LONG_PRESS_MS);
}

/**
 * 只在拖拽期间打开 Framer 的 layout 动画。
 *
 * 展开/收起时卡片高度由 CSS 过渡完成；如果这时 layout 也在测量，Framer 会再叠一层
 * 尺寸动画，展开瞬间会抖一下。拖拽换位又必须靠 layout 做让位动画，所以按需开关。
 */
const layingOut = ref(false);

/**
 * Vue 会把显式传入的 undefined 当成「未提供」，照样套用 layout 的默认值 true，
 * 所以不能用 undefined 关 layout；motion-v 又把 layout 的类型收窄成 true | "position"，
 * 运行时却仍把 false 透传给 Motion。这里保留运行时 false，只做一次类型断言，
 * 避免展开/收起时 Framer 再叠一层 layout 动画。
 */
const itemLayout = computed<true | undefined>(() =>
  layingOut.value ? true : (false as unknown as true),
);

function startDrag() {
  // 按住状态保留到松手：这里清掉会让触摸滚动守卫和按住反馈提前消失。
  dragGuardUntil = performance.now() + 500;
  suppressClickUntil = performance.now() + 500;
  menuFor.value = null;
  window.clearTimeout(layoutTimer);
  layingOut.value = true;
}

function endDrag() {
  dragGuardUntil = performance.now() + 500;
  suppressClickUntil = performance.now() + 500;
  holdingId.value = null;
  detachTouchGuard();
  menuFor.value = null;
  window.clearTimeout(layoutTimer);
  // 换位回弹是弹簧，留够落位时间再关掉 layout。
  layoutTimer = window.setTimeout(() => {
    layingOut.value = false;
  }, 360);
}

function toggleEntry(entry: DashboardEntry) {
  if (performance.now() < dragGuardUntil || performance.now() < suppressClickUntil) return;
  menuFor.value = null;
  expandedId.value = expandedId.value === entry.id ? null : entry.id;
}

/** Enter 展开 / 收起；空格留给 ReorderGroup 做键盘抓取排序。 */
function onEnter(entry: DashboardEntry, event: KeyboardEvent) {
  if (event.target !== event.currentTarget) return;
  event.preventDefault();
  toggleEntry(entry);
}

// ---------------------------------------------------------------- 标题 marquee

const marqueeShift = ref("0px");
const titleOverflow = ref(false);

/** 只量当前展开的那一张，避免 N 次布局抖动。 */
async function measureTitle() {
  await nextTick();
  const el = rootEl.value?.querySelector<HTMLElement>(".world--open .world__title") ?? null;
  if (!el) {
    titleOverflow.value = false;
    marqueeShift.value = "0px";
    return;
  }
  const overflow = el.scrollWidth - el.clientWidth;
  titleOverflow.value = overflow > 4;
  marqueeShift.value = overflow > 4 ? `-${overflow}px` : "0px";
}

watch(expandedId, () => void measureTitle());
watch(
  () => props.entries,
  () => void measureTitle(),
);

// ---------------------------------------------------------------- 生命周期

function onDocumentPointerDown(event: PointerEvent) {
  if (!menuFor.value) return;
  const target = event.target as HTMLElement | null;
  if (target?.closest(".world__menu-wrap")) return;
  menuFor.value = null;
}

let resizeObserver: ResizeObserver | null = null;

onMounted(() => {
  readSettings();
  document.addEventListener("pointerdown", onDocumentPointerDown, true);
  if (rootEl.value) {
    resizeObserver = new ResizeObserver(() => void measureTitle());
    resizeObserver.observe(rootEl.value);
  }
  void measureTitle();
});

onUnmounted(() => {
  document.removeEventListener("pointerdown", onDocumentPointerDown, true);
  resizeObserver?.disconnect();
  resizeObserver = null;
  window.clearTimeout(flashTimer);
  window.clearTimeout(layoutTimer);

  // 长按计时器与 window 监听不随组件卸载自动消失，必须显式收尾。
  clearPressTimer();
  releasePressListeners();
  detachTouchGuard();
  pressEvent = null;
  pressEntryId = null;
  pressPointerId = -1;
  holdingId.value = null;
  dragControlsById.clear();
});
</script>

<template>
  <div ref="rootEl" class="worlds">
    <section v-for="group in groups" :key="group.kind" class="worlds__group">
      <h3 class="worlds__group-title">{{ group.label }}</h3>

      <ReorderGroup
        as="div"
        class="worlds__list"
        axis="y"
        :values="group.items.map((entry) => entry.id)"
        @update:values="reorder(group.kind, $event)"
      >
        <ReorderItem
          v-for="entry in group.items"
          :key="entry.id"
          as="div"
          class="world"
          :class="{
            'world--open': expandedId === entry.id,
            'world--flash': flashingId === entry.id,
            'world--holding': holdingId === entry.id,
            'world--static': !motionEnabled,
          }"
          :value="entry.id"
          :drag="expandedId !== entry.id"
          :drag-listener="false"
          :drag-controls="dragControlsFor(entry.id)"
          :layout="itemLayout"
          :aria-expanded="expandedId === entry.id"
          :while-drag="{ scale: 1.015 }"
          :transition="{ layout: { type: 'spring', stiffness: 320, damping: 25, mass: 0.8 } }"
          @pointerdown="onCardPointerDown(entry, $event)"
          @contextmenu.prevent
          @drag-start="startDrag"
          @drag-end="endDrag"
          @click="toggleEntry(entry)"
          @keydown.enter="onEnter(entry, $event)"
        >
          <!-- 折叠行：缩略图 + 名称 + 类型/版本 + 置顶 + 拖拽把手 -->
          <div class="world__row">
            <span class="world__icon">
              <img v-if="previewOf(entry)" :src="previewOf(entry) ?? ''" alt="" loading="lazy" />
              <Globe2 v-else-if="entry.kind === 'server'" :size="18" :stroke-width="1.9" />
              <Folder v-else :size="18" :stroke-width="1.9" />
            </span>

            <span class="world__text">
              <span class="world__name"><McText :text="entry.name" /></span>
              <span class="world__meta">
                {{ entry.kind === "world" ? t("module.home.default.world") : t("module.home.default.server") }}
                · {{ entry.version }}
              </span>
            </span>

            <button
              type="button"
              class="world__pin"
              :class="{ 'world__pin--active': isPinned(entry) }"
              :title="isPinned(entry) ? t('module.home.default.unpin') : t('module.home.default.pin')"
              :aria-label="isPinned(entry) ? t('module.home.default.unpin') : t('module.home.default.pin')"
              :aria-pressed="isPinned(entry)"
              @click.stop="togglePin(entry)"
            >
              <Pin :size="15" :stroke-width="1.9" :fill="isPinned(entry) ? 'currentColor' : 'none'" />
            </button>

            <GripVertical class="world__grip" :size="16" :stroke-width="1.8" aria-hidden="true" />
          </div>

          <!-- 展开卡：原色封面 + 底部轻渐变 + 大标题 + 设置 / 启动 -->
          <div class="world__open">
            <img v-if="previewOf(entry)" class="world__image" :src="previewOf(entry) ?? ''" alt="" />
            <div v-else class="world__placeholder">
              <Globe2 v-if="entry.kind === 'server'" :size="46" :stroke-width="1.4" />
              <Folder v-else :size="46" :stroke-width="1.4" />
            </div>
            <div class="world__shade" />

            <div class="world__info">
              <span
                class="world__title"
                :class="{ 'world__title--marquee': titleOverflow }"
                :style="{ '--wc-marquee': marqueeShift }"
              >
                <span class="world__title-inner"><McText :text="entry.name" inherit-color /></span>
              </span>
              <span class="world__source">
                {{ entry.kind === "world" ? t("module.home.default.world") : t("module.home.default.server") }}
                · {{ entry.version }}
                <template v-if="entry.detail"> · {{ entry.detail }}</template>
              </span>
            </div>

            <div class="world__actions" @click.stop>
              <div class="world__menu-wrap">
                <button
                  type="button"
                  class="world__icon-btn"
                  :title="t('module.home.default.configure')"
                  :aria-label="t('module.home.default.configure')"
                  @click="toggleMenu(entry)"
                >
                  <Settings2 :size="17" />
                </button>
                <div v-if="menuFor === entry.id" class="world__menu">
                  <button type="button" class="world__menu-item" @click="togglePin(entry)">
                    {{ isPinned(entry) ? t("module.home.default.unpin") : t("module.home.default.pin") }}
                  </button>
                  <button
                    type="button"
                    class="world__menu-item"
                    :disabled="(entry.images?.length ?? 0) <= 1"
                    :title="(entry.images?.length ?? 0) <= 1 ? t('module.home.default.preview_single') : ''"
                    @click="cyclePreview(entry)"
                  >
                    {{ t("module.home.default.switch_preview") }}
                  </button>
                </div>
              </div>

              <button type="button" class="world__play" :disabled="props.busy" @click="emit('launch', entry)">
                <LoaderCircle v-if="props.busy" :size="16" class="spin" />
                <Play v-else :size="15" />
                <span>{{ t("module.home.default.play") }}</span>
              </button>
            </div>
          </div>
        </ReorderItem>
      </ReorderGroup>
    </section>
  </div>
</template>

<style scoped>
.worlds {
  /* 折叠行高与展开卡高都集中在根部，方便容器查询和子元素共用。 */
  container-type: inline-size;
  --wc-row-h: 56px;
  --wc-open-h: 300px;
  --wc-motion: 240ms;

  display: flex;
  flex-direction: column;
  gap: var(--copper-space-4);
  min-width: 0;
}

.worlds__group {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-1);
  min-width: 0;
}

.worlds__group-title {
  padding-inline: var(--copper-space-3);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  font-weight: 600;
  letter-spacing: 0.04em;
  line-height: 1.6;
}

.worlds__list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.world :is(.world__text, .world__info) {
  text-shadow: var(--home-wallpaper-text-shadow, none);
}

.world :is(.world__icon, .world__icon-btn) {
  box-shadow: var(--home-wallpaper-icon-shadow, none);
}

.world :is(.world__pin > svg, .world__grip) {
  filter: var(--home-wallpaper-element-shadow, none);
}

/* 卡片本体就是 ReorderItem 的根节点：高度过渡放这里，下方卡片才会被真实推挤。 */
.world {
  position: relative;
  display: block;
  /* 卡片本身仍是纵向列表项：横向拖动留给页面滚动，纵向长按后才接管。 */
  touch-action: pan-y;
  height: var(--wc-row-h);
  border-radius: var(--copper-radius-md);
  background: transparent;
  overflow: hidden;
  cursor: pointer;
  user-select: none;
  -webkit-user-select: none;
  transition:
    height var(--wc-motion) var(--copper-easing),
    border-radius var(--copper-duration) var(--copper-easing),
    background-color var(--copper-duration) var(--copper-easing),
    box-shadow var(--copper-duration) var(--copper-easing);
}

.world--static {
  transition: none;
}

.world:not(.world--open):hover {
  background: var(--copper-hover);
}

/* 焦点环用外扩阴影，不用 inset：内阴影会被误读成卡片自带的描边/凹陷。 */
.world:focus-visible {
  outline: none;
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--copper-accent) 68%, transparent);
}

/* 长按已触发、还没开始移动：给一点按住反馈，提示可以拖了。 */
.world--holding {
  background: var(--copper-hover);
  cursor: grabbing;
  touch-action: none;
}

.world--holding .world__grip {
  color: var(--copper-accent-text);
  opacity: 1;
}

.world--open {
  /* 预览图是 16:9，卡片高度与之相同：桌面与手机用同一比例。 */
  height: var(--wc-open-h);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-inset, var(--copper-surface-2));
  box-shadow: var(--copper-shadow-card);
  cursor: default;
}

.world--flash {
  animation: world-flash 520ms var(--copper-easing);
}

@keyframes world-flash {
  from {
    box-shadow: 0 0 0 0 color-mix(in srgb, var(--copper-accent) 48%, transparent);
  }
  to {
    box-shadow: 0 0 0 8px transparent;
  }
}

/* ---------------------------------------------------------------- 折叠行 */

.world__row {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  padding: 0 var(--copper-space-2) 0 var(--copper-space-3);
  opacity: 1;
  transform: translateY(0);
  transition:
    opacity 150ms var(--copper-easing),
    transform 150ms var(--copper-easing);
}

.world--open .world__row {
  opacity: 0;
  transform: translateY(-6px);
  pointer-events: none;
}

.world__icon {
  display: grid;
  place-items: center;
  flex: none;
  width: 40px;
  height: 40px;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  overflow: hidden;
}

.world__icon img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.world__text {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}

.world__name {
  overflow: hidden;
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
  line-height: 1.4;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.world__meta {
  overflow: hidden;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  line-height: 1.35;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.world__pin {
  display: grid;
  pointer-events: none;
  place-items: center;
  flex: none;
  width: 30px;
  height: 30px;
  padding: 0;
  border: 0;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
  opacity: 0;
  transition:
    opacity var(--copper-duration-fast) var(--copper-easing),
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.world:hover .world__pin,
.world:focus-within .world__pin,
.world__pin--active {
  opacity: 1;
  pointer-events: auto;
}

/* 触屏没有 hover：让置顶按钮常驻半透明，否则整卡拖拽时根本点不到。 */
@media (hover: none) {
  .world__pin:not(.world__pin--active) {
    opacity: 0.55;
    pointer-events: auto;
  }
}

.world__pin:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.world__pin--active {
  color: var(--copper-accent-text);
}

.world__grip {
  flex: none;
  color: var(--copper-text-disabled);
  opacity: 0.5;
  pointer-events: none;
}

/* ---------------------------------------------------------------- 展开卡 */

.world__open {
  position: absolute;
  inset: 0;
  opacity: 0;
  transform: scale(0.995);
  pointer-events: none;
  transition:
    opacity 160ms var(--copper-easing),
    transform 160ms var(--copper-easing);
}

.world--open .world__open {
  opacity: 1;
  transform: none;
  pointer-events: auto;
  transition-delay: 90ms;
}

.world--static .world__open,
.world--static .world__row {
  transition: none;
}

.world__image {
  position: absolute;
  inset: 0;
  display: block;
  width: 100%;
  height: 100%;
  /* 原色铺满：不叠灰、不灰度，靠底部渐变托文字。 */
  object-fit: cover;
}

.world__placeholder {
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  color: var(--copper-text-disabled);
  background: var(--copper-surface-3);
}

/* 底部操作区保持足够遮罩，亮图也能读清白字。 */
.world__shade {
  position: absolute;
  inset: 0;
  background: linear-gradient(
    to top,
    var(--copper-image-scrim) 0 64px,
    transparent max(128px, 55%)
  );
  pointer-events: none;
}

.world__info {
  position: absolute;
  right: 190px;
  bottom: var(--copper-space-4);
  left: var(--copper-space-4);
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.world__title {
  overflow: hidden;
  color: var(--copper-image-foreground);
  font-size: 24px;
  font-weight: 800;
  line-height: 1.15;
  text-shadow: 0 2px 8px rgba(0, 0, 0, 0.5);
  white-space: nowrap;
}

.world__title-inner {
  display: inline-block;
}

.world__title--marquee .world__title-inner {
  animation: world-marquee 7s var(--copper-easing) infinite alternate;
}

@keyframes world-marquee {
  from {
    transform: translateX(0);
  }
  to {
    transform: translateX(var(--wc-marquee, 0px));
  }
}

.world__source {
  overflow: hidden;
  color: var(--copper-image-foreground);
  font-size: var(--copper-font-size-xs);
  line-height: 1.4;
  text-overflow: ellipsis;
  text-shadow: 0 1px 6px rgba(0, 0, 0, 0.55);
  white-space: nowrap;
}

.world__actions {
  position: absolute;
  right: var(--copper-space-4);
  bottom: var(--copper-space-4);
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
}

.world__menu-wrap {
  position: relative;
}

.world__icon-btn {
  display: grid;
  place-items: center;
  width: 40px;
  height: 40px;
  padding: 0;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: rgba(0, 0, 0, 0.38);
  color: var(--copper-image-foreground);
  cursor: pointer;
  backdrop-filter: blur(8px);
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.world__icon-btn:hover {
  background: rgba(0, 0, 0, 0.56);
}

.world__icon-btn:active {
  transform: scale(0.95);
}

.world__menu {
  position: absolute;
  right: 0;
  bottom: calc(100% + var(--copper-space-2));
  display: flex;
  flex-direction: column;
  min-width: 156px;
  padding: var(--copper-space-1);
  border-radius: var(--copper-radius-md);
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  box-shadow: var(--copper-shadow-raised);
}

.world__menu-item {
  height: 32px;
  padding: 0 var(--copper-space-2);
  border: 0;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text);
  font-family: inherit;
  font-size: var(--copper-font-size-xs);
  text-align: left;
  cursor: pointer;
}

.world__menu-item:hover:not(:disabled) {
  background: var(--copper-hover);
}

.world__menu-item:disabled {
  color: var(--copper-text-disabled);
  cursor: default;
}

.world__play {
  display: inline-flex;
  align-items: center;
  gap: var(--copper-space-1);
  height: 40px;
  padding: 0 var(--copper-space-4);
  border: 0;
  border-radius: var(--copper-radius-full);
  background: var(--copper-accent-action-bg);
  color: var(--copper-accent-action-fg);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
  cursor: pointer;
  box-shadow: var(--home-wallpaper-icon-shadow, var(--copper-shadow-subtle));
  transition:
    box-shadow var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.world__play:hover:not(:disabled) {
  box-shadow: var(--copper-shadow-raised);
  transform: translateY(-1px);
}

.world__play:active:not(:disabled) {
  background-image: none;
  transform: translateY(0) scale(0.98);
}

.world__play:disabled {
  opacity: 0.6;
  cursor: default;
}

.spin {
  animation: spin 900ms linear infinite;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}

/*
 * 展开卡严格按 16:9：以列表宽度（容器内联尺寸）为基准算高度，
 * 与 .world__image 的 object-fit: cover 对齐，预览图不会被裁切。
 * 不支持容器查询单位的旧 WebView 继续用上面的固定高度兜底。
 */
@supports (width: 1cqw) {
  .world--open {
    height: calc(100cqw * 9 / 16);
  }
}

/* 窄容器：标题与按钮收紧，避免撑破单列布局。 */
@container (max-width: 760px) {
  .world {
    --wc-open-h: 220px;
  }

  .world__title {
    font-size: 19px;
  }

  .world__info {
    right: 156px;
    bottom: var(--copper-space-3);
    left: var(--copper-space-3);
  }

  .world__actions {
    right: var(--copper-space-3);
    bottom: var(--copper-space-3);
  }

  .world__icon-btn {
    width: 36px;
    height: 36px;
  }

  .world__play {
    height: 36px;
    padding: 0 var(--copper-space-3);
  }
}

@media (prefers-reduced-motion: reduce) {
  .world,
  .world__row,
  .world__open {
    transition-duration: 0.01ms;
  }

  .world__title--marquee .world__title-inner {
    animation: none;
  }
}
</style>
