<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { ArrowUpRight, Box, Check, ChevronLeft, ChevronRight, Clock, Pencil, Plus, Repeat, Trash2, X } from "@lucide/vue";
import type { VersionView } from "../../../api/home";
import CoSelect, { type SelectOption } from "../../../components/ui/CoSelect.vue";
import ReminderDatePicker from "./ReminderDatePicker.vue";
import { useSettings } from "../../../composables/useSettings";
import { useI18n } from "../../../i18n";
import { dayKeyDiff, dayKeyOf, formatDayKey, formatTimeOfDay, mondayIndex, todayKey, type DayKey } from "./datetime";
import {
  draftError, draftOf, highlightReminder, isCompletedOn, normalizeReminders,
  reminderFromDraft, sortForDay, toggleOccurrence, occursOn, type Reminder, type ReminderRepeat,
} from "./reminders";

const props = defineProps<{ versions: VersionView[] }>();
const emit = defineEmits<{ "select-instance": [name: string] }>();

const { t, locale } = useI18n();
const settings = useSettings();
const storageKey = "home.reminders";
const tr = (key: string) => t(`module.home.widget.calendar.${key}`);
const repeats: ReminderRepeat[] = ["none", "daily", "weekly"];
const repeatOptions = computed<SelectOption[]>(() => repeats.map((value) => ({ value, label: tr(`repeat_${value}`) })));
const versionsByName = computed(() => new Map(props.versions.map((version) => [version.name, version])));
const root = ref<HTMLElement | null>(null);
const closeButton = ref<HTMLButtonElement | null>(null);
const titleInput = ref<HTMLInputElement | null>(null);
const scrollArea = ref<HTMLElement | null>(null);
const reminders = ref<Reminder[]>([]);
const today = ref(todayKey());
const monthOf = (day: DayKey) => new Date(Number(day.slice(0, 4)), Number(day.slice(5, 7)) - 1, 1);
const month = ref(monthOf(today.value));
const selected = ref<DayKey | null>(null);
const editing = ref<{ draft: ReturnType<typeof draftOf>; id?: string } | null>(null);
const submitted = ref(false);
const instanceOptions = computed<SelectOption[]>(() => {
  const options: SelectOption[] = [{ value: "", label: tr("instance_none") }];
  for (const version of versionsByName.value.values()) {
    options.push({ value: version.name, label: version.name, image: version.logo_data_url });
  }
  const saved = editing.value?.draft.instance;
  if (saved && !versionsByName.value.has(saved)) {
    options.push({ value: saved, label: saved, hint: tr("instance_unavailable"), disabled: true });
  }
  return options;
});
const validation = computed(() => editing.value ? draftError(editing.value.draft) : null);
const direction = ref(1);
const origin = ref("center");
let sheetTrigger: HTMLElement | null = null;
let editorTrigger: HTMLElement | null = null;
let todayTimer: number | undefined;
let saveTimer: number | undefined;
let dirty = false;
let version = 0;
let writeChain = Promise.resolve();

watch(() => settings.get<unknown>(storageKey, null), (raw) => {
  if (!dirty) reminders.value = normalizeReminders(raw);
}, { immediate: true });

function refreshToday(): void {
  today.value = todayKey();
}

function flush(): void {
  const value = reminders.value.map((entry) => ({ ...entry }));
  const savedVersion = version;
  writeChain = writeChain.then(async () => {
    if (await settings.set(storageKey, value) && version === savedVersion) dirty = false;
  });
}

function scheduleSave(): void {
  dirty = true;
  version++;
  window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => {
    saveTimer = undefined;
    flush();
  }, 240);
}

onMounted(() => {
  todayTimer = window.setInterval(refreshToday, 60_000);
  document.addEventListener("visibilitychange", refreshToday);
});
onBeforeUnmount(() => {
  window.clearInterval(todayTimer);
  document.removeEventListener("visibilitychange", refreshToday);
  if (saveTimer !== undefined) {
    window.clearTimeout(saveTimer);
    flush();
  }
});

