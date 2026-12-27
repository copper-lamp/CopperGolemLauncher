<script setup lang="ts">
import { Languages, LoaderCircle, Undo2 } from "@lucide/vue";
import CoButton from "./ui/CoButton.vue";
import { useTranslationMessages } from "../services/translation-messages";
defineProps<{ busy: boolean; translated: boolean; disabled?: boolean; error?: string }>();
const emit = defineEmits<{ toggle: [] }>();
const m = useTranslationMessages();
</script>
<template>
  <div class="translation-action">
    <CoButton variant="secondary" :disabled="disabled && !busy" :title="busy ? m.translating : translated ? m.original : m.translate" :aria-label="busy ? m.translating : translated ? m.original : m.translate" :aria-pressed="translated" @click="emit('toggle')">
      <LoaderCircle v-if="busy" :size="15" class="translation-spin" /><Undo2 v-else-if="translated" :size="15" /><Languages v-else :size="15" /><span class="translation-label">{{ busy ? m.translating : translated ? m.original : '英/中' }}</span>
    </CoButton>
    <span v-if="error" class="translation-error" role="alert" :title="error">{{ m.failed }} · {{ error }}</span>
  </div>
</template>
<style scoped>
.translation-action { position: relative; display: flex; align-items: center; }
.translation-label { white-space: nowrap; }
.translation-error {
  position: absolute;
  z-index: 10;
  inset-block-start: 100%;
  inset-inline-end: 0;
  width: max-content;
  max-width: min(280px, 45vw);
  padding: var(--copper-space-2) var(--copper-space-3);
  border-radius: var(--copper-radius-control);
  background: var(--copper-material-card);
  box-shadow: var(--copper-shadow-raised);
  color: var(--copper-danger);
  font-size: var(--copper-font-size-xs);
  overflow-wrap: anywhere;
}
@media (max-width: 560px) {
  .translation-label { display: none; }
}
.translation-spin { animation: translation-spin .9s linear infinite; }
@keyframes translation-spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .translation-spin { animation: none; } }
</style>
