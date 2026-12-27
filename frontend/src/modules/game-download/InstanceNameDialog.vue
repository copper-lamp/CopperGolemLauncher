<script setup lang="ts">
// 安装确认弹窗：给这次安装的实例命名，确认后投递安装。
//
// 规则来自需求：**不能有同名实例**。判定完全在后端（game_download_instance_check），
// 前端只负责当场把结果翻译成一句人话——两侧各写一套校验规则必然会漂移，而漂移的
// 后果是「目录建出来了，宿主按另一个名字去找」。
//
// 同一个版本可以被安装很多次：每次确认都会新建一个实例，实例之间互相隔离。因此弹窗
// 的初值取后端推荐的可用名（重名时自动加序号），而不是让用户自己撞名字。
//
// 整合包复用同一个弹窗，只是多一个提交回调：确认后关窗、安装进下载中心，
// 不在弹窗里展开进度或说明。

import { computed, onUnmounted, ref, watch } from "vue";
import { LoaderCircle, X } from "@lucide/vue";

import { usePlatform } from "../../composables/usePlatform";
import CoButton from "../../components/ui/CoButton.vue";
import CoTextField from "../../components/ui/CoTextField.vue";
import { showToast } from "../../composables/useToast";
import { useI18n } from "../../i18n";
import type { GameVersionView } from "./api";
import type { PackDialogContext } from "./pack-dialog";
import { playErrorKey, playErrorMessage, playInstall } from "./playApi";
import { useGameDownload } from "./useGameDownload";

const props = defineProps<{
  open: boolean;
  version: GameVersionView | null;
  loader: string | null;
  /** Non-null selects the Play install path (already downloaded). */
  playVersionCode?: number | null;
  /** 非空表示这是整合包安装：同一个命名弹窗，确认后交给回调并关窗。 */
  pack?: PackDialogContext | null;
  /** 整合包提交回调（由内容市场提供，保持模块边界单向）。 */
  install?: ((instance: string) => void) | null;
}>();

const emit = defineEmits<{ "update:open": [value: boolean] }>();

const { t } = useI18n();
const gd = useGameDownload();

const { isWindows } = usePlatform();
const MB_KEY = "module.game-download";
const PACK_KEY = "module.content-download.pack";

const name = ref("");
/** 校验结果：null 表示尚未校验（输入中）/ 无法确认。 */
const available = ref<boolean | null>(null);
const reason = ref<string | null>(null);
const checking = ref(false);
const submitting = ref(false);

/** 校验请求序号：只认最后一次输入的结果，避免快速输入时旧响应覆盖新状态。 */
let checkToken = 0;
let debounce = 0;

const packMode = computed(() => Boolean(props.pack));
const playMode = computed(() => typeof props.playVersionCode === "number");

/** 可以提交：名字非空、已确认可用、且没有正在进行的提交。 */
const canSubmit = computed(
  () => !submitting.value && available.value === true && name.value.trim().length > 0,
);

async function runCheck(raw: string) {
  const token = ++checkToken;
  if (!raw.trim()) {
    available.value = false;
    reason.value = "empty";
    return;
  }
  checking.value = true;
  const result = await gd.checkInstance(raw);
  // 过期的响应直接丢弃。
  if (token !== checkToken) return;
  checking.value = false;
  if (!result) {
    // 查询失败：宁可不让提交，也不能放行一个可能重名的实例。
    available.value = null;
    reason.value = "unknown";
    return;
  }
  available.value = result.available;
  reason.value = result.reason;
  // 后端会规整名字（非法字符收敛为 _），把规整结果显示给用户，
  // 避免「我明明输入的是 A，目录里却是 B」。
  if (result.name !== raw && result.name !== name.value) {
    name.value = result.name;
  }
}

function onInput(value: string) {
  name.value = value;
  available.value = null;
  reason.value = null;
  window.clearTimeout(debounce);
  debounce = window.setTimeout(() => void runCheck(value), 220);
}

/** 每次打开都重新取推荐名并校验（上一次提交可能已经占用了那个名字）。 */
watch(
  () => props.open,
  async (open) => {
    if (!open) return;
    submitting.value = false;
    name.value = "";
    available.value = null;
    reason.value = null;
    if (props.pack) {
      name.value = props.pack.suggestedInstance;
      await runCheck(props.pack.suggestedInstance);
      return;
    }
    if (!props.version) return;
    // Play rows have no manifest slug; the build name is the backend's base name.
    const seed = playMode.value ? props.version.game_version : props.version.id;
    const suggested = await gd.suggestInstance(
      seed,
      props.version.game_version,
      playMode.value ? null : props.loader,
    );
    name.value = suggested;
    await runCheck(suggested);
  },
);

function close() {
  if (submitting.value) return;
  emit("update:open", false);
}