const monthId = computed(() => dayKeyOf(month.value.getTime()));
const monthLabel = computed(() => formatDayKey(monthId.value, locale.value, { month: "short", year: "numeric" }));
const monthParts = computed(() => {
  return new Intl.DateTimeFormat(locale.value, { month: "short", year: "numeric" }).formatToParts(month.value);
});
const weekdays = computed(() => {
  const formatter = new Intl.DateTimeFormat(locale.value, { weekday: "short" });
  return Array.from({ length: 7 }, (_, index) => formatter.format(new Date(2024, 0, index + 1)));
});
const number = computed(() => new Intl.NumberFormat(locale.value, { minimumIntegerDigits: 2, useGrouping: false }));
const cells = computed(() => {
  const first = month.value;
  const head = mondayIndex(first);
  const days = new Date(first.getFullYear(), first.getMonth() + 1, 0).getDate();
  return Array.from({ length: Math.ceil((head + days) / 7) * 7 }, (_, index) => {
    const date = index - head + 1;
    if (date < 1 || date > days) return null;
    const day = dayKeyOf(new Date(first.getFullYear(), first.getMonth(), date).getTime());
    const active = sortForDay(reminders.value, day).filter((reminder) => !isCompletedOn(reminder, day));
    return { day, date, active };
  });
});
const list = computed(() => selected.value ? sortForDay(reminders.value, selected.value) : []);
const highlight = computed(() => highlightReminder(reminders.value, today.value));
const fullDate = (day: DayKey) => formatDayKey(day, locale.value, { weekday: "long", year: "numeric", month: "long", day: "numeric" });

function setMonth(next: Date): void {
  if (next.getTime() === month.value.getTime() || next.getFullYear() < 1000 || next.getFullYear() > 9999) return;
  direction.value = next > month.value ? 1 : -1;
  month.value = next;
}

function shiftMonth(step: number): void {
  setMonth(new Date(month.value.getFullYear(), month.value.getMonth() + step, 1));
}

function triggerOf(event: MouseEvent): HTMLElement | null {
  return event.currentTarget instanceof HTMLElement ? event.currentTarget : null;
}

function openDay(day: DayKey, trigger: HTMLElement | null, create = false): void {
  if (!root.value) return;
  const frame = root.value.getBoundingClientRect();
  const tile = trigger?.getBoundingClientRect();
  // Normalized coordinates survive the parent home UI zoom and responsive card sizes.
  origin.value = tile && frame.width && frame.height
    ? `${(tile.left + tile.width / 2 - frame.left) / frame.width * 100}% ${(tile.top + tile.height / 2 - frame.top) / frame.height * 100}%`
    : "center";
  sheetTrigger = trigger;
  selected.value = day;
  if (create) beginEdit(null);
  else void nextTick(() => closeButton.value?.focus({ preventScroll: true }));
}

function goToday(event: MouseEvent): void {
  refreshToday();
  setMonth(monthOf(today.value));
  openDay(today.value, triggerOf(event));
}

function closeDay(): void {
  const trigger = sheetTrigger;
  selected.value = null;
  editing.value = null;
  sheetTrigger = editorTrigger = null;
  void nextTick(() => {
    if (trigger?.isConnected) trigger.focus({ preventScroll: true });
    else root.value?.querySelector<HTMLButtonElement>(".calendar__today")?.focus({ preventScroll: true });
  });
}

function beginEdit(reminder: Reminder | null, event?: MouseEvent): void {
  if (!selected.value) return;
  editorTrigger = event ? triggerOf(event) : null;
  editing.value = { draft: draftOf(reminder, selected.value), id: reminder?.id };
  submitted.value = false;
  void nextTick(() => {
    if (scrollArea.value) scrollArea.value.scrollTop = 0;
    titleInput.value?.focus({ preventScroll: true });
  });
}

function finishEdit(): void {
  const trigger = editorTrigger;
  editing.value = null;
  editorTrigger = null;
  void nextTick(() => {
    (trigger?.isConnected ? trigger : closeButton.value)?.focus({ preventScroll: true });
  });
}

function save(): void {
  const current = editing.value;
  if (!current) return;
  submitted.value = true;
  const index = current.id ? reminders.value.findIndex((item) => item.id === current.id) : -1;
  if (current.id && index === -1) return finishEdit();
  const next = reminderFromDraft(current.draft, reminders.value[index]);
  if (!next) return;
  if (index < 0) reminders.value.push(next);
  else reminders.value.splice(index, 1, next);
  if (!selected.value || !occursOn(next, selected.value)) {
    setMonth(monthOf(next.date));
    selected.value = next.date;
  }
  finishEdit();
  scheduleSave();
}

