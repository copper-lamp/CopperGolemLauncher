<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import type { ModView } from '../../api/home';

const props = defineProps<{ mod: ModView; market?: string | null }>();
const broken = ref(new Set<string>());
watch(() => [props.mod.icon, props.market], () => { broken.value.clear(); });
const image = computed(() => [props.mod.icon, props.market].find(src => src && !broken.value.has(src)));
const letters = computed(() => Array.from(props.mod.name.trim() || props.mod.folder).slice(0, 2).join('').toLocaleUpperCase());
const pattern = computed(() => {
  let hash = 2166136261;
  for (const c of props.mod.lip_package?.key || props.mod.folder.toLowerCase()) hash = Math.imul(hash ^ c.codePointAt(0)!, 16777619) >>> 0;
  const tone = ['source-lip', 'texture-pack', 'behavior-pack', 'shader', 'release', 'beta'][hash % 6];
  return {
    color: 'var(--copper-badge-' + tone + '-fg)',
    backgroundColor: 'var(--copper-badge-' + tone + ')',
    backgroundImage: 'repeating-linear-gradient(' + (hash % 180) + 'deg, transparent 0 4px, color-mix(in srgb, currentColor 13%, transparent) 4px 6px)',
  };
});
</script>

<template>
  <span class="cover" :style="pattern" aria-hidden="true">
    <img v-if="image" :key="image" :src="image" alt="" loading="lazy" referrerpolicy="no-referrer" draggable="false" @error="broken.add(image!)" />
    <span v-else>{{ letters }}</span>
  </span>
</template>

<style scoped>
.cover { display: grid; place-items: center; width: 100%; height: 100%; overflow: hidden; border-radius: inherit; font-weight: 700; }
.cover img { width: 100%; height: 100%; object-fit: cover; }
</style>
