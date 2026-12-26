<script setup lang="ts">
// Toast 宿主：渲染全局轻提示（顶部居中，自动消失）。
//
// 视觉对齐参考稿：最新一条是前台卡片，更早的提示收在它后面，只露出堆叠边缘；
// 前台卡片依次是标题、可选说明、操作按钮、关闭按钮，底部用进度条表示剩余时间。
// 动效由 motion-v 负责，堆叠位移和透明度走 CSS 过渡。

import { computed, onMounted, onUnmounted } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { AnimatePresence, motion } from "motion-v";
import { X } from "@lucide/vue";
import { showActionToast, useToast, type ToastItem } from "../composables/useToast";
import { motionEnabled } from "../composables/useVisualPreferences";
import { useI18n } from "../i18n";

const { items, dismiss } = useToast();
const { t } = useI18n();
let closed = false;
let unlisten: UnlistenFn | undefined;
onMounted(() => {
  void listen<{ source: string; message: string; kind: ToastItem["kind"] }>("sdk-extension-notice", ({ payload }) => {
    if (closed || !payload || typeof payload.source !== "string" || typeof payload.message !== "string") return;
    const kind = payload.kind === "error" || payload.kind === "success" ? payload.kind : "info";
    showActionToast(payload.source + "\n" + payload.message, { kind, durationMs: 4000 });
  }).then(stop => {
    if (closed) stop();
    else unlisten = stop;
  }).catch(error => console.warn("Could not subscribe to extension notices", error));
});
onUnmounted(() => { closed = true; unlisten?.(); });

/** 后面最多露出的堆叠层数；再多也只是重复的边，没有信息量。 */
const MAX_STACK_DEPTH = 4;

/** 最后加入的一条是前台卡片。 */
const frontId = computed<number | null>(() => (items.length ? items[items.length - 1].id : null));

function isFront(item: ToastItem): boolean {
  return item.id === frontId.value;
}

/** 越靠前的提示深度越大；深度只用于错位和缩放。 */
function depthFor(index: number): number {
  return Math.min(Math.max(items.length - 1 - index, 0), MAX_STACK_DEPTH);
}

/** 消息第一行是标题，其余行是说明。 */
function titleOf(item: ToastItem): string {
  return item.message.split(/\r?\n/, 1)[0] ?? "";
}

function descriptionOf(item: ToastItem): string {
  const index = item.message.search(/\r?\n/);
  return index >= 0 ? item.message.slice(index + 1).trim() : "";
}

/** 执行操作按钮：先移除提示再执行，避免回调失败时提示还挂在屏幕上。 */
function runAction(item: ToastItem) {
  const action = item.action;
  if (!action) return;
  dismiss(item.id);
  action.onClick();
}

/** 点击条身关闭：带操作入口的提示不响应条身点击，避免误触丢掉入口。 */
function onCardClick(item: ToastItem) {
  if (!isFront(item) || item.action) return;
  dismiss(item.id);
}

/**
 * 进度条按「创建时刻 + 总时长」定位。
 *
 * 提示可能先作为堆叠层等待，成为前台时已经过去一部分时间；用负的 animation-delay
 * 让它从正确的剩余位置开始，而不是重新走一遍满格。
 */
function progressStyle(item: ToastItem): Record<string, string> {
  const duration = Math.max(item.durationMs, 1);
  const elapsed = Math.min(Math.max(Date.now() - item.createdAt, 0), duration);
  return {
    "--toast-duration": `${duration}ms`,
    "--toast-elapsed": `${elapsed}ms`,
  };
}

const enterTransition = computed(() =>
  motionEnabled.value
    ? { type: "spring" as const, stiffness: 420, damping: 32, mass: 0.9 }
    : { duration: 0 },
);

const exitTransition = computed(() =>
  motionEnabled.value ? { duration: 0.16, ease: [0.4, 0, 1, 1] as const } : { duration: 0 },
);

const enterState = computed(() =>
  motionEnabled.value
    ? { opacity: 0, y: -18, scale: 0.96, filter: "blur(4px)" }
    : { opacity: 1 },
);

const restState = computed(() => ({
  opacity: 1,
  y: 0,
  scale: 1,
  filter: "blur(0px)",
  transition: enterTransition.value,
}));

const exitState = computed(() =>
  motionEnabled.value
    ? { opacity: 0, y: -10, scale: 0.96, filter: "blur(3px)", transition: exitTransition.value }
    : { opacity: 0, transition: { duration: 0 } },
);
</script>