function changeRepeat(value: string): void {
  if (editing.value && (value === "none" || value === "daily" || value === "weekly")) {
    editing.value.draft.repeat = value;
  }
}

const instanceActionLabel = (name: string) => t("module.home.widget.calendar.instance_switch", { name });

function selectInstance(name: string): void {
  if (!versionsByName.value.has(name)) return;
  emit("select-instance", name);
  closeDay();
}

function changeDone(id: string, day: DayKey): void {
  const index = reminders.value.findIndex((item) => item.id === id);
  if (index < 0) return;
  reminders.value[index] = toggleOccurrence(reminders.value[index], day);
  scheduleSave();
}

function remove(id: string): void {
  reminders.value = reminders.value.filter((item) => item.id !== id);
  scheduleSave();
  closeButton.value?.focus({ preventScroll: true });
}

function onEscape(event: KeyboardEvent): void {
  if (!selected.value) return;
  event.stopPropagation();
  event.preventDefault();
  if (editing.value) finishEdit();
  else closeDay();
}

const timeLabel = (entry: Reminder) => entry.time && !entry.allDay
  ? formatTimeOfDay(entry.time, locale.value) : tr("all_day");
function occurrenceLabel(day: DayKey): string {
  const diff = dayKeyDiff(today.value, day);
  if (diff === 0) return tr("today");
  if (diff < 0) return t("module.home.widget.calendar.overdue", { days: -diff });
  return formatDayKey(day, locale.value, { month: "short", day: "numeric" });
}
</script>

