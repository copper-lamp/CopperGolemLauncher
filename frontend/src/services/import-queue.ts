import { ref } from 'vue';
import { importsCancel, importsPick, type ImportFailure, type ImportPreview, type ImportScan } from '../api/imports';
import { showToast } from '../composables/useToast';
import { currentPlatform } from '../composables/usePlatform';
import { useImportText } from './import-messages';

/** 本次导入的入口页面；只影响目标实例锁定与类型校验。 */
export type ImportTarget = 'resource' | 'native' | 'mod' | 'extension' | 'auto';

export interface ImportContext {
  target: ImportTarget;
  instance?: string;
  openedAt: number;
  expiresAt: number;
}

/** 队列项沿用预览字段，额外挂上入口上下文。 */
export interface QueuedImport extends ImportPreview {
  context?: ImportContext;
}

export interface QueuedFailure extends ImportFailure {
  context?: ImportContext;
}

export const importQueue = ref<QueuedImport[]>([]);
export const importFailures = ref<QueuedFailure[]>([]);
/** 文件选择器 / 安卓 SAF 复制进行中。 */
export const importPicking = ref(false);
/** 超过等待上限仍未收到结果。 */
export const importPickTimedOut = ref(false);

const PICK_TIMEOUT_MS = 60_000;
const retired = new Set<string>();
let pickContext: ImportContext | null = null;
let pickTimer: ReturnType<typeof setTimeout> | null = null;
let lastTarget: ImportTarget = 'auto';
let lastInstance: string | undefined;

export function retireImport(ticket: string) {
  retired.add(ticket);
  if (retired.size > 512) retired.delete(retired.values().next().value!);
  importQueue.value = importQueue.value.filter(item => item.ticket !== ticket);
}

function clearPickTimer() {
  if (pickTimer) clearTimeout(pickTimer);
  pickTimer = null;
}

function finishPicking() {
  clearPickTimer();
  importPicking.value = false;
  pickContext = null;
}

/** 未收到任何结果时结束等待，前端展示「读取超时」。 */
function armPickTimeout() {
  clearPickTimer();
  pickTimer = setTimeout(() => {
    pickTimer = null;
    pickContext = null;
    importPicking.value = false;
    importPickTimedOut.value = true;
  }, PICK_TIMEOUT_MS);
}

/** 页面类型校验：选错页面的文件不进入确认面板，而是给出明确原因。 */
function matchesTarget(target: ImportTarget, kind: ImportPreview['kind']): boolean {
  if (target === 'auto') return true;
  if (target === 'extension') return kind === 'module';
  if (target === 'resource') return ['pack', 'addon', 'world', 'template', 'shader'].includes(kind);
  if (target === 'native') return kind === 'native_module';
  return kind === 'mod' || kind === 'native_module';
}

function pushPreview(preview: ImportPreview, context: ImportContext | null) {
  if (retired.has(preview.ticket)) return;
  if (!matchesTarget(context?.target ?? 'auto', preview.kind)) {
    importFailures.value.push({ filename: preview.filename, code: 'wrong_page', context: context ?? undefined });
    // 票据已建成：不提交也不占用队列，直接丢弃后端预览。
    retireImport(preview.ticket);
    void importsCancel(preview.ticket).catch(() => undefined);
    return;
  }
  if (importQueue.value.some(item => item.ticket === preview.ticket)) return;
  importQueue.value.push({ ...preview, context: context ?? undefined });
}

/** 消费一次扫描结果：成功的入队、失败的展示、取消的提示。 */
export function applyImportScan(scan: ImportScan) {
  const context = pickContext;
  for (const preview of scan.previews) pushPreview(preview, context);
  for (const failure of scan.failures) importFailures.value.push({ ...failure, context: context ?? undefined });
  if (scan.cancelled) showToast(useImportText()('cancelledToast'), 'info');
  if (scan.cancelled || scan.previews.length > 0 || scan.failures.length > 0) finishPicking();
}

export function enqueueImports(scan: ImportScan) {
  applyImportScan(scan);
}

export function dismissImportFailures() {
  importFailures.value = [];
  importPickTimedOut.value = false;
}

/** 打开系统文件选择器；安卓端结果由轮询 `imports_pending` 回传。 */
export async function pickGlobalImport(options?: { target?: ImportTarget; instance?: string }) {
  if (importPicking.value) return;
  lastTarget = options?.target ?? 'auto';
  lastInstance = options?.instance;
  const now = Date.now();
  pickContext = { target: lastTarget, instance: lastInstance, openedAt: now, expiresAt: now + PICK_TIMEOUT_MS };
  importPicking.value = true;
  importPickTimedOut.value = false;
  armPickTimeout();
  try {
    const scan = await importsPick();
    applyImportScan(scan);
    // 桌面系统对话框取消时返回空结果；安卓的空结果是「选择器仍在前台」，继续等待。
    if (currentPlatform() !== 'android-arm64' && !scan.cancelled && scan.previews.length === 0 && scan.failures.length === 0) {
      finishPicking();
      showToast(useImportText()('cancelledToast'), 'info');
    }
  } catch (error) {
    finishPicking();
    showToast(String(error), 'error');
  }
}

/** 超时后重新选择：沿用上一次的页面与实例。 */
export function retryGlobalImport() {
  importPickTimedOut.value = false;
  return pickGlobalImport({ target: lastTarget, instance: lastInstance });
}

/** 放弃等待（不关闭系统选择器，只清理启动器的等待状态）。 */
export function cancelImportPicking() {
  finishPicking();
  importPickTimedOut.value = false;
}
