<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, useId, watch } from "vue";
import { ChevronUp, ChevronLeft, ChevronRight, RefreshCw } from "@lucide/vue";

import { onGameExited, type Unlisten } from "../../../events";
import { lastAndroidGameExit } from "../../../composables/useAndroidGameExit";
import { useI18n } from "../../../i18n";
import { homePlaytimeCompanion, homePlaytimeSessions, type PlaySession } from "../../../api/home";
import { addDaysToKey, dateOfDayKey, formatCount, formatDayKey, todayKey, type DayKey } from "./datetime";
import { aggregateByDay, aggregateByInstance, durationLevel, formatDuration, heatmapRange } from "./playtime";

// The instance selector used by the rail does not filter these all-instance totals.
defineProps<{ selectedName: string }>();

const { t, locale } = useI18n();
const panelId = useId();
const VISIBLE_WEEKS = 16;
const DAYS_PER_WEEK = 7;
const STACK_LIMIT = 3;

type Detail = { kind: "day"; day: DayKey } | { kind: "instances" };

const loading = ref(true);
const failed = ref(false);
const firstSeenDay = ref<DayKey | null>(null);
const sessions = ref<PlaySession[]>([]);
const today = ref(todayKey());
const offsetWeeks = ref(0);
const expanded = ref<Detail | null>(null);
const activeDay = ref<DayKey | null>(null);
const peek = ref<{ day: DayKey; x: number; y: number } | null>(null);
const calendar = ref<HTMLElement | null>(null);
const viewport = ref<HTMLElement | null>(null);
const drawerToggle = ref<HTMLButtonElement | null>(null);

let requestNumber = 0;
let dayTimer: number | undefined;

const rangeEnd = computed(() => addDaysToKey(today.value, -offsetWeeks.value * DAYS_PER_WEEK));
const range = computed(() => heatmapRange(VISIBLE_WEEKS, rangeEnd.value));
const byDay = computed(() => aggregateByDay(sessions.value, range.value.fromMs, range.value.toMs));
const instanceTotals = computed(() => aggregateByInstance(sessions.value, range.value.fromMs, range.value.toMs));
const topInstances = computed(() => instanceTotals.value.slice(0, STACK_LIMIT));
const playedDays = computed(() => [...byDay.value.values()].filter(({ seconds }) => seconds > 0));
const windowTotal = computed(() => playedDays.value.reduce((sum, day) => sum + day.seconds, 0));
const tabDay = computed(() => activeDay.value ?? rangeEnd.value);
const displayDate = computed(() => new Intl.DateTimeFormat(locale.value, {
  year: "numeric", month: "long", day: "numeric",
}));

const weeks = computed(() => {
  const { weekStarts, dayKeys } = range.value;
  return weekStarts.map((start, index) => {
    const previous = weekStarts[index - 1];
    const month = start.slice(0, 7);
    const hasRoom = weekStarts[index + 1]?.startsWith(month);
    return {
      start,
      month: previous?.startsWith(month) || !hasRoom ? "" : formatDayKey(start, locale.value, { month: "short" }),
      days: dayKeys.slice(index * DAYS_PER_WEEK, (index + 1) * DAYS_PER_WEEK),
    };
  });
});

const rangeLabel = computed(() => {
  const start = range.value.dayKeys[0];
  const end = rangeEnd.value;
  const dateFormat: Intl.DateTimeFormatOptions = { month: "short", day: "numeric" };
  if (start.slice(0, 4) !== end.slice(0, 4) || end.slice(0, 4) !== today.value.slice(0, 4)) {
    dateFormat.year = "numeric";
  }
  return t("module.home.widget.playtime.range", {
    from: formatDayKey(start, locale.value, dateFormat),
    to: formatDayKey(end, locale.value, dateFormat),
  });
});

const detailTitle = computed(() => expanded.value?.kind === "day"
  ? formatDayKey(expanded.value.day, locale.value, { month: "long", day: "numeric", weekday: "short" })
  : t("module.home.widget.playtime.instances_title"));
const detailItems = computed(() => expanded.value?.kind === "day"
  ? byDay.value.get(expanded.value.day)?.instances ?? []
  : instanceTotals.value);
