<script setup lang="ts">
import { computed, nextTick, ref, useId } from "vue";
import { CalendarDays, ChevronDown, ChevronLeft, ChevronRight } from "@lucide/vue";
import { useI18n } from "../../../i18n";
import { dateOfDayKey, dayKeyOf, formatDayKey, isValidDayKey, mondayIndex, type DayKey } from "./datetime";

const props = defineProps<{ modelValue: DayKey; today: DayKey; invalid?: boolean }>();
const emit = defineEmits<{ "update:modelValue": [day: DayKey] }>();
const { t, locale } = useI18n();
const tr = (key: string) => t(`module.home.widget.calendar.${key}`);
const panelId = useId();
const trigger = ref<HTMLButtonElement | null>(null);
const grid = ref<HTMLElement | null>(null);
const open = ref(false);
const focusDay = ref(props.today);
const min = "1000-01-01";
const max = "9999-12-31";
const clamp = (date: Date): DayKey => date.getFullYear() < 1000 ? min
  : date.getFullYear() > 9999 ? max : dayKeyOf(date.getTime());
const selectedLabel = computed(() => isValidDayKey(props.modelValue)
  ? formatDayKey(props.modelValue, locale.value) : tr("date"));
const first = computed(() => dateOfDayKey(`${focusDay.value.slice(0, 7)}-01`));
const monthLabel = computed(() => formatDayKey(focusDay.value, locale.value, { year: "numeric", month: "long" }));
const weekdays = computed(() => {
  const formatter = new Intl.DateTimeFormat(locale.value, { weekday: "short" });
  return Array.from({ length: 7 }, (_, index) => formatter.format(new Date(2024, 0, index + 1)));
});
const number = computed(() => new Intl.NumberFormat(locale.value, { useGrouping: false }));
const days = computed(() => {
  const year = first.value.getFullYear();
  const month = first.value.getMonth();
  const start = mondayIndex(first.value);
  const count = new Date(year, month + 1, 0).getDate();
  return Array.from({ length: start + count }, (_, index) => {
    const date = index - start + 1;
    return date < 1 ? null : { date, key: dayKeyOf(new Date(year, month, date).getTime()) };
  });
});
const fullDate = (day: DayKey) => formatDayKey(day, locale.value, { weekday: "long", year: "numeric", month: "long", day: "numeric" });

function focusCell(): void {
  void nextTick(() => grid.value?.querySelector<HTMLButtonElement>("[tabindex='0']")?.focus());
}

function toggle(): void {
  if (open.value) { dismiss(); return; }
  focusDay.value = clamp(dateOfDayKey(isValidDayKey(props.modelValue) ? props.modelValue : props.today));
  open.value = true;
  focusCell();
}

function dismiss(): void {
  open.value = false;
  trigger.value?.focus({ preventScroll: true });
}

function pick(day: DayKey): void {
  emit("update:modelValue", day);
  dismiss();
}

function shiftMonth(amount: number): void {
  const source = dateOfDayKey(focusDay.value);
  const month = new Date(source.getFullYear(), source.getMonth() + amount, 1);
  if (month.getFullYear() < 1000) { focusDay.value = min; return; }
  if (month.getFullYear() > 9999) { focusDay.value = max; return; }
  const last = new Date(month.getFullYear(), month.getMonth() + 1, 0).getDate();
  month.setDate(Math.min(source.getDate(), last));
  focusDay.value = dayKeyOf(month.getTime());
}

function onGridKey(event: KeyboardEvent): void {
  const source = dateOfDayKey(focusDay.value);
  const delta: Record<string, number> = {
    ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7,
    Home: -mondayIndex(source), End: 6 - mondayIndex(source),
  };
  if (event.key === "PageUp" || event.key === "PageDown") {
    shiftMonth((event.key === "PageUp" ? -1 : 1) * (event.shiftKey ? 12 : 1));
  } else if (Object.prototype.hasOwnProperty.call(delta, event.key)) {
    source.setDate(source.getDate() + delta[event.key]);
    focusDay.value = clamp(source);
  } else return;
  event.preventDefault();
  focusCell();
}

function onEscape(event: KeyboardEvent): void {
  if (!open.value) return;
  event.stopPropagation();
  event.preventDefault();
  dismiss();
}
</script>

