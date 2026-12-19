<script setup lang="ts">
defineProps<{ badge: string; subtitle: string; align?: "start" | "center" }>();
</script>

<template>
  <header class="home-heading" :class="{ 'home-heading--start': align === 'start' }">
    <h1 class="home-heading__title">
      <span>Minecraft</span>
      <span class="home-heading__badge">{{ badge }}</span>
    </h1>
    <p class="home-heading__subtitle">{{ subtitle }}</p>
  </header>
</template>

<style scoped>
.home-heading {
  max-width: 100%;
  min-width: 0;
  color: var(--copper-text);
  text-align: center;
}

.home-heading__title {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-1) var(--copper-space-2);
  margin: 0;
  font-size: var(--home-heading-size, clamp(32px, 3vw, 40px));
  font-weight: 750;
  line-height: 1.12;
}

.home-heading--start { text-align: start; }
.home-heading--start .home-heading__title { justify-content: flex-start; }

.home-heading__badge {
  min-width: 0;
  max-width: 100%;
  padding: 3px 9px;
  border-radius: var(--copper-radius-full);
  background: color-mix(in srgb, var(--copper-accent) 23%, var(--copper-surface));
  color: color-mix(in srgb, var(--copper-accent) 58%, var(--copper-text));
  font-size: 12px;
  font-weight: 600;
  line-height: 1.35;
  overflow-wrap: anywhere;
}

.home-heading__subtitle {
  margin: var(--copper-space-1) 0 0;
  color: color-mix(in srgb, var(--copper-text-secondary) 78%, var(--copper-text));
  font-size: clamp(16px, 1.45vw, 18px);
  font-weight: 600;
  line-height: 1.45;
  overflow-wrap: anywhere;
}
</style>
