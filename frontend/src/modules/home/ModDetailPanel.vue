<script setup lang="ts">
// 原生模块 / 模组共用的右侧详情面板。
//
// 触屏没有 hover：启用 / 停用 / 删除都放在这里，列表行只负责选中。
// 数据全部来自后端枚举结果（`ModView`），前端不拼路径。

import { computed } from "vue";
import { CircleCheck, CircleSlash, Package, Trash2 } from "@lucide/vue";

import { useI18n } from "../../i18n";
import CoButton from "../../components/ui/CoButton.vue";
import CoContentIcon from "../../components/ui/CoContentIcon.vue";
import type { ModView } from "../../api/home";

const props = defineProps<{
  mod: ModView | null;
  kind: "native" | "mod";
  busy?: boolean;
}>();

const emit = defineEmits<{
  toggle: [enabled: boolean];
  remove: [];
}>();

const { t } = useI18n();

const prefix = computed(() =>
  props.kind === "native" ? "module.home.native_modules.detail" : "module.home.mods.detail_panel",
);

const emptyText = computed(() => t(`${prefix.value}.empty`));
const description = computed(() => {
  const text = props.mod?.description.trim();
  return text || t(`${prefix.value}.no_description`);
});
</script>

<template>
  <div class="detail">
    <div v-if="!mod" class="detail__empty">
      <Package :size="26" :stroke-width="1.4" />
      <span>{{ emptyText }}</span>
    </div>

    <template v-else>
      <div class="detail__scroll">
        <header class="detail__head">
          <span class="detail__icon"><CoContentIcon :name="mod.name" :src="mod.icon" /></span>
          <div class="detail__title">
            <h2>{{ mod.name }}</h2>
            <span :class="['detail__status', { 'detail__status--off': !mod.enabled }]">
              {{ mod.enabled ? t("module.home.native_modules.enabled") : t("module.home.native_modules.disabled") }}
            </span>
          </div>
        </header>

        <dl class="detail__info">
          <div><dt>{{ t(`${prefix}.version`) }}</dt><dd>{{ mod.version || "—" }}</dd></div>
          <div><dt>{{ t(`${prefix}.type`) }}</dt><dd>{{ mod.mod_type || "—" }}</dd></div>
          <div><dt>{{ t(`${prefix}.author`) }}</dt><dd>{{ mod.author || "—" }}</dd></div>
          <div><dt>{{ t(`${prefix}.entry`) }}</dt><dd>{{ mod.entry || "—" }}</dd></div>
          <div><dt>{{ t(`${prefix}.folder`) }}</dt><dd>{{ mod.folder }}</dd></div>
          <div><dt>{{ t(`${prefix}.path`) }}</dt><dd class="detail__path">{{ mod.path }}</dd></div>
        </dl>

        <section class="detail__description">
          <h4>{{ t(`${prefix}.description`) }}</h4>
          <p>{{ description }}</p>
        </section>

        <footer class="detail__actions">
          <CoButton
            :variant="mod.enabled ? 'secondary' : 'primary'"
            :disabled="busy"
            @click="emit('toggle', !mod.enabled)"
          >
            <CircleSlash v-if="mod.enabled" :size="15" />
            <CircleCheck v-else :size="15" />
            <span>{{ mod.enabled ? t("module.home.native_modules.disable") : t("module.home.native_modules.enable") }}</span>
          </CoButton>
          <CoButton variant="danger" :disabled="busy" @click="emit('remove')">
            <Trash2 :size="15" />
            <span>{{ t("module.home.native_modules.remove") }}</span>
          </CoButton>
        </footer>
      </div>

    </template>
  </div>
</template>

<style scoped>
.detail {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--copper-material-card);
  border-radius: var(--copper-radius-card);
  box-shadow: var(--copper-shadow-card);
  overflow: hidden;
}

.detail__empty {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-3);
  padding: var(--copper-space-6);
  color: var(--copper-text-disabled);
  font-size: var(--copper-font-size-sm);
  text-align: center;
}

.detail__scroll {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-4);
  padding: var(--copper-space-4);
}

.detail__head {
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  min-width: 0;
}

.detail__icon {
  flex: none;
  display: grid;
  place-items: center;
  width: 42px;
  height: 42px;
  overflow: hidden;
  border-radius: var(--copper-radius-sm);
  background: color-mix(in srgb, var(--copper-text) 6%, transparent);
}

.detail__icon :deep(img) {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.detail__title {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.detail__title h2 {
  margin: 0;
  font-size: var(--copper-font-size-lg);
  font-weight: 650;
  line-height: 1.35;
  overflow-wrap: anywhere;
}

.detail__status {
  font-size: var(--copper-font-size-xs);
  color: color-mix(in srgb, var(--copper-accent) 80%, var(--copper-text));
}

.detail__status--off {
  color: var(--copper-text-disabled);
}

.detail__info {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  margin: 0;
}

.detail__info > div {
  display: grid;
  grid-template-columns: 64px minmax(0, 1fr);
  gap: var(--copper-space-3);
  align-items: baseline;
}

.detail__info dt {
  font-size: var(--copper-font-size-xs);
  color: var(--copper-text-disabled);
}

.detail__info dd {
  margin: 0;
  font-size: var(--copper-font-size-sm);
  color: var(--copper-text);
  overflow-wrap: anywhere;
}

.detail__path {
  color: var(--copper-text-secondary) !important;
  line-height: 1.5;
}

.detail__description {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
}

.detail__description h4 {
  margin: 0;
  font-size: var(--copper-font-size-xs);
  font-weight: 600;
  color: var(--copper-text-disabled);
}

.detail__description p {
  margin: 0;
  font-size: var(--copper-font-size-sm);
  line-height: 1.6;
  color: var(--copper-text-secondary);
  overflow-wrap: anywhere;
}

.detail__actions {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  padding-top: var(--copper-space-2);
}

.detail__actions :deep(.co-btn) {
  flex: 1;
  min-width: 0;
  /* 次要操作用轻量底：不再两块厚重实心块。 */
  height: var(--copper-control-h-sm);
  padding: 0 var(--copper-space-3);
  font-size: var(--copper-font-size-sm);
}
</style>