<template>
  <Teleport to="body">
    <div class="toast-host" :class="{ 'toast-host--reduced': !motionEnabled }">
      <AnimatePresence :initial="motionEnabled">
        <motion.div
          v-for="(item, index) in items"
          :key="item.id"
          class="toast-slot"
          :style="{ zIndex: index + 1 }"
          :initial="enterState"
          :animate="restState"
          :exit="exitState"
        >
          <div
            class="toast"
            :class="[
              'toast--' + item.kind,
              { 'toast--front': isFront(item), 'toast--action': item.action },
            ]"
            :style="{ '--depth': depthFor(index) }"
            :aria-hidden="!isFront(item)"
            :inert="!isFront(item)"
            @click="onCardClick(item)"
          >
            <div class="toast__main">
              <div class="toast__text">
                <p class="toast__title">{{ titleOf(item) }}</p>
                <p v-if="descriptionOf(item)" class="toast__description">
                  {{ descriptionOf(item) }}
                </p>
              </div>
              <div class="toast__side">
                <button
                  v-if="item.action"
                  class="toast__action"
                  type="button"
                  @click.stop="runAction(item)"
                >
                  {{ item.action.label }}
                </button>
                <button
                  class="toast__close"
                  type="button"
                  :aria-label="t('common.close')"
                  @click.stop="dismiss(item.id)"
                >
                  <X :size="15" />
                </button>
              </div>
            </div>
            <div v-if="isFront(item)" class="toast__progress" aria-hidden="true">
              <span class="toast__progress-fill" :style="progressStyle(item)" />
            </div>
          </div>
        </motion.div>
      </AnimatePresence>
    </div>
  </Teleport>
</template>

<style scoped>
.toast-host {
  position: fixed;
  top: 52px;
  left: 50%;
  width: min(440px, calc(100vw - 32px));
  transform: translateX(-50%);
  z-index: 1000;
  pointer-events: none;
}

/* 每个提示占同一块位置，靠 --depth 往左上错位；只有前台卡片可交互。 */
.toast-slot {
  position: absolute;
  top: 0;
  left: 0;
  width: 100%;
  pointer-events: none;
}

.toast {
  position: relative;
  width: 100%;
  min-height: 74px;
  padding: 14px 14px 16px 16px;
  border: 0;
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  box-shadow: var(--copper-shadow-raised);
  color: var(--copper-text);
  pointer-events: none;
  transform-origin: 50% 100%;
  transform: translateY(calc(var(--depth) * -10px)) scale(calc(1 - var(--depth) * 0.04));
  opacity: calc(1 - var(--depth) * 0.07);
  transition:
    transform 260ms var(--copper-easing),
    opacity 220ms var(--copper-easing);
  will-change: transform, opacity;
}

.toast--front {
  pointer-events: auto;
  cursor: pointer;
}

.toast--front.toast--action {
  cursor: default;
}

.toast-host--reduced .toast {
  transition: none;
}

.toast__main {
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  transition: opacity 140ms var(--copper-easing);
}

/* 堆叠层只露卡片边缘，不重复展示正文。 */
.toast:not(.toast--front) .toast__main {
  opacity: 0;
}

.toast__text {
  display: flex;
  flex: 1;
  min-width: 0;
  flex-direction: column;
  gap: 2px;
}

.toast__title {
  margin: 0;
  font-size: var(--copper-font-size-lg);
  font-weight: 600;
  line-height: 1.4;
  overflow-wrap: anywhere;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}

.toast__description {
  margin: 0;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-md);
  line-height: 1.45;
  overflow-wrap: anywhere;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}

.toast__side {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  gap: 6px;
}

/* 操作按钮：微色阶底代替描边，和参考稿的浅灰按钮保持同一层级关系。 */
.toast__action {
  height: 30px;
  padding: 0 12px;
  border: 0;
  border-radius: 9px;
  background: color-mix(in srgb, var(--copper-text) 7%, transparent);
  box-shadow: var(--copper-shadow-subtle);
  color: var(--copper-text);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.toast__action:hover {
  background: color-mix(in srgb, var(--copper-text) 12%, transparent);
}

.toast__action:active {
  transform: scale(0.96);
}

.toast__close {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  padding: 0;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.toast__close:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.toast__close:active {
  transform: scale(0.92);
}

.toast__action:focus-visible,
.toast__close:focus-visible {
  outline: 2px solid color-mix(in srgb, var(--copper-accent) 68%, transparent);
  outline-offset: 2px;
}

.toast__progress {
  position: absolute;
  right: 0;
  bottom: 0;
  left: 0;
  height: 2px;
  border-radius: 0 0 var(--copper-radius-card) var(--copper-radius-card);
  background: color-mix(in srgb, var(--copper-text) 8%, transparent);
  overflow: hidden;
  pointer-events: none;
}

.toast__progress-fill {
  display: block;
  width: 100%;
  height: 100%;
  background: color-mix(in srgb, var(--copper-text) 52%, transparent);
  transform-origin: left center;
  animation: toast-progress var(--toast-duration) linear forwards;
  animation-delay: calc(-1 * var(--toast-elapsed));
}

@keyframes toast-progress {
  from {
    transform: scaleX(1);
  }
  to {
    transform: scaleX(0);
  }
}
</style>
