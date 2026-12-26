<script setup lang="ts">
import { computed, reactive, ref } from "vue";
import { Check, Palette } from "@lucide/vue";
import CoButton from "../../components/ui/CoButton.vue";
import CoSegmented from "../../components/ui/CoSegmented.vue";
import CoSelect from "../../components/ui/CoSelect.vue";
import CoSwitch from "../../components/ui/CoSwitch.vue";
import { useI18n } from "../../i18n";
import {
  chooseWallpaperDirectory, clearWallpaperDirectory, effectiveSurfaceOpacity, importWallpaper, materialPreset,
  nextWallpaper, openWallpaperDirectory, updateWallpaper, wallpaperBusy, wallpaperConfig,
  wallpaperDirectory, wallpaperDirectoryAvailable, wallpaperDirectoryOpenAvailable, wallpaperImportAvailable,
} from "../../services/wallpaper";
import { themeState } from "../../theme";
import SettingRow from "./SettingRow.vue";
import SettingSection from "./SettingSection.vue";
import WallpaperSettingSlider from "./WallpaperSettingSlider.vue";

const { t } = useI18n();
const w = "settings.wallpaper.";
const m = "settings.material.";
type Mode = "light" | "dark";
type Profile = (typeof wallpaperConfig.value)[Mode];
type Material = Profile["material"];
const baseMode = ref<Mode>(themeState.resolvedMode);
const materialMode = ref<Mode>(themeState.resolvedMode);
const base = computed(() => wallpaperConfig.value[baseMode.value]);
const material = computed(() => wallpaperConfig.value[materialMode.value].material);
const directoryPath = computed(() => wallpaperDirectory.value?.path || "");
const imageCount = computed(() => wallpaperDirectory.value?.count ?? 0);
const imageInput = ref<HTMLInputElement>();
function onImageSelected(event: Event) {
  const input = event.currentTarget as HTMLInputElement;
  const file = input.files?.[0];
  input.value = "";
  if (file) void importWallpaper(file);
}
const effectiveOpacity = computed(() => effectiveSurfaceOpacity(materialMode.value, material.value));
const supportsBlur = typeof CSS !== "undefined" &&
  (CSS.supports("backdrop-filter", "blur(1px)") || CSS.supports("-webkit-backdrop-filter", "blur(1px)"));

const editModes = computed(() => (["light", "dark"] as const).map(value => ({
  value, label: t("settings.general.theme_mode_" + value),
})));
const orders = ["sequential", "random"] as const;
const fits = ["smart", "center", "fit", "stretch", "tile", "top_left", "top_right"] as const;
const baseModes = ["none", "theme", "custom"] as const;
const orderOptions = computed(() => orders.map(value => ({ value, label: t(w + "order_" + value) })));
const fitOptions = computed(() => fits.map(value => ({ value, label: t(w + "fit_" + value) })));
const baseOptions = computed(() => baseModes.map(value => ({ value, label: t(w + "base_" + value) })));
const presets = ["balanced", "clear", "solid"] as const;
const manuallyEdited = reactive({ light: false, dark: false });
const activePreset = computed(() => {
  const mode = materialMode.value;
  if (manuallyEdited[mode]) return undefined;
  return presets.find(preset => {
    const candidate = materialPreset(mode, preset);
    const current = material.value;
    return candidate.surfaceOpacity === current.surfaceOpacity && candidate.surfaceBlur === current.surfaceBlur &&
      candidate.overlayOpacity === current.overlayOpacity && candidate.readability === current.readability;
  });
});

const imageSliders = [
  { key: "blur", max: 50, unit: "px" },
  { key: "brightness", max: 100, unit: "percent" },
  { key: "opacity", max: 100, unit: "percent" },
] as const;
const materialSliders = [
  { key: "surfaceOpacity", label: "surface_opacity", max: 100, unit: "percent" },
  { key: "surfaceBlur", label: "surface_blur", max: 32, unit: "px" },
  { key: "overlayOpacity", label: "overlay_opacity", max: 80, unit: "percent" },
] as const;

function changeMode(field: "base" | "material", value: string) {
  if (value === "light" || value === "dark") (field === "base" ? baseMode : materialMode).value = value;
}
function setOrder(value: string) {
  const order = orders.find(option => option === value);
  if (order) void updateWallpaper({ order });
}
function setFit(value: string) {
  const fit = fits.find(option => option === value);
  if (fit) void updateWallpaper({ fit });
}
function patchProfile(mode: Mode, patch: Partial<Profile>) {
  void updateWallpaper({ [mode]: { ...wallpaperConfig.value[mode], ...patch } });
}
function setBase(value: string) {
  const valueMode = baseModes.find(option => option === value);
  if (valueMode) patchProfile(baseMode.value, { baseMode: valueMode });
}
function setBaseColor(event: Event) {
  patchProfile(baseMode.value, { baseColor: (event.target as HTMLInputElement).value });
}
function patchMaterial(patch: Partial<Material>) {
  manuallyEdited[materialMode.value] = true;
  patchProfile(materialMode.value, { material: { ...material.value, ...patch } });
}
function selectPreset(preset: (typeof presets)[number]) {
  const mode = materialMode.value;
  manuallyEdited[mode] = false;
  patchProfile(mode, { material: materialPreset(mode, preset) });
}
</script>

