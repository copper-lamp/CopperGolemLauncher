<script setup lang="ts">
import { computed } from "vue";
import { Box, ArrowUpRight, ChevronRight, FileBox, Globe, Image, PackageOpen } from "@lucide/vue";
import { useI18n } from "../../../i18n";
import type { ContentKind, VersionView } from "../../../api/home";
import { compatibilityReason, useCompatibilityText } from "../../../services/compatibility-messages";

const props = defineProps<{ selectedName: string; version: VersionView | null }>();
const { t } = useI18n();
const compat = useCompatibilityText();
const tiles = [
  { kind: "resources", icon: Box }, { kind: "behavior", icon: PackageOpen },
  { kind: "worlds", icon: Globe }, { kind: "templates", icon: FileBox },
  { kind: "screenshots", icon: Image },
] satisfies { kind: ContentKind; icon: typeof Box }[];
const allowed = computed(() => !!props.selectedName && !!props.version && (props.version.compatibility?.capabilities.content ?? true));
const blocked = computed(() => compatibilityReason(props.version?.compatibility?.content_disabled_reason ?? props.version?.compatibility?.disabled_reason, compat) || compat("sharedUnavailable"));
function target(kind?: ContentKind) {
  return { name: "version-settings-content", query: { name: props.selectedName, ...(kind ? { kind } : {}) } };
}
</script>

<template>
  <div class="content-shortcuts">
    <header class="home-widget__head">
      <h3 class="home-widget__title">{{ t('module.home.widget.content.title') }}</h3>
      <RouterLink v-if="allowed" class="home-widget__action" :to="target()">
        <span>{{ t('module.home.widget.content.enter') }}</span><ChevronRight :size="14" aria-hidden="true" />
      </RouterLink>
    </header>
    <p v-if="!selectedName" class="home-widget__state">{{ t('module.home.widget.content.no_instance') }}</p>
    <p v-else-if="!allowed" class="home-widget__state" role="status">{{ blocked }}</p>
    <div v-else class="content-shortcuts__tiles">
      <RouterLink v-for="tile in tiles" :key="tile.kind" :to="target(tile.kind)" class="content-shortcuts__tile">
        <component :is="tile.icon" :size="17" :stroke-width="1.75" class="content-shortcuts__icon" />
        <span>{{ t(`module.home.content.types.${tile.kind}`) }}</span>
        <ArrowUpRight :size="13" class="content-shortcuts__arrow" />
      </RouterLink>
    </div>
  </div>
</template>

<style scoped>
.content-shortcuts { display: grid; gap: var(--widget-section-gap); }
.content-shortcuts__tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 112px), 1fr)); gap: 6px; }
.content-shortcuts__tile {
  display: flex; align-items: center; gap: 8px; min-height: 38px; padding: 6px;
  border-radius: var(--copper-radius-md); background: transparent;
  color: var(--copper-text); text-decoration: none; font-size: var(--widget-body-size);
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}
@media (hover: hover) {
  .content-shortcuts__tile:hover { background: var(--copper-hover); }
}
.content-shortcuts__tile:focus-visible { outline: 2px solid var(--copper-accent); }
.content-shortcuts__tile span { flex: 1; overflow-wrap: anywhere; }
.content-shortcuts__icon { color: var(--copper-text-secondary); flex: none; }
.content-shortcuts__arrow { color: var(--copper-text-secondary); flex: none; }
</style>
