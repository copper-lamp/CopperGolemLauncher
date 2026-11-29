// Toast 轻提示：全局单例，业务代码经 `useToast().show(...)` 触发。

import { reactive } from "vue";
import { activeErrorReport, reportForMessage } from '../services/errtips';
import { errtipText } from '../services/errtips-messages';
import { useLocaleRef } from '../i18n';

export type ToastKind = "info" | "success" | "error";

/** Toast 上的可选操作按钮（如「立即重启」）。 */
export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface ToastItem {
  id: number;
  kind: ToastKind;
  /** 标题。需要副标题时用换行分隔，宿主会把后续行渲染成说明文字。 */
  message: string;
  /** 自动消失时长：宿主用它驱动底部进度条，必须与定时器保持一致。 */
  durationMs: number;
  /** 创建时刻（毫秒）。堆叠后重新成为前台时，进度条据此接着走。 */
  createdAt: number;
  /** 带操作按钮时，点击条身不再关闭（避免误触丢掉入口）。 */
  action?: ToastAction;
}

interface ToastState {
  items: ToastItem[];
}

const state = reactive<ToastState>({ items: [] });
let nextId = 1;

/** 显示一条轻提示，自动消失。 */
export function showToast(message: string, kind: ToastKind = "info", durationMs = 2600) {
  const id = nextId++;
  const report = kind === 'error' ? reportForMessage(message) : undefined;
  const locale = useLocaleRef().value;
  const effectiveDuration = report ? Math.max(durationMs, 10_000) : durationMs;
  state.items.push({
    id,
    kind,
    message: report ? errtipText(locale, report.rule) : message,
    durationMs: effectiveDuration,
    createdAt: Date.now(),
    action: report ? { label: errtipText(locale, 'detail'), onClick: () => { activeErrorReport.value = report; } } : undefined,
  });
  setTimeout(() => dismissToast(id), effectiveDuration);
}

export interface ActionToastOptions {
  kind?: ToastKind;
  durationMs?: number;
  action?: ToastAction;
}

/**
 * 显示带操作按钮的提示。
 *
 * 默认停留更久（10s）：这类提示承载的是**唯一的后续入口**（例如「更新已就绪 →
 * 立即重启」），短提示一闪而过就等于没提示。
 */
export function showActionToast(message: string, options: ActionToastOptions = {}) {
  const { kind = "info", durationMs = 10_000, action } = options;
  const id = nextId++;
  state.items.push({ id, kind, message, durationMs, createdAt: Date.now(), action });
  setTimeout(() => dismissToast(id), durationMs);
}

/** 立即移除一条提示。 */
export function dismissToast(id: number) {
  const index = state.items.findIndex((i) => i.id === id);
  if (index >= 0) state.items.splice(index, 1);
}

/** 可组合式入口。 */
export function useToast() {
  return {
    items: state.items,
    info: (message: string) => showToast(message, "info"),
    success: (message: string) => showToast(message, "success"),
    error: (message: string) => showToast(message, "error"),
    action: showActionToast,
    dismiss: dismissToast,
  };
}