const detailEmpty = computed(() => {
  if (expanded.value?.kind !== "day") return t("module.home.widget.playtime.window_empty");
  return t(isUnrecorded(expanded.value.day)
    ? "module.home.widget.playtime.unrecorded"
    : "module.home.widget.playtime.day_empty");
});

function isUnrecorded(day: DayKey): boolean {
  return !byDay.value.has(day) && (firstSeenDay.value === null || day < firstSeenDay.value);
}

function levelOf(day: DayKey): string | number {
  return isUnrecorded(day) ? "unrecorded" : durationLevel(byDay.value.get(day)?.seconds ?? 0);
}

function totalLabel(seconds: number): string {
  return formatDuration(seconds, locale.value, t);
}

function cellLabel(day: DayKey): string {
  const date = displayDate.value.format(dateOfDayKey(day));
  const value = isUnrecorded(day)
    ? t("module.home.widget.playtime.unrecorded")
    : totalLabel(byDay.value.get(day)?.seconds ?? 0);
  return `${date} · ${value}`;
}

function instanceInitial(name: string): string {
  return Array.from(name.trim())[0] ?? "?";
}

async function load(resetScroll = false): Promise<void> {
  const request = ++requestNumber;
  const { fromMs, toMs } = range.value;
  loading.value = true;
  failed.value = false;
  peek.value = null;
  try {
    const [info, list] = await Promise.all([
      homePlaytimeCompanion().catch(() => null),
      homePlaytimeSessions(fromMs, toMs),
    ]);
    if (request !== requestNumber) return;
    firstSeenDay.value = info && info.first_seen_ms > 0 ? todayKey(info.first_seen_ms) : null;
    sessions.value = list;
  } catch {
    if (request === requestNumber) failed.value = true;
  } finally {
    if (request === requestNumber) {
      loading.value = false;
      if (!failed.value && resetScroll) {
        await nextTick();
        if (request === requestNumber && viewport.value) viewport.value.scrollLeft = viewport.value.scrollWidth;
      }
    }
  }
}

function shiftWindow(delta: number): void {
  const next = Math.max(0, offsetWeeks.value + delta);
  if (loading.value || offsetWeeks.value === next) return;
  offsetWeeks.value = next;
  expanded.value = null;
  activeDay.value = null;
  void load(true);
}

function focusDay(day: DayKey): void {
  viewport.value?.querySelector<HTMLButtonElement>(`[data-day="${day}"]`)?.focus();
}

function onDayKey(event: KeyboardEvent, day: DayKey, row: number): void {
  let next: DayKey;
  switch (event.key) {
    case "ArrowLeft": next = addDaysToKey(day, -DAYS_PER_WEEK); break;
    case "ArrowRight": next = addDaysToKey(day, DAYS_PER_WEEK); break;
    case "ArrowUp": next = row === 0 ? day : addDaysToKey(day, -1); break;
    case "ArrowDown": next = row === DAYS_PER_WEEK - 1 ? day : addDaysToKey(day, 1); break;
    case "Home": next = range.value.dayKeys[0]; break;
    case "End": next = rangeEnd.value; break;
    default: return;
  }
  event.preventDefault();
  if (next < range.value.dayKeys[0] || next > rangeEnd.value) return;
  focusDay(next);
}

function showPeek(event: Event, day: DayKey): void {
  if (expanded.value || !calendar.value) return;
  const frame = calendar.value.getBoundingClientRect();
  const target = (event.currentTarget as HTMLElement).getBoundingClientRect();
  if (!frame.width || !frame.height) return;
  const x = ((target.left + target.width / 2 - frame.left) / frame.width) * 100;
  const y = ((target.top - frame.top) / frame.height) * 100;
  peek.value = { day, x, y };
}

function openDay(day: DayKey): void {
  activeDay.value = day;
  peek.value = null;
  expanded.value = { kind: "day", day };
  void nextTick(() => drawerToggle.value?.focus({ preventScroll: true }));
}

function toggleDrawer(): void {
  const current = expanded.value;
  peek.value = null;
  if (!current) {
    expanded.value = { kind: "instances" };
  } else {
    expanded.value = null;
    if (current.kind === "day") void nextTick(() => focusDay(current.day));
  }
}

function dismissDetail(event: KeyboardEvent): void {
  const current = expanded.value;
  if (!current) return;
  event.stopPropagation();
  toggleDrawer();
  if (current.kind === "instances") drawerToggle.value?.focus({ preventScroll: true });
}