<template>
  <div class="reminder-date" @keydown.esc="onEscape">
    <span class="reminder-date__label">{{ tr('date') }}</span>
    <button ref="trigger" type="button" class="reminder-date__trigger" :aria-label="`${tr('date')}: ${selectedLabel}`" :aria-expanded="open" :aria-controls="open ? panelId : undefined" :aria-invalid="invalid || undefined" @click="toggle">
      <CalendarDays :size="16" /><span>{{ selectedLabel }}</span><ChevronDown class="reminder-date__chevron" :size="16" />
    </button>
    <div v-if="open" :id="panelId" class="reminder-date__panel">
      <div class="reminder-date__nav">
        <button type="button" :disabled="focusDay.startsWith('1000-01')" :aria-label="tr('previous')" :title="tr('previous')" @click="shiftMonth(-1)"><ChevronLeft :size="16" /></button>
        <strong aria-live="polite">{{ monthLabel }}</strong>
        <button type="button" :disabled="focusDay.startsWith('9999-12')" :aria-label="tr('next')" :title="tr('next')" @click="shiftMonth(1)"><ChevronRight :size="16" /></button>
      </div>
      <div class="reminder-date__grid reminder-date__week" aria-hidden="true">
        <span v-for="(weekday, index) in weekdays" :key="index">{{ weekday }}</span>
      </div>
      <div ref="grid" class="reminder-date__grid" role="group" :aria-label="monthLabel" @keydown="onGridKey">
        <template v-for="(day, index) in days" :key="day?.key ?? index">
          <button v-if="day" type="button" class="reminder-date__day" :tabindex="day.key === focusDay ? 0 : -1" :aria-label="fullDate(day.key)" :aria-pressed="day.key === modelValue" :aria-current="day.key === today ? 'date' : undefined" @focus="focusDay = day.key" @click="pick(day.key)">{{ number.format(day.date) }}</button>
          <span v-else aria-hidden="true" />
        </template>
      </div>
      <button type="button" class="reminder-date__today" @click="pick(today)">{{ tr('today') }}</button>
    </div>
  </div>
</template>

<style scoped>
.reminder-date { display: grid; min-width: 0; gap: 5px; }
.reminder-date__label { color: var(--copper-text-secondary); font-size: var(--widget-meta-size); }
.reminder-date button { border: none; color: var(--copper-text); font: inherit; cursor: pointer; transition: background var(--copper-duration-fast) var(--copper-easing), transform var(--copper-motion-component-press) var(--copper-easing); }
.reminder-date button:focus-visible { outline: 2px solid var(--copper-accent); outline-offset: -2px; }
.reminder-date button:active:not(:disabled) { transform: scale(.96); }
.reminder-date__trigger { display: flex; align-items: center; gap: 8px; width: 100%; min-height: var(--copper-control-h); padding: 7px 12px; border-radius: var(--copper-radius-control); background: var(--copper-surface-2); box-shadow: var(--copper-shadow-raised); text-align: start; }
.reminder-date__trigger:hover { background: var(--copper-surface-3); }
.reminder-date__trigger > svg { flex: none; color: var(--copper-text-secondary); }
.reminder-date__trigger > span { flex: 1; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.reminder-date__chevron { transition: transform var(--copper-motion-component-enter) var(--copper-easing); }
.reminder-date__trigger[aria-expanded='true'] .reminder-date__chevron { transform: rotate(180deg); }
.reminder-date__panel { display: grid; gap: 5px; padding: 6px; border-radius: var(--copper-radius-card); background: var(--copper-material-popover); -webkit-backdrop-filter: var(--copper-material-popover-filter); backdrop-filter: var(--copper-material-popover-filter); box-shadow: var(--copper-shadow-subtle); }
.reminder-date__nav { display: flex; justify-content: space-between; align-items: center; gap: 5px; text-align: center; }
.reminder-date__nav > button { display: grid; place-items: center; flex: none; width: 29px; height: 29px; border-radius: var(--copper-radius-control); background: transparent; }
.reminder-date__nav > button:disabled { opacity: .35; cursor: default; }
.reminder-date__grid { display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); gap: 3px; }
.reminder-date__week { color: var(--copper-text-secondary); text-align: center; font-size: var(--widget-meta-size); }
.reminder-date__week > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.reminder-date__day { min-height: 28px; padding: 0; border-radius: 8px; background: var(--copper-surface); font-variant-numeric: tabular-nums; }
.reminder-date__day[aria-current='date'] { color: var(--copper-accent-text); font-weight: 700; }
.reminder-date__day[aria-pressed='true'] { color: var(--copper-accent-foreground); background: var(--copper-accent); font-weight: 700; }
.reminder-date__today { justify-self: end; padding: 6px 10px; border-radius: var(--copper-radius-control); background: transparent; }
.reminder-date__nav > button:hover:not(:disabled), .reminder-date__day:hover:not([aria-pressed='true']), .reminder-date__today:hover { background: var(--copper-hover); }
@media (pointer: coarse) { .reminder-date__day { min-height: 34px; } }
</style>
