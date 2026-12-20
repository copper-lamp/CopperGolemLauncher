<script setup lang="ts">
import { computed, nextTick, ref } from "vue";
import { Star } from "@lucide/vue";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";
import type { ContentItem } from "./api";
import { useMarketFavorites } from "./favorites";

const props = defineProps<{ item: ContentItem }>();
const { t } = useI18n();
const { favorites, pending, toggleFavorite } = useMarketFavorites();
const starred = computed(() => favorites.value.has(props.item.id));
const removing = ref(false);
const button = ref<HTMLButtonElement | null>(null);
const busy = computed(() => removing.value || pending.value.has(props.item.id));
const label = computed(() => t("module.content-download.favoriteToggle", { name: props.item.name }));
const animation = ref<"add" | "remove">();

async function toggle() {
  if (busy.value) return;
  const item = props.item;
  const wasStarred = starred.value;
  animation.value = wasStarred ? "remove" : "add";
  if (wasStarred) {
    // The favorites list removes this row on commit. Let the star finish its return first.
    removing.value = true;
    await nextTick();
    const animations = button.value?.querySelector("svg")?.getAnimations() ?? [];
    await Promise.allSettled(animations.map(({ finished }) => finished));
  }
  const result = await toggleFavorite(item);
  removing.value = false;
  if (result === "added") showToast(t("module.content-download.favoriteAdded"), "success");
  if (result === "removed") showToast(t("module.content-download.favoriteRemoved"), "success");
  if (result === "failed") showToast(t("module.content-download.favoriteSaveFailed"), "error");
}
</script>

<template>
  <button
    ref="button"
    class="market-favorite" :class="[animation && 'market-favorite--' + animation, { 'market-favorite--starred': starred }]"
    type="button" :aria-label="label" :aria-pressed="starred" :aria-disabled="busy"
    :title="t(starred ? 'module.content-download.favoriteRemove' : 'module.content-download.favoriteAdd')"
    @click.stop="toggle"
  >
    <Star :size="21" aria-hidden="true" @animationend="animation = undefined" />
  </button>
</template>

<style scoped>
.market-favorite {
  flex: 0 0 auto;
  display: grid;
  place-items: center;
  width: 44px;
  height: 44px;
  padding: 0;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
}
.market-favorite > svg {
  fill: transparent;
  transform-origin: center;
  transition: color var(--copper-motion-component-enter) var(--copper-easing),
    fill var(--copper-motion-component-enter) var(--copper-easing);
}
.market-favorite:hover { color: var(--copper-text); }
.market-favorite--starred,
.market-favorite--starred:hover { color: var(--copper-warning); }
.market-favorite--starred > svg { fill: currentColor; }
.market-favorite--add > svg { animation: favorite-pop 300ms var(--copper-easing); }
.market-favorite--remove > svg { animation: favorite-shrink 220ms var(--copper-easing); }
@keyframes favorite-pop {
  35% { transform: scale(1.35) rotate(-12deg); }
  68% { transform: scale(.93) rotate(7deg); }
}
@keyframes favorite-shrink {
  45% { transform: scale(.66) rotate(10deg); }
}
@media (prefers-reduced-motion: reduce) {
  .market-favorite > svg { animation-duration: .01ms; transition: none; }
}
</style>