let stopGameExited: Unlisten | undefined;
let mounted = false;
watch(lastAndroidGameExit, () => { if (mounted) void load(); });

onMounted(() => {
  mounted = true;
  // Subscribe before the initial read so an exit during mounting isn't lost.
  void onGameExited(({ reason }) => {
    if (mounted && reason === "closed") void load();
  }).then(stop => {
    if (!mounted) { stop(); return; }
    stopGameExited = stop;
    void load(true);
  }).catch(() => { if (mounted) void load(true); });
  // 本地日期跨午夜时自动更新；不轮询内核。
  dayTimer = window.setInterval(() => {
    const current = todayKey();
    if (current === today.value) return;
    today.value = current;
    if (activeDay.value && !range.value.dayKeys.includes(activeDay.value)) activeDay.value = null;
    if (expanded.value?.kind === "day" && !range.value.dayKeys.includes(expanded.value.day)) expanded.value = null;
    void load();
  }, 60_000);
});

onBeforeUnmount(() => {
  mounted = false;
  stopGameExited?.();
  requestNumber += 1;
  if (dayTimer !== undefined) window.clearInterval(dayTimer);
});
</script>

<template>
  <div class="playtime" @keydown.esc="dismissDetail">
    <header class="playtime__head">
      <h3>{{ t("module.home.widget.playtime.title") }}</h3>
      <div class="playtime__nav">
        <button
          type="button"
          class="playtime__nav-button"
          :aria-label="t('module.home.widget.playtime.earlier')"
          :title="t('module.home.widget.playtime.earlier')"
          :aria-disabled="loading"
          @click="shiftWindow(1)"
        ><ChevronLeft aria-hidden="true" /></button>
        <button
          type="button"
          class="playtime__nav-button"
          :aria-label="t('module.home.widget.playtime.later')"
          :title="t('module.home.widget.playtime.later')"
          :aria-disabled="loading || offsetWeeks === 0"
          @click="shiftWindow(-1)"
        ><ChevronRight aria-hidden="true" /></button>
      </div>
    </header>

    <div v-if="failed" class="playtime__state" role="alert">
      <p>{{ t("module.home.widget.playtime.load_error") }}</p>
      <button type="button" class="playtime__retry" @click="load(true)">
        <RefreshCw aria-hidden="true" />{{ t("common.retry") }}
      </button>
    </div>

    <div class="playtime__stage" :aria-busy="loading">
      <div class="playtime__overview" :inert="expanded !== null">
        <p class="playtime__summary" role="status">
          <span v-if="!failed" class="playtime__total">{{ loading ? t("common.loading") : totalLabel(windowTotal) }}</span>
          <span class="playtime__meta">
            <span>{{ rangeLabel }}</span>
            <span v-if="!loading && !failed">{{ t("module.home.widget.playtime.days", { days: formatCount(playedDays.length, locale) }) }}</span>
          </span>
        </p>

        <div ref="calendar" class="playtime__calendar">
          <div
            ref="viewport"
            class="playtime__viewport"
            role="group"
            :aria-label="t('module.home.widget.playtime.heatmap')"
            :inert="loading || failed"
            @scroll.passive="peek = null"
            @pointerleave="peek = null"
          >
            <div class="playtime__weeks">
              <div v-for="(week, index) in weeks" :key="week.start" class="playtime__week">
                <span class="playtime__month" aria-hidden="true">{{ week.month }}</span>
                <template v-for="(day, row) in week.days" :key="day">
                  <!-- Dates after the range endpoint are spacing, not no-data/zero days. -->
                  <span v-if="day > rangeEnd" class="playtime__blank" aria-hidden="true"></span>
                  <button
                    v-else
                    type="button"
                    class="playtime__cell"
                    :data-day="day"
                    :data-level="loading || failed ? 'unrecorded' : levelOf(day)"
                    :data-widget-own-context="true"
                    :style="{ '--week-index': index }"
                    :tabindex="day === tabDay ? 0 : -1"
                    :aria-label="loading ? undefined : cellLabel(day)"
                    :aria-current="day === today ? 'date' : undefined"
                    :aria-expanded="expanded?.kind === 'day' && expanded.day === day"
                    :aria-controls="panelId"
                    @focus="activeDay = day; showPeek($event, day)"
                    @blur="peek = null"
                    @pointerenter="$event.pointerType === 'mouse' && showPeek($event, day)"
                    @keydown="onDayKey($event, day, row)"
                    @click="openDay(day)"
                  ></button>
                </template>
              </div>
            </div>
          </div>
          <Transition name="playtime-peek">
            <div
              v-if="peek"
              class="playtime__peek-anchor"
              :style="{ '--peek-x': `${peek.x}%`, '--peek-y': `${peek.y}%` }"
              aria-hidden="true"
            ><span>{{ cellLabel(peek.day) }}</span></div>
          </Transition>
        </div>
      </div>

      <!-- Rare UI-inspired inset bottom shelf: it grows over the chart, not down the rail. -->
      <section class="playtime__drawer" :class="{ 'playtime__drawer--open': expanded }">
        <button
          ref="drawerToggle"
          type="button"
          class="playtime__drawer-toggle"
          :disabled="failed || (loading && !expanded)"
          :aria-label="expanded ? `${t('module.home.widget.playtime.close')}: ${detailTitle}` : undefined"
          :aria-expanded="expanded !== null"
          :aria-controls="panelId"
          @click="toggleDrawer"
        >
          <span class="playtime__drawer-label">{{ expanded ? detailTitle : t("module.home.widget.playtime.instances_action") }}</span>
          <span v-if="!expanded && !loading && topInstances.length" class="playtime__stack" aria-hidden="true">
            <span v-for="item in topInstances" :key="item.instance" class="playtime__avatar">{{ instanceInitial(item.instance) }}</span>
          </span>
          <span class="playtime__chevron"><ChevronUp aria-hidden="true" /></span>
        </button>
        <div
          :id="panelId"
          v-show="expanded"
          class="playtime__drawer-body"
          role="region"
          :aria-label="detailTitle"
          tabindex="0"
        >
          <p v-if="loading" class="playtime__drawer-empty" role="status">{{ t("common.loading") }}</p>
          <p v-else-if="detailItems.length === 0" class="playtime__drawer-empty">{{ detailEmpty }}</p>
          <ul v-else class="playtime__list">
            <li v-for="item in detailItems" :key="item.instance" class="playtime__row">
              <span class="playtime__avatar" aria-hidden="true">{{ instanceInitial(item.instance) }}</span>
              <span class="playtime__instance" :title="item.instance">{{ item.instance }}</span>
              <span class="playtime__duration">{{ totalLabel(item.seconds) }}</span>
            </li>
          </ul>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.playtime {
  --cell-hit: 18px;
  --month-row: 18px;
  --drawer-height: 46px;
  --panel-fill: var(--copper-surface-2);
  --tile-fill: color-mix(in srgb, var(--copper-text) 10%, var(--copper-surface));
  --shelf-motion: 320ms cubic-bezier(.22, 1, .36, 1);
  display: grid;
  gap: var(--copper-space-2);
  min-width: 0;
  color: var(--copper-text);
}