<template>
  <div ref="root" class="calendar" :class="{ 'calendar--reverse': direction < 0 }" @keydown.esc="onEscape">
    <div class="calendar__base" :inert="selected !== null">
      <header>
        <div class="calendar__kicker">{{ tr('title') }}</div>
        <div class="calendar__bar">
          <h3 class="calendar__month" aria-live="polite">
            <Transition name="calendar-caption">
              <span :key="monthId">
                <span v-for="(part, index) in monthParts" :key="index" :class="{ 'calendar__year': part.type === 'year' }">{{ part.value }}</span>
              </span>
            </Transition>
          </h3>
          <div class="calendar__nav">
            <button type="button" class="calendar__button calendar__icon" :aria-label="tr('previous')" :title="tr('previous')" @click="shiftMonth(-1)"><ChevronLeft :size="15" /></button>
            <button type="button" class="calendar__button calendar__icon" :aria-label="tr('next')" :title="tr('next')" @click="shiftMonth(1)"><ChevronRight :size="15" /></button>
            <button type="button" class="calendar__button calendar__today" @click="goToday">{{ tr('today_short') }}</button>
            <button type="button" class="calendar__button calendar__icon" :aria-label="tr('add')" :title="tr('add')" @click="openDay(today, triggerOf($event), true)"><Plus :size="15" /></button>
          </div>
        </div>
      </header>

      <div class="calendar__columns calendar__week" aria-hidden="true">
        <span v-for="(weekday, index) in weekdays" :key="index">{{ weekday }}</span>
      </div>
      <div class="calendar__month-window">
        <Transition name="calendar-month">
          <div :key="monthId" class="calendar__columns" role="group" :aria-label="monthLabel">
            <template v-for="(cell, i) in cells" :key="cell?.day ?? i">
              <button
                v-if="cell" type="button" class="calendar__tile"
                :class="{ 'calendar__tile--current': cell.day === today, 'calendar__tile--open': cell.day === selected }"
                :aria-current="cell.day === today ? 'date' : undefined" aria-haspopup="dialog"
                :aria-label="[fullDate(cell.day), ...cell.active.map((entry) => entry.title)].join(', ')"
                @click="openDay(cell.day, triggerOf($event))"
              >
                <span class="calendar__number">{{ number.format(cell.date) }}</span>
                <span v-if="cell.active.length" class="calendar__dots" aria-hidden="true">
                  <span v-for="entry in cell.active.slice(0, 3)" :key="entry.id" class="calendar__dot" :class="{ 'calendar__dot--late': cell.day < today, 'calendar__dot--repeat': entry.repeat !== 'none' }" />
                </span>
              </button>
              <span v-else class="calendar__tile calendar__tile--blank" aria-hidden="true" />
            </template>
          </div>
        </Transition>
      </div>

      <button v-if="highlight" type="button" class="calendar__summary" :class="{ 'calendar__summary--late': highlight.overdue }" @click="openDay(highlight.day, triggerOf($event))">
        <span class="calendar__summary-mark" aria-hidden="true" />
        <span class="calendar__summary-name">{{ highlight.reminder.title }}</span>
        <span class="calendar__meta">{{ occurrenceLabel(highlight.day) }} · {{ timeLabel(highlight.reminder) }}</span>
      </button>
      <p v-else class="calendar__summary calendar__summary--empty">{{ tr('empty') }}</p>
    </div>

    <Transition name="calendar-sheet">
      <section v-if="selected" class="calendar__sheet" :style="{ transformOrigin: origin }" role="dialog" :aria-label="fullDate(selected)">
        <header class="calendar__sheet-header">
          <div class="calendar__date">
            <div class="calendar__kicker">{{ formatDayKey(selected, locale, { weekday: 'long' }) }}</div>
            <div class="calendar__date-line">
              <strong>{{ number.format(Number(selected.slice(8, 10))) }}</strong>
              <span>{{ formatDayKey(selected, locale, { month: 'long', year: 'numeric' }) }}</span>
            </div>
          </div>
          <button ref="closeButton" type="button" class="calendar__button calendar__icon calendar__close" :aria-label="tr('back')" :title="tr('back')" @click="closeDay"><X :size="16" /></button>
        </header>

        <div class="calendar__sheet-bar">
          <span>{{ editing ? tr(editing.id ? 'edit' : 'add') : tr('title') }}</span>
          <button v-if="!editing" type="button" class="calendar__button calendar__pill" @click="beginEdit(null, $event)"><Plus :size="14" />{{ tr('add') }}</button>
          <button v-else type="button" class="calendar__button calendar__pill" @click="finishEdit">{{ t('common.cancel') }}</button>
        </div>

        <div ref="scrollArea" class="calendar__scroll">
          <form v-if="editing" class="calendar__form" novalidate @submit.prevent="save">
            <input ref="titleInput" v-model="editing.draft.title" class="calendar__input" :placeholder="tr('title_placeholder')" :aria-label="tr('title_placeholder')" :aria-invalid="submitted && validation === 'invalid_title'" required />
            <ReminderDatePicker v-model="editing.draft.date" :today="today" :invalid="submitted && validation === 'invalid_date'" />
            <CoSelect :model-value="editing.draft.repeat" :options="repeatOptions" :label="tr('repeat')" @update:model-value="changeRepeat" />
            <div class="calendar__fields">
              <label class="calendar__all-day"><input v-model="editing.draft.allDay" type="checkbox" />{{ tr('all_day') }}</label>
              <label v-if="!editing.draft.allDay">{{ tr('time') }}<input v-model="editing.draft.time" class="calendar__input" type="time" :aria-invalid="submitted && validation === 'invalid_time'" required /></label>
            </div>
            <CoSelect v-model="editing.draft.instance" :options="instanceOptions" :label="tr('instance_placeholder')" :searchable="versionsByName.size > 7" :search-label="tr('instance_search')" :empty-text="tr('instance_no_matches')" />
            <textarea v-model="editing.draft.note" class="calendar__input" :placeholder="tr('note')" :aria-label="tr('note')" rows="2" />
            <p v-if="submitted && validation" class="calendar__validation" role="alert">{{ tr(validation) }}</p>
            <div class="calendar__form-actions"><button type="submit" class="calendar__button calendar__pill calendar__save">{{ tr('save') }}</button></div>
          </form>
          <ul v-else-if="list.length" class="calendar__list">
            <li v-for="entry in list" :key="entry.id" class="calendar__entry" :class="{ 'calendar__entry--done': isCompletedOn(entry, selected) }">
              <button type="button" class="calendar__button calendar__check" :aria-pressed="isCompletedOn(entry, selected)" :aria-label="tr(isCompletedOn(entry, selected) ? 'mark_undone' : 'mark_done')" :title="tr(isCompletedOn(entry, selected) ? 'mark_undone' : 'mark_done')" @click="changeDone(entry.id, selected)"><Check v-if="isCompletedOn(entry, selected)" :size="16" /></button>
              <div class="calendar__entry-copy">
                <div class="calendar__entry-name">{{ entry.title }}</div>
                <div class="calendar__meta calendar__entry-meta">
                  <Clock :size="11" />{{ timeLabel(entry) }}
                  <template v-if="entry.repeat !== 'none'"><Repeat :size="11" />{{ tr(`repeat_${entry.repeat}`) }}</template>
                </div>
                <button v-if="entry.instance && versionsByName.has(entry.instance)" type="button" class="calendar__instance" :aria-label="instanceActionLabel(entry.instance)" :title="instanceActionLabel(entry.instance)" @click="selectInstance(entry.instance)">
                  <Box :size="12" /><span>{{ entry.instance }}</span><ArrowUpRight :size="12" />
                </button>
                <span v-else-if="entry.instance" class="calendar__meta calendar__instance-unavailable" :title="tr('instance_unavailable')">{{ entry.instance }} · {{ tr('instance_unavailable') }}</span>
                <div v-if="entry.note" class="calendar__meta calendar__note">{{ entry.note }}</div>
              </div>
              <div class="calendar__entry-actions">
                <button type="button" class="calendar__button calendar__icon" :aria-label="tr('edit')" :title="tr('edit')" @click="beginEdit(entry, $event)"><Pencil :size="14" /></button>
                <button type="button" class="calendar__button calendar__icon calendar__delete" :aria-label="tr('delete')" :title="tr('delete')" @click="remove(entry.id)"><Trash2 :size="14" /></button>
              </div>
            </li>
          </ul>
          <p v-else class="calendar__empty-day">{{ tr('day_empty') }}</p>
        </div>
      </section>
    </Transition>
  </div>
