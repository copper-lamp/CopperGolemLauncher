<script setup lang="ts">
import { computed, onMounted, onUnmounted, watchEffect, type CSSProperties } from "vue";
import { themeState } from "../theme";
import { effectiveSurfaceOpacity, initWallpaper, wallpaperConfig, wallpaperDirectoryAvailable, wallpaperImportAvailable, wallpaperUrl, type WallpaperFit } from "../services/wallpaper";

const mode = computed(() => themeState.resolvedMode);
const profile = computed(() => wallpaperConfig.value[mode.value]);
const visibleImage = computed(() => !!wallpaperUrl.value && wallpaperConfig.value.opacity > 0);
const positions: Record<WallpaperFit, [string, string, string]> = {
  smart: ["cover", "center", "no-repeat"], center: ["auto", "center", "no-repeat"], fit: ["contain", "center", "no-repeat"],
  stretch: ["100% 100%", "center", "no-repeat"], tile: ["auto", "top left", "repeat"],
  top_left: ["auto", "top left", "no-repeat"], top_right: ["auto", "top right", "no-repeat"],
};
const imageStyle = computed<CSSProperties>(() => {
  const { fit, blur, brightness, opacity } = wallpaperConfig.value;
  const [backgroundSize, backgroundPosition, backgroundRepeat] = positions[fit];
  return { backgroundImage: `url(${JSON.stringify(wallpaperUrl.value)})`, backgroundSize, backgroundPosition, backgroundRepeat,
    inset: `${-2 * blur}px`, filter: `blur(${blur}px) brightness(${brightness}%)`, opacity: opacity / 100 };
});
const swatch = computed(() => mode.value === "light" ? "255 255 255" : "36 41 50");
const baseStyle = computed(() => ({ backgroundColor: profile.value.baseMode === "custom" ? profile.value.baseColor : "color-mix(in srgb, var(--copper-accent) 9%, var(--copper-bg))", opacity: profile.value.baseOpacity / 100 }));
const root = document.documentElement;
const vars = ["--copper-material-card-tint", "--copper-material-popover-tint", "--copper-material-card-blur", "--copper-material-popover-blur"];
function clear() {
  delete root.dataset.wallpaperMaterial;
  for (const name of vars) root.style.removeProperty(name);
}
watchEffect(() => {
  if (!visibleImage.value) { clear(); return; }
  const m = profile.value.material;
  const alpha = effectiveSurfaceOpacity(mode.value, m) / 100;
  root.style.setProperty(vars[0]!, `rgb(${swatch.value} / ${alpha})`);
  root.style.setProperty(vars[1]!, `rgb(${swatch.value} / ${Math.max(alpha, 0.9)})`);
  root.style.setProperty(vars[2]!, `${m.surfaceBlur}px`);
  root.style.setProperty(vars[3]!, `${m.surfaceBlur}px`);
  root.dataset.wallpaperMaterial = "active";
});
let frame = 0;
onMounted(() => { frame = requestAnimationFrame(() => { frame = requestAnimationFrame(() => { if (wallpaperDirectoryAvailable.value || wallpaperImportAvailable.value) void initWallpaper(); }); }); });
onUnmounted(() => { cancelAnimationFrame(frame); clear(); });
</script>

<template>
  <div class="wallpaper-layer" aria-hidden="true">
    <div v-if="profile.baseMode !== 'none'" class="wallpaper-layer__part" :style="baseStyle" />
    <template v-if="visibleImage">
      <div class="wallpaper-layer__part" :style="imageStyle" />
      <div class="wallpaper-layer__part" :style="{ backgroundColor: `rgb(${swatch})`, opacity: profile.material.overlayOpacity / 100 }" />
    </template>
  </div>
</template>

<style scoped>
.wallpaper-layer { position: absolute; inset: 0; overflow: hidden; z-index: -1; pointer-events: none; }
.wallpaper-layer__part { position: absolute; inset: 0; }
@media (forced-colors: active) { .wallpaper-layer { display: none; } }
</style>