.playtime__head,
.playtime__nav,
.playtime__meta,
.playtime__drawer-toggle,
.playtime__retry {
  display: flex;
  align-items: center;
}

.playtime__head {
  justify-content: space-between;
  gap: var(--copper-space-2);
}

.playtime__head h3 {
  margin: 0;
  font-size: 16px;
  font-weight: 650;
  line-height: 1.2;
}

.playtime button {
  padding: 0;
  border: 0;
  color: inherit;
  font: inherit;
  cursor: pointer;
}

.playtime button:focus-visible {
  outline: 2px solid var(--copper-accent);
  outline-offset: -2px;
}

.playtime button:disabled,
.playtime button[aria-disabled="true"] {
  color: var(--copper-text-secondary);
  opacity: .5;
  cursor: default;
}

.playtime__nav {
  flex: none;
  gap: 2px;
  padding: 2px;
  border-radius: var(--copper-radius-full);
  background: var(--panel-fill);
}

.playtime__nav-button {
  display: grid;
  width: 42px;
  height: 42px;
  place-items: center;
  border-radius: var(--copper-radius-full);
  background: transparent;
}

.playtime__nav-button:hover:not([aria-disabled="true"]),
.playtime__retry:hover {
  background: var(--copper-surface-3);
}

.playtime__nav-button svg,
.playtime__retry svg {
  width: 18px;
  height: 18px;
}