<template>
  <SettingSection :title-key="w + 'title'">
    <SettingRow v-if="wallpaperImportAvailable" wide :label-key="w + 'managed_image'">
      <template #hint>{{ t(w + (imageCount ? 'managed_image_saved' : 'managed_image_hint')) }}</template>
      <div class="wallpaper-controls">
        <input ref="imageInput" type="file" accept="image/*" hidden @change="onImageSelected" />
        <CoButton v-if="imageCount" :disabled="wallpaperBusy" @click="clearWallpaperDirectory()">
          {{ t(w + 'remove_image') }}
        </CoButton>
        <CoButton variant="primary" :disabled="wallpaperBusy" @click="imageInput?.click()">
          {{ t(w + (imageCount ? 'replace_image' : 'import_image')) }}
        </CoButton>
      </div>
    </SettingRow>
    <SettingRow v-else wide class="wallpaper-directory" :label-key="w + 'directory'">
      <template #hint>
        <div role="status">
          <span v-if="directoryPath" class="wallpaper-directory__path" tabindex="0" :title="directoryPath">{{ directoryPath }}</span>
          <span v-if="!wallpaperDirectoryAvailable">{{ t(w + 'directory_unavailable') }}</span>
          <span v-else-if="!directoryPath">{{ t(w + 'directory_unselected') }}</span>
          <span v-else-if="imageCount === 0">{{ t(w + 'directory_empty') }}</span>
          <span v-else>{{ t(w + (imageCount === 1 ? 'directory_one_image' : 'directory_count'), { count: imageCount }) }}</span>
        </div>
      </template>
      <div class="wallpaper-controls">
        <CoButton v-if="directoryPath && wallpaperDirectoryOpenAvailable" :disabled="wallpaperBusy" @click="openWallpaperDirectory()">
          {{ t(w + 'open') }}
        </CoButton>
        <CoButton v-if="directoryPath" :disabled="wallpaperBusy" @click="clearWallpaperDirectory()">
          {{ t(w + 'clear') }}
        </CoButton>
        <CoButton v-if="wallpaperDirectoryAvailable" variant="primary" :disabled="wallpaperBusy" @click="chooseWallpaperDirectory()">
          {{ t(w + 'choose') }}
        </CoButton>
      </div>
    </SettingRow>

    <template v-if="directoryPath || (wallpaperImportAvailable && imageCount)">
      <SettingRow v-if="directoryPath" wide :label-key="w + 'order'">
        <div class="wallpaper-controls">
          <CoSegmented
            role="group"
            :aria-label="t(w + 'order')"
            :options="orderOptions"
            :model-value="wallpaperConfig.order"
            @update:model-value="setOrder"
          />
          <CoButton :disabled="imageCount < 2 || wallpaperBusy" @click="nextWallpaper()">{{ t(w + 'next') }}</CoButton>
        </div>
      </SettingRow>
      <SettingRow wide :label-key="w + 'fit'">
        <CoSelect :options="fitOptions" :model-value="wallpaperConfig.fit" :aria-label="t(w + 'fit')" @update:model-value="setFit" />
      </SettingRow>
      <SettingRow wide class="wallpaper-sliders-row" :label-key="w + 'image_adjustments'">
        <div class="wallpaper-sliders">
          <WallpaperSettingSlider
            v-for="slider in imageSliders"
            :key="slider.key"
            :label-key="w + slider.key"
            :max="slider.max"
            :unit="slider.unit"
            :model-value="wallpaperConfig[slider.key]"
            @update:model-value="updateWallpaper({ [slider.key]: $event })"
          />
        </div>
      </SettingRow>
    </template>

    <SettingRow wide :label-key="w + 'base'">
      <div class="wallpaper-controls">
        <CoSegmented
          role="group"
          :aria-label="t(w + 'edit_profile')"
          :options="editModes"
          :model-value="baseMode"
          @update:model-value="changeMode('base', $event)"
        />
        <CoSegmented
          role="group"
          :aria-label="t(w + 'base')"
          :options="baseOptions"
          :model-value="base.baseMode"
          @update:model-value="setBase"
        />
        <label v-if="base.baseMode === 'custom'" class="wallpaper-color" :title="t(w + 'base_color')">
          <span class="wallpaper-color__swatch" :style="{ backgroundColor: base.baseColor }" aria-hidden="true" />
          <Palette :size="16" aria-hidden="true" />
          <input type="color" :value="base.baseColor" :aria-label="t(w + 'base_color')" @input="setBaseColor" />
        </label>
      </div>
    </SettingRow>
    <div v-if="base.baseMode !== 'none'" class="wallpaper-base-opacity">
      <WallpaperSettingSlider
        :label-key="w + 'base_opacity'"
        :model-value="base.baseOpacity"
        :max="100"
        unit="percent"
        @update:model-value="patchProfile(baseMode, { baseOpacity: $event })"
      />
    </div>
  </SettingSection>

  <SettingSection :title-key="m + 'title'">
    <SettingRow wide :label-key="m + 'edit_profile'" :hint-key="m + 'edit_profile_hint'">
      <CoSegmented
        role="group"
        :aria-label="t(m + 'edit_profile')"
        :options="editModes"
        :model-value="materialMode"
        @update:model-value="changeMode('material', $event)"
      />
    </SettingRow>
    <SettingRow wide :label-key="m + 'presets'">
      <div class="wallpaper-controls" role="group" :aria-label="t(m + 'presets')">
        <CoButton
          v-for="preset in presets"
          :key="preset"
          class="wallpaper-preset"
          :aria-pressed="activePreset === preset"
          @click="selectPreset(preset)"
        >
          <Check :size="16" :class="{ 'wallpaper-preset__check--hidden': activePreset !== preset }" aria-hidden="true" />
          {{ t(m + 'preset_' + preset) }}
        </CoButton>
      </div>
    </SettingRow>
    <div class="wallpaper-sliders wallpaper-sliders--material">
      <WallpaperSettingSlider
        v-for="slider in materialSliders"
        :key="slider.key"
        :label-key="m + slider.label"
        :max="slider.max"
        :unit="slider.unit"
        :model-value="material[slider.key]"
        :disabled="slider.key === 'surfaceBlur' && !supportsBlur"
        @update:model-value="patchMaterial({ [slider.key]: $event })"
      />
    </div>
    <p v-if="!supportsBlur" class="wallpaper-material-note">{{ t(m + 'blur_unavailable') }}</p>
    <SettingRow :label-key="m + 'readability'" :hint-key="m + 'readability_hint'">
      <CoSwitch :model-value="material.readability" :label="t(m + 'readability')" @update:model-value="patchMaterial({ readability: $event })" />
    </SettingRow>
    <p v-if="effectiveOpacity > material.surfaceOpacity" class="wallpaper-material-note" role="status">
      {{ t(m + 'effective_opacity', { value: t(w + 'value_percent', { value: effectiveOpacity }) }) }}
    </p>
    <div class="wallpaper-reset">
      <CoButton variant="ghost" @click="selectPreset('balanced')">{{ t(m + 'reset') }}</CoButton>
    </div>
  </SettingSection>
