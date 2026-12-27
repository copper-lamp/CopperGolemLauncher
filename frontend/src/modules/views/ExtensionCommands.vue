<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useRoute } from "vue-router";
import { Ellipsis } from "@lucide/vue";
import { shellCommands, type ShellCommand } from "./commands";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";
const route = useRoute(), { t } = useI18n();
const open = ref(false), query = ref("");
const visible = computed(() => [...shellCommands.values()].filter(c => (!c.path || c.path === route.path)
  && (c.slot !== "context" || route.meta.addonModuleId === c.owner)).sort((a,b) => a.key.localeCompare(b.key)));
const quick = computed(() => visible.value.filter(c => c.slot === "route.toolbar" || c.slot === "status").slice(0, 2));
const menu = computed(() => visible.value.filter(c => (c.title() + " " + c.owner).toLowerCase().includes(query.value.toLowerCase())));
watch(() => route.fullPath, () => { open.value = false; });
async function run(c: ShellCommand) {
  open.value = false;
  try { await c.run(); } catch { showToast(t("extensionView.failure"), "error"); }
}
</script>
<template>
  <div v-if="visible.length" class="extension-actions" @keydown.esc="open = false" @focusout="!($event.currentTarget as HTMLElement).contains($event.relatedTarget as Node | null) && (open = false)">
    <button v-for="c in quick" :key="c.key" class="quick" :title="c.owner" @click="run(c)">{{ c.title() }}</button>
    <button :aria-expanded="open" :aria-label="t('extensionView.commands')" @click="open = !open"><Ellipsis :size="18" /></button>
    <section v-if="open" class="extension-menu">
      <input v-model="query" type="search" :aria-label="t('extensionView.search')" :placeholder="t('extensionView.commands')">
      <button v-for="c in menu" :key="c.key" @click="run(c)">{{ c.title() }} <small>{{ c.owner }}</small></button>
    </section>
  </div>
</template>
<style scoped>
.extension-actions { position:relative; display:flex; gap:var(--copper-space-2); -webkit-app-region:no-drag }
.extension-menu { position:absolute; inset-block-start:100%; inset-inline-end:0; display:grid; z-index:50; width:min(320px,75vw); max-height:60vh; overflow:auto; background:var(--copper-surface); box-shadow:var(--copper-shadow); border-radius:var(--copper-radius-md); padding:var(--copper-space-2) }
button,input { font:inherit; color:var(--copper-text); background:transparent; padding:var(--copper-space-2); border:0; border-radius:var(--copper-radius-sm); text-align:start }
button { cursor:pointer; overflow:hidden; text-overflow:ellipsis; white-space:nowrap }
button:hover,input { background:var(--copper-surface-2) }
small { color:var(--copper-text-secondary) }
.quick { max-width:9em }
@media(max-width:1000px) { .quick { display:none } }
</style>