.playtime__stage {
  position: relative;
  min-width: 0;
  padding-bottom: calc(var(--drawer-height) + var(--copper-space-3));
}

.playtime__overview {
  transition: opacity var(--shelf-motion);
}

.playtime__overview[inert] { opacity: .28; }

.playtime__summary {
  display: grid;
  gap: 4px;
  margin: 0 0 var(--copper-space-3);
}

.playtime__total {
  font-size: clamp(23px, 2em, 32px);
  font-weight: 700;
  line-height: 1.15;
  font-variant-numeric: tabular-nums;
  letter-spacing: -.035em;
}

.playtime__meta {
  flex-wrap: wrap;
  column-gap: var(--copper-space-3);
  row-gap: 2px;
  color: var(--copper-text-secondary);
  font-size: 13px;
  line-height: 1.35;
  font-variant-numeric: tabular-nums;
}

.playtime__calendar { position: relative; }

.playtime__viewport {
  min-width: 0;
  overflow-x: auto;
  overscroll-behavior-inline: contain;
  scrollbar-width: thin;
  scrollbar-color: var(--copper-surface-3) transparent;
}

.playtime__weeks {
  display: grid;
  grid-auto-flow: column;
  grid-auto-columns: minmax(var(--cell-hit), 1fr);
  min-block-size: calc(var(--month-row) + 7 * var(--cell-hit));
  margin-bottom: 3px;
}

.playtime__week {
  display: grid;
  grid-template-rows: var(--month-row) repeat(7, var(--cell-hit));
  min-height: calc(var(--month-row) + 7 * var(--cell-hit));
  min-width: 0;
}

.playtime__month {
  z-index: 1;
  padding-inline-start: 3px;
  color: var(--copper-text-secondary);
  font-size: 12px;
  line-height: 1.35;
  white-space: nowrap;
  pointer-events: none;
}

.playtime__cell {
  display: grid;
  place-items: center;
  border-radius: var(--copper-radius-sm);
  background: transparent;
}

.playtime__cell::before {
  width: calc(var(--cell-hit) - 5px);
  height: calc(var(--cell-hit) - 5px);
  border-radius: 5px;
  background: var(--day-color, var(--tile-fill));
  content: "";
  animation: playtime-sweep 210ms both cubic-bezier(.22, 1, .36, 1);
  animation-delay: calc(var(--week-index) * 13ms);
  transition: filter 140ms;
}

.playtime__cell[data-level="unrecorded"] { --day-color: color-mix(in srgb, var(--copper-text) 4%, var(--copper-surface)); }
.playtime__cell[data-level="1"] { --day-color: color-mix(in srgb, var(--copper-accent) 30%, var(--tile-fill)); }
.playtime__cell[data-level="2"] { --day-color: color-mix(in srgb, var(--copper-accent) 52%, var(--tile-fill)); }
.playtime__cell[data-level="3"] { --day-color: color-mix(in srgb, var(--copper-accent) 76%, var(--tile-fill)); }
.playtime__cell[data-level="4"] { --day-color: var(--copper-accent); }

.playtime__cell[aria-current="date"]::before {
  box-shadow: inset 0 -3px var(--copper-accent);
}

@media (hover: hover) {
  .playtime__cell:hover::before { filter: contrast(1.25); }
}

.playtime__peek-anchor {
  position: absolute;
  z-index: 2;
  left: clamp(76px, var(--peek-x), 100% - 76px);
  top: var(--peek-y);
  width: max-content;
  max-width: 152px;
  transform: translate(-50%, calc(-100% - 5px));
  pointer-events: none;
}

.playtime__peek-anchor span {
  display: block;
  padding: 5px 9px;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-3);
  box-shadow: var(--copper-shadow-raised);
  font-size: 12px;
  line-height: 1.3;
  text-align: center;
}

.playtime-peek-enter-active,
.playtime-peek-leave-active { transition: opacity 140ms; }
.playtime-peek-enter-from,
.playtime-peek-leave-to { opacity: 0; }