</template>

<style scoped>
.calendar {
  --calendar-tile: var(--copper-surface-2);
  --calendar-step-x: 22px;
  --calendar-step-y: 90%;
  position: relative;
  isolation: isolate;
  min-width: 0;
  color: var(--copper-text);
}
.calendar--reverse { --calendar-step-x: -22px; --calendar-step-y: -90%; }
.calendar__base { display: grid; gap: var(--widget-section-gap); }
.calendar__base > header { margin-bottom: 5px; }
.calendar__bar, .calendar__nav, .calendar__sheet-header, .calendar__sheet-bar, .calendar__date-line { display: flex; align-items: center; }
.calendar__bar, .calendar__sheet-header, .calendar__sheet-bar { justify-content: space-between; gap: 8px; }
.calendar__bar { flex-wrap: wrap; margin-top: 3px; }
.calendar__nav { gap: 2px; }
.calendar__month {
  position: relative;
  overflow: hidden;
  min-width: 0;
  margin: 0;
  font-size: 20px;
  line-height: 1.16;
  font-weight: 750;
  letter-spacing: -.035em;
  text-transform: uppercase;
}
.calendar__month > span { display: block; }
.calendar__year { color: var(--copper-text-secondary); }
.calendar__kicker, .calendar__sheet-bar {
  color: var(--copper-text-secondary);
  font-size: var(--widget-meta-size);
  line-height: 1.3;
  font-weight: 650;
  letter-spacing: .04em;
}
.calendar__sheet-bar { margin-top: 11px; }
.calendar__sheet-bar > span { text-transform: uppercase; }
.calendar__button {
  display: inline-grid;
  place-items: center;
  flex: none;
  min-height: 30px;
  padding: 0 8px;
  border: 0;
  border-radius: 999px;
  color: var(--copper-text-secondary);
  background: transparent;
  line-height: 1;
  font-family: inherit;
  font-size: 12px;
  font-weight: 650;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing), transform var(--copper-motion-component-press) var(--copper-easing);
}
.calendar__icon { width: 30px; padding: 0; }
.calendar__button:hover, .calendar__button:focus-visible { color: var(--copper-text); background: var(--copper-hover); }
.calendar__button:active, .calendar__tile:not(.calendar__tile--blank):active { transform: scale(.96); }
.calendar :is(button, input, select, textarea):focus-visible { outline: 2px solid var(--copper-accent); outline-offset: -2px; }
.calendar__columns { display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); gap: 5px; }
.calendar__week span {
  padding: 2px 1px;
  overflow: hidden;
  border-radius: 999px;
  background: var(--calendar-tile);
  color: var(--copper-text-secondary);
  text-align: center;
  text-overflow: ellipsis;
  white-space: nowrap;
  text-transform: uppercase;
  font-size: var(--widget-meta-size);
  font-weight: 650;
  line-height: 13px;
}
.calendar__month-window { position: relative; overflow: clip; padding: 2px; margin: -2px; }
.calendar__tile {
  position: relative;
  min-width: 0;
  aspect-ratio: 1;
  min-height: 28px;
  max-height: 50px;
  padding: 0;
  border: none;
  border-radius: 10px;
  color: var(--copper-text-secondary);
  background: var(--calendar-tile);
  box-shadow: var(--copper-shadow-subtle);
  font: inherit;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing), transform var(--copper-motion-component-press) var(--copper-easing);
}
.calendar__tile:not(.calendar__tile--blank):hover { --calendar-tile: var(--copper-surface-3); color: var(--copper-text); }
.calendar__tile--blank, .calendar__tile--open { opacity: .46; box-shadow: none; }
.calendar__tile--blank { cursor: default; }
.calendar__tile--open > span { visibility: hidden; }
.calendar__tile--current { --calendar-tile: color-mix(in srgb, var(--copper-accent) 16%, var(--copper-surface-2)); color: var(--copper-text); }
.calendar__number {
  position: absolute;
  inset: auto 0 6px;
  text-align: center;
  font-size: var(--widget-meta-size);
  line-height: 1;
  font-weight: 650;
  font-variant-numeric: tabular-nums;
}
.calendar__dots { position: absolute; inset: 5px 5px auto auto; display: flex; }
.calendar__dot, .calendar__summary-mark { width: 5px; height: 5px; border-radius: 50%; background: var(--copper-accent); }
.calendar__dot { box-shadow: 0 0 0 1px var(--calendar-tile); }
.calendar__dot + .calendar__dot { margin-inline-start: -1px; }
.calendar__dot--repeat { background: var(--copper-success); }
.calendar__dot--late, .calendar__summary--late .calendar__summary-mark { background: var(--copper-danger); }
.calendar__summary {
  display: flex;
  align-items: center;
  gap: var(--widget-section-gap);
  min-width: 0;
  min-height: 31px;
  margin: 3px 0 0;
  padding: 5px 8px;
  border: 0;
  border-radius: 10px;
  background: var(--calendar-tile);
  color: var(--copper-text);
  text-align: start;
  font-family: inherit;
  font-size: var(--widget-meta-size);
  cursor: pointer;
}
.calendar__summary:hover { background: var(--copper-hover); }
.calendar__summary--empty { justify-content: center; color: var(--copper-text-secondary); background: transparent; cursor: default; }
.calendar__summary--empty:hover { background: transparent; }
.calendar__summary-mark { flex: none; }
.calendar__summary-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 650; }
.calendar__summary .calendar__meta { flex: none; max-width: 55%; text-align: end; }
.calendar__summary--late .calendar__meta { color: var(--copper-danger); }
.calendar__sheet {
  position: absolute;
  z-index: 1;
  inset: 0;
  display: flex;
  flex-direction: column;
  gap: var(--widget-section-gap);
  overflow: hidden;
  min-width: 0;
  padding: clamp(10px, 4%, 18px);
  border-radius: 20px;
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  box-shadow: var(--copper-shadow-raised);
}
.calendar__sheet-header { align-items: flex-start; }
.calendar__date { min-width: 0; }
.calendar__date-line { align-items: baseline; gap: 8px; margin-top: 3px; }
.calendar__date-line strong { font-size: 34px; line-height: 1; font-weight: 750; letter-spacing: -.055em; font-variant-numeric: tabular-nums; }
.calendar__date-line > span { color: var(--copper-text-secondary); font-size: var(--widget-body-size); font-weight: 650; }
.calendar__close, .calendar__pill { background: var(--calendar-tile); }
.calendar__pill { display: inline-flex; align-items: center; justify-content: center; gap: 4px; padding-inline: 10px; }
.calendar__scroll { flex: 1; min-height: 0; overflow: auto; overscroll-behavior: contain; padding: 2px; margin: -2px; }
.calendar__empty-day {
  display: grid;
  place-items: center;
  min-height: 100%;
  margin: 0;
  padding: 10px;
  border-radius: var(--copper-radius-card);
  background: var(--calendar-tile);
  color: var(--copper-text-secondary);
  font-size: 13px;
  text-align: center;
}
.calendar__list { display: grid; gap: 6px; padding: 0; margin: 0; list-style: none; }
.calendar__entry {
  display: flex;
  align-items: flex-start;
  gap: 5px;
  min-width: 0;
  padding: 7px;
  border-radius: var(--copper-radius-card);
  background: var(--calendar-tile);
}
.calendar__check { width: 30px; padding: 0; border-radius: 9px; background: var(--copper-surface); box-shadow: var(--copper-shadow-subtle); }
.calendar__entry--done .calendar__check { color: var(--copper-accent-text); }
.calendar__entry-copy { flex: 1; min-width: 0; padding-top: 2px; overflow-wrap: anywhere; }
.calendar__entry-name { font-size: 13px; font-weight: 650; }
.calendar__entry--done .calendar__entry-name { color: var(--copper-text-secondary); text-decoration: line-through; }
.calendar__meta { color: var(--copper-text-secondary); font-size: var(--widget-meta-size); }
.calendar__entry-meta { display: flex; align-items: center; flex-wrap: wrap; gap: 3px; }
.calendar__note { white-space: pre-wrap; }
.calendar__entry-actions { display: flex; }
.calendar__delete:hover { color: var(--copper-danger); }
.calendar__instance {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  max-width: 100%;
  margin-top: 4px;
  padding: 4px 7px;
  border: none;
  border-radius: var(--copper-radius-control);
  background: var(--copper-material-card);
  color: var(--copper-accent-text);
  box-shadow: var(--copper-shadow-subtle);
  font: inherit;
  font-size: var(--widget-meta-size);
  cursor: pointer;
}
.calendar__instance:hover { background: var(--copper-hover); }
.calendar__instance > svg { flex: none; }
.calendar__instance > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.calendar__instance-unavailable { display: block; margin-top: 4px; }
.calendar__form, .calendar__fields label:not(.calendar__all-day) { display: grid; gap: 5px; min-width: 0; }
.calendar__form { gap: 9px; }
.calendar__form :deep(.co-select__caption) { font-size: var(--widget-meta-size); }
.calendar__fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 108px), 1fr)); align-items: end; gap: 5px; }
.calendar__fields label { color: var(--copper-text-secondary); font-size: var(--widget-meta-size); }
.calendar__all-day { display: flex; align-items: center; gap: 5px; min-height: 32px; }
.calendar__all-day input { accent-color: var(--copper-accent); }
.calendar__input {
  display: block;
  width: 100%;
  min-width: 0;
  min-height: 32px;
  padding: 6px 8px;
  border: none;
  border-radius: 9px;
  background: var(--calendar-tile);
  color: var(--copper-text);
  font: inherit;
  font-size: 13px;
}
textarea.calendar__input { resize: vertical; }
.calendar__form-actions { display: flex; justify-content: flex-end; }
.calendar__save { background: var(--copper-accent); color: var(--copper-accent-foreground); }
.calendar__save:hover, .calendar__save:focus-visible { background: var(--copper-accent); color: var(--copper-accent-foreground); box-shadow: var(--copper-shadow-raised); }
.calendar__validation { margin: 0; color: var(--copper-danger); font-size: 12px; }
.calendar-month-enter-active, .calendar-caption-enter-active, .calendar-sheet-enter-active {
  transition: transform var(--copper-motion-component-enter) var(--copper-easing), opacity var(--copper-motion-component-enter) var(--copper-easing);
}
.calendar-month-leave-active, .calendar-caption-leave-active, .calendar-sheet-leave-active {
  pointer-events: none;
  transition: transform var(--copper-motion-component-exit) var(--copper-easing), opacity var(--copper-motion-component-exit) var(--copper-easing);
}
.calendar-month-leave-active { position: absolute; inset: 2px; }
.calendar-caption-leave-active { position: absolute; inset: 0; }
.calendar-month-enter-from { transform: translateX(var(--calendar-step-x)); opacity: 0; }
.calendar-month-leave-to { transform: translateX(calc(-1 * var(--calendar-step-x))); opacity: 0; }
.calendar-caption-enter-from { transform: translateY(var(--calendar-step-y)); opacity: 0; }
.calendar-caption-leave-to { transform: translateY(calc(-1 * var(--calendar-step-y))); opacity: 0; }
.calendar-sheet-enter-from { transform: scale(.94); opacity: 0; }
.calendar-sheet-leave-to { transform: scale(.97); opacity: 0; }
@media (pointer: coarse) {
  .calendar__icon, .calendar__check { width: 36px; }
  .calendar__button { min-height: 36px; }
  .calendar__tile { min-height: 34px; }
}
</style>
