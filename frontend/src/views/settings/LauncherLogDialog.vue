<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { Copy, RefreshCw, X } from "@lucide/vue";
import CoButton from "../../components/ui/CoButton.vue";
import { call } from "../../api/core";
import { useI18n } from "../../i18n";

const props = defineProps<{ android: boolean }>();
const emit = defineEmits<{ closed: [] }>();
const { t } = useI18n();
const key = (name: string) => t(`settings.about.logs.${name}`);
const dialog = ref<HTMLDialogElement>();
const area = ref<HTMLTextAreaElement>();
const source = ref<"launcher" | "game_lifecycle">(props.android ? "game_lifecycle" : "launcher");
const result = ref<{ text: string; truncated: boolean }>();
const loading = ref(false);
const failed = ref(false);
const feedback = ref("");
let sequence = 0;

async function refresh() {
  const id = ++sequence;
  result.value = undefined;
  loading.value = true;
  failed.value = false;
  feedback.value = "";
  try {
    const snapshot = await call<{ text: string; truncated: boolean }>("read_launcher_log", { source: source.value });
    if (id !== sequence) return;
    result.value = snapshot;
    await nextTick();
    if (id === sequence && area.value) area.value.scrollTop = area.value.scrollHeight;
  } catch {
    if (id === sequence) failed.value = true;
  } finally {
    if (id === sequence) loading.value = false;
  }
}

async function copy() {
  const text = result.value?.text;
  if (!text) return;
  const id = sequence;
  try {
    await navigator.clipboard.writeText(text);
    if (id === sequence) feedback.value = "copied";
  } catch {
    if (id !== sequence || !area.value) return;
    area.value.focus();
    area.value.select();
    let copied = false;
    try { copied = document.execCommand("copy"); } catch { /* Leave the text selected. */ }
    feedback.value = copied ? "copied" : "copy_manual";
  }
}

onMounted(() => {
  dialog.value?.showModal();
  void refresh();
});
onBeforeUnmount(() => { ++sequence; });
watch(source, refresh, { flush: "sync" });
</script>

<template>
  <Teleport to="body">
    <dialog ref="dialog" class="launcher-log" aria-labelledby="launcher-log-title" @close="emit('closed')">
      <div class="log-layout">
        <!-- 标题与全部控件同一行：日志本身要占满其余高度，控件不再分两行。 -->
        <header class="log-toolbar">
          <h2 id="launcher-log-title">{{ key('title') }}</h2>
          <label class="log-source">
            <span>{{ key('source') }}</span>
            <select v-model="source" :aria-label="key('source')">
              <option value="launcher">{{ key('launcher') }}</option>
              <option v-if="android" value="game_lifecycle">{{ key('game_lifecycle') }}</option>
            </select>
          </label>
          <CoButton variant="ghost" :title="key('refresh')" :disabled="loading" @click="refresh"><RefreshCw :size="15" /><span class="log-label">{{ key('refresh') }}</span></CoButton>
          <CoButton variant="primary" :title="key('copy')" :disabled="!result?.text" @click="copy"><Copy :size="15" /><span class="log-label">{{ key('copy') }}</span></CoButton>
          <CoButton variant="ghost" :title="t('common.close')" :aria-label="t('common.close')" @click="dialog?.close()"><X :size="18" /></CoButton>
        </header>
        <textarea ref="area" class="log-text" :aria-label="key('title')" readonly wrap="soft"
          :value="result?.text ?? ''" :placeholder="loading ? key('loading') : failed ? key('failed') : key('empty')" />
        <footer class="log-footer">
          <span role="status">{{ feedback ? key(feedback) : loading ? key('loading') : failed ? key('failed') : result?.truncated ? key('truncated') : key('privacy') }}</span>
        </footer>
      </div>
    </dialog>
  </Teleport>
</template>


<style scoped>
/* 居中显示，并尽量占满可用区域：窗口越大，日志行数越多。 */
.launcher-log {
  box-sizing: border-box; width: min(1280px, calc(100vw - 16px)); max-width: none;
  height: min(940px, calc(100dvh - 16px)); max-height: none;
  margin: auto;
  padding: 0; border: 0; border-radius: 16px;
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter); color: var(--copper-text);
  box-shadow: 0 18px 60px #0005;
  overflow: hidden;
}
.launcher-log::backdrop { background: #0008; }
.log-layout { box-sizing: border-box; height: 100%; display: grid; grid-template-rows: auto minmax(0, 1fr) auto; gap: 10px; padding: 16px; }
/* 控件压成一行；窄屏时按钮只留图标，绝不换行挤压日志区。 */
.log-toolbar { display: flex; align-items: center; gap: 8px; min-width: 0; flex-wrap: nowrap; }
.log-toolbar h2 { flex: 1 1 auto; min-width: 0; margin: 0; font-size: 20px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.log-source { display: flex; align-items: center; gap: 6px; flex: none; min-width: 0; font-size: 14px; white-space: nowrap; }
.log-source select { min-height: 34px; max-width: 200px; padding: 0 8px; border: 0; border-radius: 8px; background: var(--copper-surface-2, Field); color: inherit; font: inherit; }
.log-text { box-sizing: border-box; width: 100%; height: 100%; min-height: 0; resize: none; border: 0; border-radius: 10px; padding: 12px; background: var(--copper-surface-2, Field); color: inherit; font: 14px/1.55 ui-monospace, Consolas, monospace; user-select: text; -webkit-user-select: text; }
.log-text:focus-visible, .log-source select:focus-visible { outline: 2px solid var(--copper-accent); outline-offset: -2px; }
.log-footer { min-height: 18px; font-size: 12px; color: var(--copper-text-secondary); }
@media (max-width: 720px) {
  .launcher-log { width: calc(100vw - 8px); height: calc(100dvh - 8px); border-radius: 12px; }
  .log-layout { padding: 10px; gap: 8px; }
  .log-toolbar { gap: 4px; }
  .log-toolbar h2 { font-size: 16px; }
  .log-source span, .log-label { display: none; }
  .log-source select { max-width: 128px; }
}
</style>