.playtime__drawer {
  position: absolute;
  inset: calc(100% - var(--drawer-height)) 0 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border-radius: 18px;
  background: var(--panel-fill);
  transition: top var(--shelf-motion), box-shadow var(--shelf-motion);
}

.playtime__drawer--open {
  top: 0;
  box-shadow: var(--copper-shadow-raised);
}

.playtime .playtime__drawer-toggle {
  flex: 0 0 var(--drawer-height);
  justify-content: space-between;
  gap: var(--copper-space-2);
  min-width: 0;
  padding-inline: var(--copper-space-3);
  border-radius: inherit;
  background: transparent;
  font-size: 14px;
  font-weight: 600;
  text-align: start;
}

.playtime__drawer-toggle:hover:not(:disabled) .playtime__chevron {
  background: var(--copper-surface);
  color: var(--copper-text);
}

.playtime__drawer-label {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
  line-height: 1.2;
}

.playtime__stack { display: flex; padding-inline-start: 6px; }

.playtime__avatar {
  display: grid;
  width: 28px;
  height: 28px;
  flex: none;
  place-items: center;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-3);
  color: var(--copper-text);
  font-size: 13px;
  font-weight: 650;
  text-transform: uppercase;
}

.playtime__stack .playtime__avatar {
  margin-inline-start: -6px;
  box-shadow: 0 0 0 2px var(--panel-fill);
}

.playtime__avatar:nth-child(3n + 2),
.playtime__row:nth-child(3n + 2) .playtime__avatar {
  background: color-mix(in srgb, var(--copper-accent) 16%, var(--copper-surface-3));
}

.playtime__avatar:nth-child(3n),
.playtime__row:nth-child(3n) .playtime__avatar {
  background: color-mix(in srgb, var(--copper-accent) 28%, var(--copper-surface-3));
}

.playtime__chevron {
  display: grid;
  width: 28px;
  height: 28px;
  flex: none;
  place-items: center;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-3);
  color: var(--copper-text-secondary);
  transition: transform var(--shelf-motion), background var(--shelf-motion);
}

.playtime__drawer--open .playtime__chevron { transform: rotate(180deg); }
.playtime__chevron svg { width: 18px; height: 18px; }

.playtime__drawer-body {
  min-height: 0;
  overflow: auto;
  padding: 0 var(--copper-space-2) var(--copper-space-2);
  scrollbar-width: thin;
  overscroll-behavior: contain;
}

.playtime__drawer--open .playtime__drawer-body { animation: playtime-reveal 300ms both cubic-bezier(.22, 1, .36, 1); }
.playtime__list { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; }

.playtime__row {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  min-height: 42px;
  padding: 5px var(--copper-space-2);
  border-radius: var(--copper-radius-md);
  background: color-mix(in srgb, var(--copper-surface) 47%, var(--panel-fill));
  font-size: 14px;
  line-height: 1.3;
}

.playtime__instance { flex: 1; min-width: 0; overflow-wrap: anywhere; }
.playtime__duration { flex: none; max-width: 45%; color: var(--copper-text-secondary); text-align: end; font-variant-numeric: tabular-nums; }

.playtime__drawer-empty,
.playtime__state p {
  margin: 0;
  padding: var(--copper-space-2);
  color: var(--copper-text-secondary);
  font-size: 14px;
  line-height: 1.45;
}

.playtime .playtime__retry {
  gap: var(--copper-space-2);
  min-height: 44px;
  padding-inline: var(--copper-space-3);
  border-radius: var(--copper-radius-full);
  background: var(--panel-fill);
  font-size: 14px;
}

@keyframes playtime-sweep {
  from { opacity: 0; transform: scale(.55); }
  to { opacity: 1; transform: scale(1); }
}

@keyframes playtime-reveal {
  from { opacity: 0; transform: translate(8px, 8px); }
  to { opacity: 1; transform: translate(0, 0); }
}

@media (pointer: coarse) {
  .playtime { --cell-hit: 34px; }
  .playtime__nav-button { width: 44px; height: 44px; }
}

@media (prefers-reduced-motion: reduce) {
  .playtime__overview,
  .playtime__cell::before,
  .playtime__drawer,
  .playtime__chevron,
  .playtime__drawer--open .playtime__drawer-body,
  .playtime-peek-enter-active,
  .playtime-peek-leave-active { animation: none; transition: none; }
}
</style>