</template>

<style scoped>
.wallpaper-controls {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: var(--copper-space-2);
}
.wallpaper-directory :deep(.setting-row__text) {
  flex: 1 1 0;
  min-width: 0;
}
.wallpaper-directory :deep(.setting-row__control) { flex-shrink: 0; }
.wallpaper-directory__path {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.wallpaper-directory__path:focus {
  white-space: normal;
  overflow-wrap: anywhere;
}
.wallpaper-sliders {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: var(--copper-space-4);
  padding: var(--copper-space-2) 0;
}
.wallpaper-sliders-row :deep(.setting-row__control) { flex: 0 1 78%; }
.wallpaper-sliders--material { padding-top: var(--copper-space-4); }
.wallpaper-base-opacity {
  max-width: 300px;
  margin-inline-start: auto;
  padding: var(--copper-space-2) 0;
}
.wallpaper-color {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: var(--copper-space-2);
  min-height: var(--copper-control-h);
  padding-inline: var(--copper-space-3);
  border-radius: var(--copper-radius-control);
  background: var(--copper-surface-2);
  box-shadow: var(--copper-shadow-raised);
}
.wallpaper-color:hover { background: var(--copper-surface-3); }
.wallpaper-color:focus-within { outline: var(--copper-focus-width) solid var(--copper-focus-ring); outline-offset: var(--copper-focus-offset); }
.wallpaper-color__swatch { width: 16px; height: 16px; border-radius: var(--copper-radius-full); }
.wallpaper-color input { position: absolute; inset: 0; width: 100%; height: 100%; margin: 0; opacity: 0; cursor: pointer; }
.wallpaper-preset[aria-pressed="true"] {
  color: var(--copper-text);
  background: color-mix(in srgb, var(--copper-accent) 20%, var(--copper-surface-2));
}
.wallpaper-preset svg { flex: none; }
.wallpaper-preset__check--hidden { visibility: hidden; }
.wallpaper-material-note {
  margin: 0 0 var(--copper-space-2);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}
.wallpaper-reset { display: flex; justify-content: flex-end; padding: var(--copper-space-2) 0; }
.settings-body--stack-controls .wallpaper-controls { justify-content: flex-start; }
.settings-body--stack-controls .wallpaper-sliders { grid-template-columns: minmax(0, 1fr); gap: var(--copper-space-2); }
.settings-body--stack-controls .wallpaper-base-opacity { max-width: none; }
@media (pointer: coarse) {
  .wallpaper-color { min-height: var(--copper-control-h-lg); }
}
</style>
