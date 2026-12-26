<script setup lang="ts">
// 版本卡片：列表页与「最新版本」区块共用的最小展示单元。
//
// 版式由需求钉死：
// - 左右**顶满**容器，卡片之间上下排列（不并排）；
// - 大尺寸：卡片本体约为原版的两倍（内边距、图标、字号都放大一档），保证在整屏
//   列表里一眼能扫到版本号，而不是一屏挤下几十行；
// - 左侧内容并排成一行：图标、版本号、徽标（徽标紧跟版本号，在其右边），右侧整块留空；
// - 徽标依次是：版本类型、LeviLamina、本地已有整包（`downloaded`）；
// - 无描边，悬停**只浮起阴影**（不改底色——卡片底色已经和外层白底卡片同色，
//   再叠一层底色变化在浅色主题下会读成「变灰」而不是「高亮」），点击进入二级页面。

import { useRouter } from "vue-router";
import { gameVersionIcon } from "./gameVersionIcon";

import CoBadge from "../../components/ui/CoBadge.vue";
import { useI18n } from "../../i18n";
import type { GameVersionView } from "./api";

const props = defineProps<{ version: GameVersionView; subtitle?: string }>();

const { t } = useI18n();
const router = useRouter();

const MB_KEY = "module.game-download";

function open() {
  void router.push(`/game-download/${encodeURIComponent(props.version.id)}`);
}
</script>

<template>
  <button class="version-card" :title="version.game_version" @click="open">
    <span class="version-card__icon" aria-hidden="true">
      <img :src="gameVersionIcon(version.kind)" alt="" />
    </span>
    <span class="version-card__name">{{ version.game_version }}</span>
    <CoBadge size="sm" :tone="version.kind" :label="t(`${MB_KEY}.kind.${version.kind}`)" />
    <CoBadge v-if="version.has_loader" size="sm" tone="ll-mod" label="LeviLamina" />
    <CoBadge
      v-if="version.downloaded"
      size="sm"
      tone="downloaded"
      :label="t(`${MB_KEY}.downloaded`)"
    />
    <CoBadge
      v-if="version.installed"
      size="sm"
      tone="downloaded"
      :label="t(`${MB_KEY}.installed`)"
    />
    <span v-if="subtitle" class="version-card__subtitle">{{ subtitle }}</span>
  </button>
</template>

<style scoped>
.version-card {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  /* 与徽标之间留一点呼吸，版本号与徽标贴太近会读成一行乱码。 */
  gap: var(--copper-space-2);
  /* 顶满容器：列表里每张卡都占满一行，卡与卡上下排列。 */
  width: 100%;
  min-width: 0;
  padding: var(--copper-space-3);
  /* 无描边；长列表保持透明，仅 hover/focus 时浮起。 */
  border: 0;
  border-radius: var(--copper-radius-card);
  background: transparent;
  color: var(--copper-text);
  text-align: left;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    box-shadow var(--copper-duration-fast) var(--copper-easing);
}

.version-card__subtitle {
  flex-basis: 100%;
  min-width: 0;
  padding-left: calc(32px + var(--copper-space-2) + var(--copper-space-1));
  overflow: hidden;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  line-height: 1.5;
  text-overflow: ellipsis;
  white-space: nowrap;
}

@media (hover: hover) {
  .version-card:hover {
    background-color: var(--copper-material-item-hover);
    box-shadow: var(--copper-shadow-card);
  }
}
.version-card:focus-visible {
  background-color: var(--copper-material-item-hover);
  box-shadow: var(--copper-shadow-card);
}
.version-card:active { background-color: var(--copper-material-item-pressed); }

.version-card:focus-visible {
  outline: 2px solid color-mix(in srgb, var(--copper-accent) 45%, transparent);
  outline-offset: -1px;
}

.version-card__icon {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  flex-shrink: 0;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-2);
  overflow: hidden;
}

.version-card__icon img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
  image-rendering: pixelated;
}

/* 版本号：卡片里的视觉重点。不参与伸展（flex:0 1 auto），徽标才会紧贴它右侧，
 * 整行内容靠左、右侧整块留白。 */
.version-card__name {
  flex: 0 1 auto;
  min-width: 0;
  margin-left: var(--copper-space-1);
  font-size: var(--copper-font-size-lg);
  font-weight: 600;
  letter-spacing: 0.2px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
</style>
