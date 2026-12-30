<script setup lang="ts">
import { onMounted, ref } from 'vue';
import type { PcModPlan } from '../../api/home';
import CoButton from '../../components/ui/CoButton.vue';
import { useI18n } from '../../i18n';
import { pcMessage } from './pcMods';

defineProps<{ plan: PcModPlan }>();
const emit = defineEmits<{ cancel: []; apply: [] }>();
const { t } = useI18n();
const dialog = ref<HTMLDialogElement>();
onMounted(() => dialog.value?.showModal());
</script>

<template>
  <dialog ref="dialog" aria-labelledby="pc-preview-title" @cancel.prevent="emit('cancel')">
    <h3 id="pc-preview-title">{{ pcMessage('preview') }}</h3>
    <ul>
      <li v-for="change in plan.changes" :key="change.key">
        <span>{{ pcMessage(change.kind || (!change.from ? 'install' : !change.to ? 'remove' : 'update')) }} · {{ change.key }}</span>
        <strong>{{ change.from || '—' }} → {{ change.to || '—' }}</strong>
      </li>
    </ul>
    <p v-for="note in plan.notes" :key="note">
      {{ note.startsWith('disabled:') ? t('module.home.mods.pc.disabled', { folder: note.slice(9) }) : pcMessage(note) }}
    </p>
    <p v-if="plan.notes.some(note => note.startsWith('disabled:'))">{{ pcMessage('new_folders') }}</p>
    <footer>
      <CoButton autofocus variant="secondary" @click="emit('cancel')">{{ t('common.cancel') }}</CoButton>
      <CoButton variant="primary" @click="emit('apply')">{{ pcMessage('apply') }}</CoButton>
    </footer>
  </dialog>
</template>

<style scoped>
dialog {
  margin: auto;
  width: min(520px, 90vw);
  max-height: 80vh;
  padding: var(--copper-space-5);
  border: none;
  background: var(--copper-material-popover);
  color: var(--copper-text);
  box-shadow: var(--copper-shadow-card);
  border-radius: var(--copper-radius-card);
  overflow-wrap: anywhere;
}
dialog::backdrop { background: color-mix(in srgb, var(--copper-text) 20%, transparent); }
ul { padding: 0; max-height: 45vh; overflow: auto; }
li, footer { display: flex; gap: var(--copper-space-3); padding-block: var(--copper-space-2); }
li { justify-content: space-between; }
li:nth-child(odd) { background: var(--copper-hover); }
footer { justify-content: end; }
p { color: var(--copper-text-secondary); }
</style>