function confirm() {
  if (!canSubmit.value) return;
  const target = name.value.trim();
  if (packMode.value) {
    // 与常规安装一致：确认即投递，随后关窗，进度在下载中心。
    emit("update:open", false);
    props.install?.(target);
    return;
  }
  if (!props.version) return;
  if (playMode.value) {
    submitting.value = true;
    void playInstall(props.playVersionCode as number, target)
      .then(() => {
        emit("update:open", false);
        showToast(t(`${MB_KEY}.toast.installed`, { name: target }), "success");
      })
      .catch((error) => {
        const key = playErrorKey(error);
        showToast(
          key ? t(`${MB_KEY}.play.errors.${key}`) : playErrorMessage(error),
          "error",
        );
      })
      .finally(() => {
        submitting.value = false;
      });
    return;
  }
  submitting.value = true;
  void gd.install(props.version.id, target, props.loader).then((ok) => {
    submitting.value = false;
    if (ok) emit("update:open", false);
  });
}

onUnmounted(() => {
  window.clearTimeout(debounce);
});
</script>

<template>
  <Teleport to="body">
    <div
      v-if="open && (version || pack)"
      class="name-dialog"
      role="dialog"
      aria-modal="true"
      @click.self="close"
    >
      <div class="name-dialog__card">
        <header class="name-dialog__header">
          <h2 class="name-dialog__title">
            {{ packMode ? t(PACK_KEY + ".installTitle") : t(MB_KEY + ".dialog.title") }}
          </h2>
          <button class="name-dialog__close" :title="t('common.close')" @click="close">
            <X :size="16" />
          </button>
        </header>

        <div class="name-dialog__body">
          <p v-if="!packMode" class="name-dialog__version">
            {{ version ? version.game_version : t(MB_KEY + ".detailTitle") }}
          </p>
          <p v-if="!packMode" class="name-dialog__intro">{{ t(MB_KEY + ".dialog.intro") }}</p>

          <label class="name-dialog__field">
            <span class="name-dialog__label">{{ t(MB_KEY + ".dialog.field_name") }}</span>
            <CoTextField
              :model-value="name"
              :placeholder="t(MB_KEY + '.dialog.name_placeholder')"
              :disabled="submitting"
              @update:modelValue="onInput"
              @enter="confirm"
            />
          </label>

          <p v-if="checking" class="name-dialog__hint">
            <LoaderCircle :size="12" class="spin" />
            {{ t(MB_KEY + ".dialog.checking") }}
          </p>
          <p v-else-if="reason" class="name-dialog__hint name-dialog__hint--error">
            {{ t(MB_KEY + ".dialog.reason." + reason) }}
          </p>
          <p v-else-if="available" class="name-dialog__hint name-dialog__hint--ok">
            {{ t(MB_KEY + ".dialog.available") }}
          </p>
        </div>

        <footer class="name-dialog__footer">
          <CoButton variant="ghost" :disabled="submitting" @click="close">
            {{ t("common.cancel") }}
          </CoButton>
          <CoButton variant="primary" :disabled="!canSubmit" @click="confirm">
            <LoaderCircle v-if="submitting" :size="14" class="spin" />
            {{ packMode ? t("common.confirm") : t(`${MB_KEY}.${isWindows ? "actions.install" : "dialog.confirm"}`) }}
          </CoButton>
        </footer>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.name-dialog {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: flex;
  align-items: center;
  justify-content: center;
  background: var(--copper-overlay);
  animation: name-dialog-fade var(--copper-duration) var(--copper-easing);
}

.name-dialog__card {
  width: min(420px, calc(100vw - 48px));
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  border: 0;
  border-radius: var(--copper-radius-card);
  box-shadow: var(--copper-shadow-card);
  animation: name-dialog-pop var(--copper-duration) var(--copper-easing);
  overflow: hidden;
}

.name-dialog__header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: var(--copper-space-4) var(--copper-space-4) 0;
}

.name-dialog__title {
  font-size: var(--copper-font-size-lg);
  font-weight: 600;
}

.name-dialog__close {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  border: none;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.name-dialog__close:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.name-dialog__body {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  padding: var(--copper-space-4);
}

.name-dialog__version {
  margin: 0;
  font-size: var(--copper-font-size-md);
  font-weight: 600;
}

.name-dialog__intro {
  margin: 0;
  font-size: var(--copper-font-size-sm);
  color: var(--copper-text-secondary);
}

.name-dialog__field {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-1);
  min-width: 0;
}

.name-dialog__label {
  font-size: var(--copper-font-size-sm);
  color: var(--copper-text-secondary);
}

.name-dialog__hint {
  display: flex;
  align-items: center;
  gap: 5px;
  margin: 0;
  font-size: var(--copper-font-size-xs);
  color: var(--copper-text-disabled);
}

.name-dialog__hint--error {
  color: var(--copper-danger);
}

.name-dialog__hint--ok {
  color: var(--copper-success);
}

.name-dialog__footer {
  display: flex;
  justify-content: flex-end;
  gap: var(--copper-space-2);
  padding: var(--copper-space-3) var(--copper-space-4);
  background: var(--copper-material-inset, var(--copper-surface-2));
}

.spin {
  animation: spin 1.2s linear infinite;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}

@keyframes name-dialog-fade {
  from {
    opacity: 0;
  }
  to {
    opacity: 1;
  }
}

@keyframes name-dialog-pop {
  from {
    opacity: 0;
    transform: scale(0.96);
  }
  to {
    opacity: 1;
    transform: scale(1);
  }
}

</style>
