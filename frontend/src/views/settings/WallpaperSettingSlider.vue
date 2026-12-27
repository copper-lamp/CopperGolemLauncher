<script setup lang="ts">
import { useI18n } from "../../i18n";

const props = defineProps<{
  labelKey: string;
  modelValue: number;
  max: number;
  unit: "px" | "percent";
  disabled?: boolean;
}>();
const emit = defineEmits<{ "update:modelValue": [value: number] }>();
const { t } = useI18n();

function update(event: Event) {
  emit("update:modelValue", (event.target as HTMLInputElement).valueAsNumber);
}
</script>

<template>
  <label class="wallpaper-slider" :data-settings-anchor="'row-' + props.labelKey" tabindex="-1">
    <span class="wallpaper-slider__caption">
      <span>{{ t(props.labelKey) }}</span>
      <output aria-hidden="true">{{ t('settings.wallpaper.value_' + props.unit, { value: props.modelValue }) }}</output>
    </span>
    <input
      type="range"
      min="0"
      :max="props.max"
      step="1"
      :value="props.modelValue"
      :disabled="props.disabled"
      :aria-valuetext="t('settings.wallpaper.value_' + props.unit, { value: props.modelValue })"
      @input="update"
    />
  </label>
</template>

<style scoped>
.wallpaper-slider {
  display: grid;
  grid-template-rows: 1fr auto;
  min-width: 0;
  gap: var(--copper-space-1);
}
.wallpaper-slider__caption {
  display: flex;
  justify-content: space-between;
  align-items: start;
  gap: var(--copper-space-2);
  font-size: var(--copper-font-size-sm);
  overflow-wrap: anywhere;
}
.wallpaper-slider output {
  color: var(--copper-text-secondary);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.wallpaper-slider input {
  width: 100%;
  min-width: 0;
  height: 32px;
  margin: 0;
  accent-color: var(--copper-accent);
  cursor: pointer;
}
.wallpaper-slider input:disabled { cursor: not-allowed; }
@media (pointer: coarse) {
  .wallpaper-slider input { height: var(--copper-control-h-lg); }
}
</style>
