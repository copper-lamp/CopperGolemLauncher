<script setup lang="ts">
// Toast 宿主：渲染全局轻提示（顶部居中，自动消失）。
// 视觉与进出场走 motion-v：弹性上浮入场、平滑收场，堆叠重排由 layout 动画接管。

import { computed } from "vue";
import { AnimatePresence, motion } from "motion-v";
import { useToast } from "../composables/useToast";
import { motionEnabled } from "../composables/useVisualPreferences";
import { CheckCircle2, AlertTriangle, Info } from "@lucide/vue";

const { items, dismiss } = useToast();

/** 执行操作按钮：先移除提示再执行，避免回调失败时提示还挂在屏幕上。 */
function runAction(item: { id: number; action?: { onClick: () => void } }) {
  const action = item.action;
  if (!action) return;
  dismiss(item.id);
  action.onClick();
}

function iconFor(kind: string) {
  switch (kind) {
    case "success":
      return { icon: CheckCircle2, cls: "is-success" };
    case "error":
      return { icon: AlertTriangle, cls: "is-error" };
    default:
      return { icon: Info, cls: "is-info" };
  }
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
  motionEnabled.value ? { opacity: 0, y: -16, scale: 0.94, filter: "blur(6px)" } : { opacity: 1 },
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
    ? { opacity: 0, y: -8, scale: 0.96, filter: "blur(4px)", transition: exitTransition.value }
    : { opacity: 0, transition: { duration: 0 } },
);
</script>

<template>
  <Teleport to="body">
    <div class="toast-host">
      <AnimatePresence :initial="motionEnabled">
        <motion.div
          v-for="item in items"
          :key="item.id"
          class="toast"
          :class="['toast--' + item.kind, { 'toast--action': item.action }]"
          :layout="motionEnabled"
          :initial="enterState"
          :animate="restState"
          :exit="exitState"
          @click="!item.action && dismiss(item.id)"
        >
          <span class="toast__badge">
            <component :is="iconFor(item.kind).icon" :size="15" class="toast__icon" />
          </span>
          <span class="toast__msg">{{ item.message }}</span>
          <!-- 带操作入口的提示：条身点击不再关闭，否则用户点一下就把入口丢了。 -->
          <button
            v-if="item.action"
            class="toast__action"
            @click.stop="runAction(item)"
          >
            {{ item.action.label }}
          </button>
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
  transform: translateX(-50%);
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--copper-space-2);
  z-index: 1000;
  pointer-events: none;
}

.toast {
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  max-width: 440px;
  padding: 9px var(--copper-space-4) 9px 10px;
  background:
    linear-gradient(
      180deg,
      color-mix(in srgb, var(--copper-surface-3) 88%, var(--copper-surface)) 0%,
      var(--copper-surface) 100%
    );
  border: 0;
  border-radius: var(--copper-radius-card);
  box-shadow: var(--copper-shadow-raised);
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  line-height: 1.45;
  pointer-events: auto;
  cursor: pointer;
  will-change: transform, opacity;
}

.toast:hover {
  background:
    linear-gradient(
      180deg,
      color-mix(in srgb, var(--copper-surface-3) 96%, var(--copper-surface)) 0%,
      color-mix(in srgb, var(--copper-surface) 92%, var(--copper-surface-2)) 100%
    );
}

/* 带操作按钮时条身不可点（避免与按钮抢点击），光标退化为默认。 */
.toast--action {
  cursor: default;
}

/* 图标徽章：用提示语义色做微色阶底，代替描边区分状态。 */
.toast__badge {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  border-radius: var(--copper-radius-full);
  background: color-mix(in srgb, var(--copper-accent) 16%, transparent);
  color: var(--copper-accent);
}

.toast--success .toast__badge {
  background: color-mix(in srgb, var(--copper-success) 16%, transparent);
  color: var(--copper-success);
}

.toast--error .toast__badge {
  background: color-mix(in srgb, var(--copper-danger) 16%, transparent);
  color: var(--copper-danger);
}

.toast__icon {
  display: block;
}

.toast__msg {
  min-width: 0;
  overflow-wrap: anywhere;
}

.toast__action {
  flex-shrink: 0;
  padding: 0 var(--copper-space-3);
  height: 26px;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: color-mix(in srgb, var(--copper-accent) 18%, transparent);
  color: var(--copper-accent);
  font-family: inherit;
  font-size: var(--copper-font-size-xs);
  font-weight: 600;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.toast__action:hover {
  background: color-mix(in srgb, var(--copper-accent) 28%, transparent);
}

.toast__action:active {
  transform: scale(0.96);
}
</style>
