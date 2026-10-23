<template>
  <!-- 局内面板：右侧竖排。四个阶段槽位（点开看那一轮的三张牌、点一张记录选择）
       + 组合推荐 + 装备推荐。鼠标默认穿透，只有压到 .hit 上才唤醒交互。 -->
  <!-- 局内：**一个窗口里放两块** —— 顶部横条（对齐三张卡）+ 右侧面板。
       横条是纯显示（没有 .hit，鼠标穿透），面板悬停唤醒。 -->
  <!-- TAB 由只读助手控制显隐；面板获得焦点后，阻止浏览器用持续 TAB 轮流选中控件。 -->
  <div v-if="mode === 'in-game'" class="ingame-root" @keydown.tab.capture.prevent @mousemove="onPanelMouseMove" @pointerdown.capture="logPanelPointer" @click.capture="logPanelClick">
    <div v-if="detected" class="ingame-panels">
      <article
        v-for="(info, index) in slotInfos"
        :key="index"
        class="ingame-card"
        :class="[info?.rarity ? 'rarity-' + info.rarity : '', { best: Boolean(info) && bestSlotIndex === index }]"
      >
        <span v-if="info && bestSlotIndex === index" class="ingame-pick">{{ t('hextech.overlayBestPick') }}</span>
        <template v-if="info">
          <div class="ingame-icon-frame">
            <img class="ingame-icon" :src="getAugmentIconUrl(info.augmentId)" :alt="info.name" />
          </div>
          <div class="ingame-body">
            <span class="ingame-name">{{ info.name }}</span>
            <!-- 主次分明：**胜率大字号**，选取率小字号跟在右边 -->
            <div class="ingame-main">
              <b class="ingame-win" :class="{ thin: info.insufficient }">{{ info.insufficient ? '样本不足' : formatRate(info.winRate) }}</b>
              <small class="ingame-pickrate">选取 {{ formatRate(info.pickRate) }}</small>
            </div>
            <!-- 下面一行是组合胜率（该英雄 + 已选强化下这张牌的胜率）。
                 拿不到组合数据时提示"请先在右侧点选"，而不是显示一个没有意义的破折号。 -->
            <div class="ingame-combo-line">
              <small>组合胜率</small>
              <b :class="estimateClass(info.augmentId)">{{ comboText(info.augmentId) }}</b>
            </div>
            <span class="ingame-badge">{{ badgeText(info) }}</span>
          </div>
        </template>
        <span v-else class="ingame-empty">{{ t('hextech.overlayEmpty') }}</span>
      </article>
    </div>
    <section v-if="panelVisible" class="ingame-panel" @scroll="scheduleHitRectPush">
      <header class="ingame-head">
        <span class="ingame-title">海斗助手</span>
        <span class="ingame-champ">{{ championName || t('hextech.overlayNoChampion') }}</span>
        <!-- 滑块开关：自动 / 常驻。
             自动 = 跟随 TAB（按住 TAB 才出现）；常驻 = 一直挂着，
             识别没认全时也能点阶段槽位手动记录（不然就没法纠错）。 -->
        <div
          class="ingame-switch hit"
          :class="{ on: pinned }"
          :title="pinned ? '常驻：面板一直显示' : '自动：按住 TAB 时出现'"
          @click="togglePinned"
        >
          <span class="ingame-switch-thumb" />
          <span class="ingame-switch-opt" :class="{ active: !pinned }">自动</span>
          <span class="ingame-switch-opt" :class="{ active: pinned }">常驻</span>
        </div>
      </header>

      <p v-if="pinned && !detected" class="ingame-warn hit">
        没识别到牌面 —— 点上面的阶段槽位可以手动记录
      </p>

      <p v-if="missedPickWarning" class="ingame-warn hit">{{ missedPickWarning }}</p>

      <div class="ingame-stages">
        <button
          v-for="stage in HEXTECH_STAGES"
          :key="stage"
          class="ingame-stage hit"
          :class="{ active: openStage === stage, done: Boolean(stageState[stage].pickedId) }"
          @click="toggleStage(stage)"
        >
          <b>{{ stage }}</b>
          <span>{{ stageState[stage].pickedId ? augmentName(stageState[stage].pickedId) : '—' }}</span>
        </button>
      </div>

      <!-- 打字兜底：识别漏了或认错了，直接输名字记录（用于组合推荐和装备推荐的"已选强化"） -->
      <div v-if="openStage" class="ingame-manual">
        <input
          class="ingame-input hit"
          type="text"
          :value="manualQuery"
          placeholder="没认出来？输入强化名"
          @input="onManualInput"
          @focus="manualFocused = true"
          @blur="manualFocused = false"
        />
        <div v-if="manualMatches.length" class="ingame-suggests">
          <button
            v-for="match in manualMatches"
            :key="match.augmentId"
            class="ingame-suggest hit"
            @click="pickManually(match)"
          >
            {{ match.name }}
          </button>
        </div>
      </div>

      <!-- 可点小卡：**横排、只留图标和名字**。胜率/选取率/组合胜率都在上面的识别卡里，
           这里只负责"点一下记录我选了哪张"，信息越少越好点。 -->
      <div v-if="openStage" class="ingame-cards">
        <button
          v-for="(card, index) in stageCards(openStage)"
          :key="index"
          class="ingame-mini hit"
          :class="{ chosen: Boolean(card) && stageState[openStage].pickedId === card?.augmentId }"
          :disabled="!card"
          :title="card ? augmentName(card.augmentId) : ''"
          @click="card && recordPick(openStage, card)"
        >
          <template v-if="card">
            <img :src="getAugmentIconUrl(card.augmentId)" :alt="card.name" @error="hideBrokenIcon" />
            <span class="ingame-mini-name">{{ augmentName(card.augmentId) }}</span>
          </template>
          <span v-else class="ingame-mini-empty">—</span>
        </button>
      </div>


      <!-- 装备推荐：该英雄的通用出装。排序口径是"胜率 60 / 选取率 40"，
           两个都先换成全池百分位再加权（直接加权会被胜率吃掉）。 -->
      <div v-if="itemRows.length" class="ingame-section">
        <h4>装备推荐<span class="ingame-hint">选取率 70 / 胜率 30</span></h4>
        <div class="ingame-items">
          <button v-for="item in itemRows" :key="item.itemId" class="ingame-item hit" :title="'样本 ' + item.samples">
            <img :src="getItemIconUrl(item.itemId)" :alt="String(item.itemId)" @error="hideBrokenIcon" />
            <span class="ingame-item-rate" :class="{ weak: !item.confident }">
              {{ item.confident ? (item.winRate * 100).toFixed(1) + '%' : '—' }}
            </span>
          </button>
        </div>
      </div>

      <!-- 组合装备推荐：叠上"已选强化 × 装备"之后的出装。
           和上面那个区的差别就是那枚 +x.x 徽标（相对通用出装的增益）。 -->
      <div v-if="comboItemRows.length" class="ingame-section">
        <h4>组合装备推荐<span class="ingame-hint">按 {{ pickedLabel }} 修正</span></h4>
        <div class="ingame-items">
          <button v-for="item in comboItemRows" :key="item.itemId" class="ingame-item hit" :title="'样本 ' + item.samples">
            <img :src="getItemIconUrl(item.itemId)" :alt="String(item.itemId)" @error="hideBrokenIcon" />
            <span class="ingame-item-rate" :class="{ weak: !item.confident }">
              {{ item.confident ? (item.winRate * 100).toFixed(1) + '%' : '—' }}
            </span>
            <span v-if="item.bonus > 0.005" class="ingame-item-bonus">+{{ (item.bonus * 100).toFixed(1) }}</span>
          </button>
        </div>
      </div>

      <p v-if="scanMessage" class="ingame-message">{{ scanMessage }}</p>
    </section>
  </div>

  <!-- 选人阶段：英雄 -> 最适配的四个强化 -> 该英雄强化榜单 -->
  <div v-else class="pick-root">
    <section class="pick-panel">
      <header class="pick-head">
        <div class="champ">
          <img v-if="championId" class="champ-icon" :src="getChampionIconUrl(championId)" :alt="championName" />
          <div class="champ-copy">
            <span class="champ-name">{{ championName || t('hextech.overlayNoChampion') }}</span>
            <span class="champ-meta">
              <template v-if="overlay?.detail?.winRank">
                {{ t('hextech.colRank') }} #{{ overlay.detail.winRank }}
              </template>
              <template v-if="overlay?.detail?.winRate != null">
                · {{ t('hextech.colWinRate') }} <b>{{ formatRate(overlay.detail.winRate) }}</b>
              </template>
              <template v-if="overlay?.detail?.pickRate != null">
                · {{ t('hextech.colPickRate') }} <b>{{ formatRate(overlay.detail.pickRate) }}</b>
              </template>
              <template v-if="!overlay?.championId">{{ t('hextech.overlayNoChampionHint') }}</template>
            </span>
          </div>
        </div>
        <div class="pick-actions">
          <button class="icon-btn" type="button" :disabled="loading" :aria-label="t('hextech.refresh')" @click="load">↻</button>
          <button class="icon-btn" type="button" :aria-label="t('hextech.detailClose')" @click="closeOverlay">×</button>
        </div>
      </header>

      <p class="pick-section">
        <span>{{ t('hextech.overlayBestFour') }}</span>
      </p>
      <div v-if="bestFour.length" class="best-four">
        <article
          v-for="row in bestFour"
          :key="row.augmentId"
          class="best-card"
          :class="getAugmentRarityClass(row.rarity)"
        >
          <span class="best-icon-frame">
            <img class="best-icon" :src="getAugmentIconUrl(row.augmentId)" :alt="row.name || ''" />
          </span>
          <span class="best-copy">
            <span class="best-name">{{ row.name || '#' + row.augmentId }}</span>
            <span class="best-meta">{{ t('hextech.colPickRate') }} {{ formatRate(row.pickRate) }}</span>
          </span>
          <span class="best-rate">{{ formatRate(row.winRate) }}</span>
        </article>
      </div>
      <p v-else class="pick-empty">{{ overlay?.championId ? t('hextech.detailEmpty') : t('hextech.overlayNoChampionHint') }}</p>

      <p class="pick-section">
        <span>{{ t('hextech.overlayRanking') }}</span>
        <span class="pick-count">{{ t('hextech.overlaySortByRank') }} · {{ filteredRankingRows.length }} / {{ rankingRows.length }}</span>
      </p>
      <div class="rarity-tabs">
        <button
          v-for="tab in rarityTabs"
          :key="tab.value"
          class="rarity-tab"
          :class="{ active: rarityFilter === tab.value }"
          type="button"
          @click="rarityFilter = tab.value"
        >
          {{ tab.label }}
        </button>
      </div>
      <ol class="pick-list">
        <li v-for="row in filteredRankingRows" :key="row.augmentId" class="pick-row">
          <span class="row-rank">{{ row.rank || '—' }}</span>
          <span class="row-icon-frame" :class="getAugmentRarityClass(row.rarity)">
            <img class="row-icon" :src="getAugmentIconUrl(row.augmentId)" :alt="row.name || ''" loading="lazy" />
          </span>
          <span class="row-name">{{ row.name || '#' + row.augmentId }}</span>

          <span class="row-rate">{{ formatRate(row.winRate) }}</span>
          <span class="row-pick">{{ formatRate(row.pickRate) }}</span>
        </li>
      </ol>

    </section>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, onUpdated, reactive, ref, watch, watchEffect } from 'vue'
import { apiClient } from '@/api/httpClient'
import { useI18n } from '@/i18n'
import type {
  ChampionOption,
  HextechAugmentBoardRow,
  HextechAugmentDefinition,
  HextechChampionAugmentRow,
  HextechOverlayData
} from '@/types/api'
import type { HextechAugmentStat as AugmentStat } from '@/types/api'
import { getAugmentIconUrl, getAugmentRarityClass, getChampionIconUrl, getItemIconUrl } from '@/utils/gameAssetUrls'
import { matchAugmentTitle, type AugmentCandidate } from '@/services/augmentTitleMatcher.ts'
import { applyOverlayGate, createOverlayGateState, type OverlayGateState } from '@/services/augmentOverlayGate'
import { isInGamePhase } from '@/services/hextechOverlayAutoOpen'
import { hasHextechModeInfo, isHextechMode } from '../../shared/hextechMode.ts'
import { createHextechGameSession } from '../../shared/hextechGameSession.ts'

const { t } = useI18n()

const overlay = ref<HextechOverlayData | null>(null)
const championOptions = ref<ChampionOption[]>([])
const augmentDefinitions = ref<HextechAugmentDefinition[]>([])
/** 该英雄全 211 张牌的快照统计（由 IPC hextech-combo:panel 带回）。 */
const augmentStats = ref<AugmentStat[]>([])
/** 全局强化榜（快照口径）：英雄没数据时兜底。 */
const globalStats = ref<AugmentStat[]>([])
const manualChampionId = ref<number | null>(null)
const loading = ref(false)
const scanning = ref(false)
const scanMessage = ref('')
const slots = reactive<Array<{ augmentId: number | null }>>([
  { augmentId: null },
  { augmentId: null },
  { augmentId: null }
])

let refreshTimer: ReturnType<typeof setInterval> | null = null
let rescanTimer: number | null = null
let messageTimer: number | null = null

/** 提示文字自动消失，别一直压在卡片上。 */
function flashMessage(text: string): void {
  scanMessage.value = text
  if (messageTimer) {
    window.clearTimeout(messageTimer)
  }
  messageTimer = window.setTimeout(() => {
    scanMessage.value = ''
    messageTimer = null
  }, 6000)
}

/**
 * 选人阶段用普通窗口（不置顶），局内用置顶窄条。
 *
 * 调试：地址栏加 `?mode=in-game` / `?mode=champ-select` 可以强制预览某一种形态
 * （不用真的进游戏）。
 */
function readModeOverride(): 'champ-select' | 'in-game' | 'in-game-strip' | null {
  const query = window.location.hash.split('?')[1] || ''
  const value = new URLSearchParams(query).get('mode')
  if (value === 'in-game' || value === 'champ-select' || value === 'in-game-strip') {
    return value
  }
  return null
}

/**
 * 调试：地址栏加 `?slots=2128,2132,2131` 直接把三格填上，
 * 不用真的进游戏截图就能调三块面板的样式（配合 `?mode=in-game`）。
 */
function readSlotOverride(): number[] {
  const query = window.location.hash.split('?')[1] || ''
  const value = new URLSearchParams(query).get('slots')
  if (!value) {
    return []
  }
  return value
    .split(',')
    .map((part) => Number.parseInt(part.trim(), 10))
    .filter((id) => Number.isFinite(id))
    .slice(0, 3)
}

/**
 * 开发预览：hash 带 `&preview=1` 时用假数据把局内面板点亮。
 *
 * 局内面板有个天然门槛 —— 不开游戏就永远看不到（门控要求三张全认出来）。
 * 调 UI 总不能每改一行就开一局，所以留这个**只在 dev 生效**的开关。
 * 用的都是真实强化 id/英雄 id，所以组合推荐和装备推荐走的是真快照。
 */
const PREVIEW = {
  championId: 22,
  rounds: [
    [1238, 2083, 1038],
    [1072, 1379, 1068],
    [2031, 2098, 1053],
    [2034, 2046, 2141]
  ]
}

const previewMode = (() => {
  if (!import.meta.env.DEV) {
    return false
  }
  return new URLSearchParams(window.location.hash.split('?')[1] || '').get('preview') === '1'
})()

/**
 * 开发开关：hash 带 `&scan=1` 时**强制让识别轮询跑起来**（只在 dev 生效）。
 *
 * 为什么需要它：轮询的门控是"LCU 说在对局 **或** 游戏主进程在跑"，没有游戏时两个都不成立，
 * 于是「识别 -> 门控 -> 面板 -> 轮次记录」这条**真实链路在离线时永远跑不到** ——
 * preview 那条路是直接把状态种进去的，绕过了 decision.opened 那一层。
 *
 * 用法：屏幕上摆一张合成卡条（exp/synth-cards 的帧贴在 (472,400,978,64)），
 * 让 hash 带上 scan=1，整条链路就会真的跑一遍。
 */
const FORCE_SCAN =
  import.meta.env.DEV &&
  new URLSearchParams(window.location.hash.split('?')[1] || '').get('scan') === '1'

/**
 * 预览用的英雄，可以用 `&champ=2` 指定。
 *
 * 存在的理由很具体：**要看"样本不足"这条分支渲染成什么样**，
 * 得找一个真会落在薄样本格上的英雄（比如 2 号英雄配 1238 + 2046 只有 15 个样本）。
 * 默认还是 PREVIEW.championId。
 */
const PREVIEW_CHAMPION = (() => {
  const raw = new URLSearchParams(window.location.hash.split('?')[1] || '').get('champ')
  const parsed = Number(raw)
  return Number.isFinite(parsed) && parsed > 0 ? parsed : PREVIEW.championId
})()

const mode = computed<'champ-select' | 'in-game' | 'in-game-strip'>(() => {
  const override = readModeOverride()
  if (override) {
    return override
  }
  const phase = overlay.value?.phase || ''
  return phase === 'InProgress' || phase === 'GameStart' || phase === 'Reconnect' ? 'in-game' : 'champ-select'
})

const championId = computed(() => (previewMode ? PREVIEW_CHAMPION : overlay.value?.championId ?? null))
const championName = computed(() => {
  const id = championId.value
  if (!id) {
    return ''
  }
  return championOptions.value.find((option) => Number(option.value) === id)?.label ?? '#' + id
})

/**
 * 该英雄强化榜单：**保持后端给的顺序**（aramgg 排名，就是海斗页「英雄榜」里那套 T 级排序），
 * 不在这里另排一套 —— 两处顺序必须一致，否则玩家会以为哪里算错了。
 */
/**
 * 快照统计 → 榜单行。
 *
 * 名字和稀有度取自**强化定义**（LCU 资源，是标签不是统计），其余全部来自快照。
 * T 级**故意留空**：那是第三方矩阵的口径，换成快照后没有对应物，用户也说没用，去掉了。
 */
function statsToRows(stats: AugmentStat[]): HextechChampionAugmentRow[] {
  const byId = new Map(augmentDefinitions.value.map((d) => [d.augmentId, d]))
  return stats
    .filter((s) => s.winRate !== null)
    .map((s) => {
      const def = byId.get(s.augmentId)
      return {
        augmentId: s.augmentId,
        name: def?.name ?? '#' + s.augmentId,
        rarity: def?.rarity ?? null,
        iconPath: null,
        tier: null,
        rank: s.rank === null ? null : String(s.rank),
        total: null,
        pickRate: s.pickRate === null ? null : (s.pickRate * 100).toFixed(2),
        winRate: s.winRate === null ? null : (s.winRate * 100).toFixed(2),
        numGames: String(s.samples),
        winRateRegion: null,
        selfWinRate: null,
        selfGames: null
      }
    })
}

/**
 * 该英雄强化榜单 —— **快照口径**（我们自己的 324 万局），按胜率名次排。
 *
 * 以前这里是后端 `overlay.detail.augments`（第三方矩阵）。两个源混着显示时同一个
 * 格子会对不上：实测女枪×冰寒后端给 44.33%、快照给 48.51%（8574 样本），
 * 于是横条的"普通"和"组合"自相矛盾。现在局内一切数字只认快照。
 */
const rankingRows = computed<HextechChampionAugmentRow[]>(() => {
  const rows = statsToRows(augmentStats.value.length ? augmentStats.value : globalStats.value)
  // 名次已经是快照给的，但按胜率重排一遍更直观（名次就是按胜率来的，等价）
  return rows.sort((a, b) => Number(a.rank ?? 1e9) - Number(b.rank ?? 1e9))
})

/** 全局强化榜（快照口径）—— OCR 认出候选但英雄还没识别出来时的兜底。 */
const augmentBoard = computed<HextechAugmentBoardRow[]>(
  () => statsToRows(globalStats.value) as unknown as HextechAugmentBoardRow[]
)

/** 榜单稀有度筛选（aramgg 那排小药丸）。 */
const rarityFilter = ref<string>('all')
const rarityTabs = computed(() => [
  { value: 'all', label: t('hextech.overlayRarityAll') },
  { value: 'kSilver', label: t('hextech.raritySilver') },
  { value: 'kGold', label: t('hextech.rarityGold') },
  { value: 'kPrismatic', label: t('hextech.rarityPrismatic') }
])
const filteredRankingRows = computed<HextechChampionAugmentRow[]>(() =>
  rarityFilter.value === 'all'
    ? rankingRows.value
    : rankingRows.value.filter((row) => (row.rarity || '') === rarityFilter.value)
)

/** 最适配的四个：按胜率从高到低取（没有胜率样本的不参与）。 */
/** 最适配的四个：直接取榜单前四（跟海斗页看到的同一个顺序）。 */
const bestFour = computed<HextechChampionAugmentRow[]>(() => rankingRows.value.slice(0, 4))

/**
 * 浮窗显隐门控（照参考项目 ARAMGG 的规则）：
 * 只有完整识别到三张卡才打开；部分识别只更新已开着的浮窗；
 * 连续几次扫空才收起，避免换卡动画把浮窗闪没。
 */
const gate = ref<OverlayGateState>(createOverlayGateState())
const detected = computed(() => gate.value.visible || previewMode)

interface HextechOverlayStripBridge {
  setHextechOverlayStripActive?: (active: boolean) => Promise<boolean>
  setHextechOverlayHoverArmed?: (armed: boolean) => Promise<boolean>
  setHextechOverlayHitRects?: (rects: number[][]) => Promise<boolean>
  hextechOverlayDebugLog?: (message: string) => Promise<boolean>
  /** TAB 态订阅（进程内只读 VK_TAB，不抢占 TAB）；available=false 表示非管理员。 */
  onHextechTabState?: (callback: (state: { held: boolean; available: boolean }) => void) => () => void
  /** 主动拉一次可用性 —— 推送可能早于本组件订阅（主进程在 loadOverlayPage 之后就推了）。 */
  getHextechTabAvailable?: () => Promise<{ available: boolean }>
}

function stripBridge(): HextechOverlayStripBridge | undefined {
  return (window as unknown as { electronAPI?: HextechOverlayStripBridge }).electronAPI
}

function setStripActive(active: boolean): void {
  // 常驻也有可交互内容；不能只画出面板却仍让主进程保持整窗穿透。
  void stripBridge()?.setHextechOverlayStripActive?.(active || pinned.value)
}

/** 把检测过程写进主进程日志（排查"为什么没弹"用）。 */
function stripLog(message: string): void {
  void stripBridge()?.hextechOverlayDebugLog?.(message)
}

/**
 * TAB 态：**按住 TAB → 面板出现，松开 → 立刻消失。没有尾巴。**（用户 2026-10-14 明确）
 *
 * 【为什么加这条】面板原本只在"三张牌都认出来"或"开了常驻"时出现，
 * 于是"想看一眼组合推荐"这件事没有任何入口。TAB 是游戏里本来就按着看的键，
 * 不用学新键位。
 *
 * 主进程**进程内**用 `GetAsyncKeyState(VK_TAB)` 只读轮询，再推送边沿。
 * 不挂钩子、不注册热键、不抢占 TAB，记分板照常工作。
 */
const tabHeld = ref(false)
let stopTabStateListener: (() => void) | null = null

onMounted(() => {
  stopTabStateListener =
    stripBridge()?.onHextechTabState?.((state) => {
      tabHeld.value = state.held
      // 和主进程的 '[tab] TAB 按下/松开' 配成一对：一条证明读到了键，一条证明面板真的跟着动了。
      // 排查"按了 TAB 没反应"时，看这两行就知道断在哪一环。
      stripLog('[tab] 面板' + (state.held ? '出现' : '消失'))
      if (state.held) {
        // **只记"状态变了"是不够的** —— 上次就是这样漏掉了"面板状态是 true、但根本没画到屏幕上"。
        // 这里把它的实际落点记下来：宽高为 0、或者坐标跑到窗口外，一眼就能看出来。
        void nextTick(() => {
          const el = document.querySelector('.ingame-panel') as HTMLElement | null
          if (!el) {
            stripLog('[tab] 警告：面板节点不存在（渲染层没画）')
            return
          }
          const r = el.getBoundingClientRect()
          stripLog(
            '[tab] 面板落点 left=' + Math.round(r.left) + ' top=' + Math.round(r.top) +
              ' w=' + Math.round(r.width) + ' h=' + Math.round(r.height) +
              ' 窗口=' + window.innerWidth + 'x' + window.innerHeight +
              ' 内容高=' + Math.round(el.scrollHeight) +
              ' 检测到牌=' + String(detected.value)
          )
        })
      }
    }) ?? null
})

onUnmounted(() => {
  stopTabStateListener?.()
  stopTabStateListener = null
})

// 面板出现/消失都要重报可点矩形：TAB 按着时整块面板都算可点（见 pushHitRects）
watch(tabHeld, () => scheduleHitRectPush())

/* ------------------------------------------------------------------ *
 * 局内面板：四个阶段槽位 + 组合推荐 + 装备推荐
 * ------------------------------------------------------------------ */

/** 海斗的三个强化阶段（加上 15 级那个，一共四次）。 */
const HEXTECH_STAGES = [3, 7, 11, 15] as const

interface StageCard {
  augmentId: number
  name: string
}

interface StageState {
  /** 这一轮最后见到的三张牌（换卡动画会闪，所以记"最后一次认全的"）。 */
  cards: Array<StageCard | null>
  /** 玩家点选的那张（null = 还没点）。 */
  pickedId: number | null
  pickedName: string
}

function emptyStage(): StageState {
  return { cards: [null, null, null], pickedId: null, pickedName: '' }
}

const stageState = reactive<Record<number, StageState>>({
  3: emptyStage(), 7: emptyStage(), 11: emptyStage(), 15: emptyStage()
})
/** 当前展开看的是哪个阶段。 */
const openStage = ref<number | null>(null)
/** 已经打到第几轮（0 = 还没进过强化轮）。轮次 -> 阶段 3/7/11/15 是固定的。 */
const roundIndex = ref(0)
/** 上一轮没点选时的提醒。 */
const missedPickWarning = ref('')
const gameSession = createHextechGameSession()
let sessionRefresh: Promise<boolean> | null = null

/** 所有识别与推荐共享一个对局代次，防止上一局的异步响应回填。 */
function refreshGameSession(): Promise<boolean> {
  if (previewMode || readSlotOverride().length) return Promise.resolve(false)
  if (sessionRefresh) return sessionRefresh
  const api = (window as unknown as {
    electronAPI?: { hextechGameSession?: () => Promise<string | null> }
  }).electronAPI
  if (!api?.hextechGameSession) return Promise.resolve(false)
  sessionRefresh = api.hextechGameSession().then((key) => {
    if (gameSession.observe(key)) resetGameSession()
    return key !== null
  }, () => false).finally(() => { sessionRefresh = null })
  return sessionRefresh
}

/** 当前这一轮对应的阶段号。 */
const currentStage = computed<number | null>(() =>
  roundIndex.value >= 1 && roundIndex.value <= HEXTECH_STAGES.length
    ? HEXTECH_STAGES[roundIndex.value - 1]
    : null
)

/**
 * 开新的一局：把这一局的东西全清掉。
 *
 * 不清会怎样：局内窗口在局间只是被 hide()，**组件不销毁**，所以 roundIndex / stageState
 * 会带到下一局 —— 第二局第一轮会直接落到 15 级槽位，槽里还挂着上一局的点选。
 * 这属于"连打两局才会出现"的那类 bug，单局测试永远看不到。
 */
function resetGameSession(): void {
  HEXTECH_STAGES.forEach((stage) => {
    stageState[stage] = emptyStage()
  })
  roundIndex.value = 0
  openStage.value = null
  missedPickWarning.value = ''
  comboRows.value = []
  itemRows.value = []
  comboItemRows.value = []
  comboLoaded.value = false
  manualQuery.value = ''
  manualFocused.value = false
  manualChampionId.value = null
  liveLevel.value = null
  lastLevelPollAt = 0
  roundOpen = false
  clearedAt = 0
  lastRoundCardIds = new Set()
  lastCardSignature = ''
  lastLoggedSignature = ''
  roundBest = { filled: 0, attempts: 0, reasons: {} }
  activeUntil = 0
  lastActiveRefreshAt = 0
  processFallbackLogged = false
  gate.value = createOverlayGateState()
  slots.forEach((slot) => { slot.augmentId = null })
  scanMessage.value = ''
  if (messageTimer !== null) window.clearTimeout(messageTimer)
  messageTimer = null
  setStripActive(false)
  setHoverArmed(false)
  stripLog('新的一局：清空四个阶段槽位与点选记录')
}

function toggleStage(stage: number): void {
  openStage.value = openStage.value === stage ? null : stage
}

/** 展开那轮的三张牌。 */
function stageCards(stage: number): Array<StageCard | null> {
  return stageState[stage]?.cards ?? [null, null, null]
}

/**
 * 一轮开始时把识别到的三张牌记进对应槽位。
 *
 * 只在"三张都认出来"的时候更新，所以换卡动画里那些残缺帧不会把记录冲掉 ——
 * 这正是旧模板里"部分识别只更新已开的浮窗"的同一条经验。
 */
function rememberRound(): void {
  const stage = currentStage.value
  if (stage === null) {
    return
  }
  // **只存 id，名字渲染时再解析**（augmentName）。
  // 这里原来用 slotRow() 取名字，于是只要名字表还没加载完，slotRow 全返回 null，
  // 整轮就被静默丢掉（而且 lastCardSignature 已经写上了，不会重试）。
  // 名字表是异步来的，卡片不该等它。
  const cards: Array<StageCard | null> = slots.map((slot) =>
    slot.augmentId == null ? null : { augmentId: slot.augmentId, name: '' }
  )
  if (cards.every((card) => card === null)) {
    return
  }
  stageState[stage].cards = cards
}

/**
 * 当前玩家等级（Live Client Data API，只读）。
 *
 * **强化轮次由等级决定**（3/7/11/15 各一次），所以等级是"现在是第几轮"的唯一权威来源 ——
 * 重随不会改等级，所以不会被误判成新的一轮（之前靠"卡片消失又出现"猜，就是这么错的：
 * 玩家还在 3 级，面板却提示"未点选 7 级"）。
 * 拿不到（不在对局 / 接口不可用）就是 null，此时回退到时间启发式。
 */
const liveLevel = ref<number | null>(null)
let lastLevelPollAt = 0

async function refreshLiveLevel(): Promise<void> {
  const revision = gameSession.revision
  const api = (window as unknown as {
    electronAPI?: { hextechGameLevel?: () => Promise<{ level: number | null }> }
  }).electronAPI
  if (!api?.hextechGameLevel) {
    return
  }
  try {
    const result = await api.hextechGameLevel()
    if (!gameSession.isCurrent(revision)) return
    liveLevel.value = typeof result?.level === 'number' ? result.level : null
  } catch {
    if (!gameSession.isCurrent(revision)) return
    liveLevel.value = null
  }
}

/** 等级 -> 当前强化阶段：3/7/11/15 里不超过等级的最大那个。 */
function stageFromLevel(level: number): number | null {
  let stage: number | null = null
  for (const candidate of HEXTECH_STAGES) {
    if (level >= candidate) {
      stage = candidate
    }
  }
  return stage
}

/**
 * 按等级同步阶段。返回 true 表示"等级可用、阶段已经按它定好了"，
 * 调用方就不用再走基于时间的重随启发式。
 */
function syncStageFromLevel(): boolean {
  const level = liveLevel.value
  if (level === null) {
    return false
  }
  const stage = stageFromLevel(level)
  if (stage === null) {
    return false
  }
  const index = HEXTECH_STAGES.indexOf(stage) + 1
  if (index > roundIndex.value) {
    const previous = currentStage.value
    if (previous !== null && !stageState[previous].pickedId) {
      missedPickWarning.value = '未点选 ' + previous + ' 级海克斯。请在右侧点选。'
    }
    // **一格一格推进，不按等级直接跳。**
    //
    // 实测场景（用户 2026-10-17）：玩家 11 级时会**连续**拿到 7 级和 11 级两次强化
    // （死的时候攒下来的）。那一刻 liveLevel 已经是 11，如果直接设成 stage 11，
    // 中间的 stage 7 就被跳过 —— 7 级那一轮的牌没地方记，会覆盖到别的槽位。
    const next = Math.min(index, roundIndex.value + 1)
    roundIndex.value = next
    openStage.value = HEXTECH_STAGES[next - 1]
    stripLog('按等级 ' + level + ' 推进到阶段 ' + openStage.value)
    return true
  }
  // **等级比当前阶段还旧 = 这个等级不可信，返回 false 让调用方走卡片兜底。**
  //
  // 实测踩的坑（用户 2026-10-17 复现）：7 级的牌出现时那一刻 liveLevel 还是旧的 3，
  // 于是 index(1) > roundIndex(1) 不成立、**什么都不做却照样返回 true** ——
  // 调用方以为"阶段已定好"，不去走时间兜底 → 7 级的牌被记进 3 级的槽位，
  // 把上一轮 3 级的记录整个覆盖掉。
  //
  // 海斗的规律（用户给的）：只在 3/7/11/15 选，一轮内最多刷新两次，
  // 所以"等级倒退"只可能是读数旧了，不可能是真的回到上一轮。
  if (index < roundIndex.value) {
    return false
  }
  return true
}

/** 进新的一轮：推进阶段、检查上一轮有没有点选。 */
function beginRound(): void {
  const previous = currentStage.value
  if (previous !== null && !stageState[previous].pickedId) {
    missedPickWarning.value = '未点选 ' + previous + ' 级海克斯。请在右侧点选。'
  }
  roundIndex.value = Math.min(roundIndex.value + 1, HEXTECH_STAGES.length)
  const stage = currentStage.value
  if (stage !== null) {
    openStage.value = stage
  }
}

/** 点一张牌 = 记录这一轮选了什么（可以改，点别的就覆盖）。 */
function recordPick(stage: number, card: StageCard): void {
  stageState[stage].pickedId = card.augmentId
  stageState[stage].pickedName = card.name
  if (missedPickWarning.value.includes(String(stage) + ' 级')) {
    missedPickWarning.value = ''
  }
  // 记一行日志：实机时"点卡片到底有没有反应"就看它。
  // 配合主进程的 [mouse-policy] 一起读 —— 有 ignore=false 但没这行 = 点击没进到 DOM。
  stripLog('pick stage=' + stage + ' augment=' + card.augmentId + ' name=' + augmentName(card.augmentId))
  void refreshCombo()
}

/* ---------- 组合推荐 / 装备推荐 ---------- */

interface ComboRow {
  augmentId: number
  name: string
  winRate: number
  samples: number
  level: string
  /** 样本够不够显示具体百分比。不够就只参与排序、不报数字。 */
  confident: boolean
}

interface ItemRow {
  itemId: number
  winRate: number
  samples: number
  bonus: number
  confident: boolean
  pickRate: number
  score: number
}

/** 样本不足时统一显示这个，不给玩家看"3 个样本算出来的胜率"。 */
const NOT_ENOUGH_SAMPLES = '样本不足'

const comboRows = ref<ComboRow[]>([])
const itemRows = ref<ItemRow[]>([])
/** 组合装备推荐（叠上已选强化）。和 itemRows 的区别只有"有没有把强化算进去"。 */
const comboItemRows = ref<ItemRow[]>([])
const comboLoaded = ref(false)

/** 已经点选过的强化（按阶段顺序），组合推荐和装备推荐都靠它。 */
const pickedAugmentIds = computed<number[]>(() =>
  HEXTECH_STAGES.map((stage) => stageState[stage].pickedId).filter((id): id is number => typeof id === 'number')
)

/**
 * 组合装备推荐用了哪几个已选强化 —— **把名字直接摆出来**。
 *
 * 用户实机问过"我没选海克斯，为什么这里就有推荐？"：那个区原来只写"按已选强化修正"，
 * 玩家无从判断它到底用了什么、以及为什么该信它。写上名字，"为什么有推荐"就自答了。
 */
const pickedLabel = computed(() =>
  pickedAugmentIds.value
    .map((id) => augmentName(id))
    .filter(Boolean)
    .join(' + ')
)

/**
 * "已选强化 1" —— 组合推荐拿它当锚点。
 *
 * 取的是**当前阶段之前最近一次点选**，不是第一次点选。
 * 原来写的是 pickedAugmentIds[0]（第一次），而注释写的是"上一轮选的" —— 两者在
 * 三级/七级两轮时恰好相同所以看不出来，但到了十一级/十五级就错得很明显：
 * 那时玩家已经有 2~3 个强化了，再拿**三级**那个当锚点，等于把最近选的两个全忽略掉。
 */
const comboAnchorId = computed<number | null>(() => {
  const current = currentStage.value
  let anchor: number | null = null
  for (const stage of HEXTECH_STAGES) {
    if (current !== null && stage >= current) {
      break
    }
    const id = stageState[stage].pickedId
    if (typeof id === 'number') {
      anchor = id
    }
  }
  return anchor
})

type ComboPanelResult = {
  available: boolean
  estimates: ComboRow[]
  items: ItemRow[]
  comboItems: ItemRow[]
  /** 该英雄全 211 张牌的快照统计（胜率/选取率/名次）。 */
  augmentStats?: AugmentStat[]
  /** 全局强化榜（快照口径），英雄没数据时兜底。 */
  globalStats?: AugmentStat[]
}

function comboBridge(): {
  hextechComboPanel?: (payload: unknown) => Promise<ComboPanelResult>
} | undefined {
  return (window as unknown as {
    electronAPI?: { hextechComboPanel?: (payload: unknown) => Promise<ComboPanelResult> }
  }).electronAPI
}

/**
 * 拉一次组合/装备数据。失败就静默降级（面板只显示识别结果）。
 *
 * **不要因为拿不到英雄就整块不拉**：局内有时 backend 还没给出 championId，
 * 而"已选强化1 × 三张候选"这条（强化对层）不需要英雄就能算，照样有用。
 * 主进程那边会按有没有英雄自动决定给不给装备推荐。
 */
async function refreshCombo(): Promise<void> {
  const revision = gameSession.revision
  const api = comboBridge()
  if (!api?.hextechComboPanel) {
    return
  }
  const champ = championId.value ?? 0
  const stage = currentStage.value
  const candidates = stage === null ? [] : stageCards(stage).map((card) => card?.augmentId ?? 0)
  try {
    const result = await api.hextechComboPanel({
      championId: champ,
      aug1Id: comboAnchorId.value,
      candidates,
      pickedAugments: pickedAugmentIds.value
    })
    if (!gameSession.isCurrent(revision)) return
    comboLoaded.value = Boolean(result?.available)
    // 主进程按 candidates 的顺序回估计值，所以下标一一对应
    comboRows.value = (result?.estimates ?? [])
      .map((row, index) => ({ ...row, augmentId: candidates[index] }))
      .filter((row) => row.augmentId > 0 && row.winRate !== null && row.samples > 0)
    // 快照口径的英雄强化统计：横条的"普通胜率 / 选取率 / 排名"全部走它
    if (result?.augmentStats?.length) {
      augmentStats.value = result.augmentStats
    }
    if (result?.globalStats?.length) {
      globalStats.value = result.globalStats
    }
    itemRows.value = result?.items ?? []
    comboItemRows.value = result?.comboItems ?? []
    // 记一行：实机时"面板上到底有没有组合推荐/装备推荐"就从这行看。
    // 它跟在签名变化（也就是换轮/重随）后面，频率很低，不会刷屏。
    // 前两行是原因诊断：没快照 / 没英雄 / 候选为空，都能从这几个数看出来。
    stripLog(
      'combo rows=' + comboRows.value.length +
        ' confident=' + comboRows.value.filter((row) => row.confident).length +
        ' items=' + itemRows.value.length +
        ' level=' + (comboRows.value[0]?.level ?? '-') +
        ' loaded=' + String(comboLoaded.value) +
        ' champ=' + String(championId.value ?? 0) +
        ' anchor=' + String(comboAnchorId.value ?? 0) +
        // 快照统计的条数：榜单/最适配四个空了就看这两个数 ——
        // 0 是"没取到"，211 是"取到了但被过滤掉"。
        ' augStats=' + String(augmentStats.value.length) +
        ' gStats=' + String(globalStats.value.length) +
        ' rows=' + String(rankingRows.value.length)
    )
  } catch (error) {
    if (!gameSession.isCurrent(revision)) return
    comboLoaded.value = false
    stripLog('combo 拉取失败: ' + String(error))
  }
}

function estimateFor(augmentId: number): ComboRow | null {
  return comboRows.value.find((row) => row.augmentId === augmentId) ?? null
}

function formatEstimate(augmentId: number): string {
  const row = estimateFor(augmentId)
  if (!row) {
    return '—'
  }
  return row.confident ? (row.winRate * 100).toFixed(1) + '%' : NOT_ENOUGH_SAMPLES
}

function estimateClass(augmentId: number): string {
  const row = estimateFor(augmentId)
  if (!row) {
    return ''
  }
  return row.level === 'combo' ? 'lv-combo' : row.level === 'champAug' ? 'lv-champ' : 'lv-weak'
}



/* ---------- 打字兜底：识别不出来就手动输入 ---------- */

const manualQuery = ref('')
const manualFocused = ref(false)

/**
 * 候选建议：按名字包含匹配，最多 8 条。
 *
 * 用"包含"而不是前缀：玩家记得的往往是名字中间那几个字
 * （"硬币"、"耀光"、"棱彩"），前缀匹配基本用不上。
 */
const manualMatches = computed<Array<{ augmentId: number; name: string }>>(() => {
  const query = manualQuery.value.trim()
  if (!query) {
    return []
  }
  return augmentDefinitions.value
    .map((row) => ({ augmentId: Number(row.augmentId), name: String(row.name ?? '') }))
    .filter((row) => row.name.includes(query))
    .slice(0, 8)
})

function onManualInput(event: Event): void {
  manualQuery.value = (event.target as HTMLInputElement).value
}

/** 仅记事件类型，诊断鼠标是否到达浮窗，不保存输入框内容。 */
function logPanelPointer(): void { stripLog('[mouse] 面板收到 pointerdown') }
function logPanelClick(): void { stripLog('[mouse] 面板收到 click') }

/**
 * 手动选一张。
 *
 * 打进来的那张**可能不在这轮识别到的三张里**（识别漏了、或者玩家重随后
 * 认出来的还是旧三张），所以先把它补进当前槽位的卡位再记录，
 * 否则槽位里会显示一个"已选但看不见"的状态。
 */
function pickManually(match: { augmentId: number; name: string }): void {
  const stage = openStage.value
  if (stage === null) {
    return
  }
  const cards = stageState[stage].cards
  if (!cards.some((card) => card?.augmentId === match.augmentId)) {
    const empty = cards.findIndex((card) => card === null)
    if (empty >= 0) {
      cards[empty] = { augmentId: match.augmentId, name: match.name }
    } else {
      cards[cards.length - 1] = { augmentId: match.augmentId, name: match.name }
    }
  }
  recordPick(stage, { augmentId: match.augmentId, name: match.name })
  manualQuery.value = ''
  manualFocused.value = false
}

/* ---------- 鼠标：默认穿透，压到可点区域才唤醒 ---------- */

/** 上一次报给主进程的 hover 状态 —— 值没变就不再发 IPC。 */
let lastHoverArmed: boolean | null = null

function setHoverArmed(armed: boolean): void {
  if (lastHoverArmed === armed) {
    return
  }
  lastHoverArmed = armed
  void stripBridge()?.setHextechOverlayHoverArmed?.(armed)
}

let hitRectTimer: number | null = null

/**
 * 把可点区域的矩形报给主进程。
 *
 * 主进程用它自己轮询光标位置做命中判断 —— 这条链路**不依赖事件转发**，
 * 因为实测 RP 自己的局内窗口收不到转发的 mousemove（见 hextechOverlay.ts）。
 * 报的是窗口内坐标（getBoundingClientRect 的 left/top/right/bottom）。
 */
function pushHitRects(): void {
  if (typeof document === 'undefined') {
    return
  }
  const rects = Array.from(document.querySelectorAll('.hit')).map((el) => {
    const rect = (el as HTMLElement).getBoundingClientRect()
    return [rect.left, rect.top, rect.right, rect.bottom]
  })
  // TAB 按着的时候把整块右侧面板也算可点：按 TAB 的意图就是"要操作面板"，
  // 不该还要精确悬停到某个按钮上。**横条不在内** —— 它是纯显示，永远穿透。
  if (tabHeld.value) {
    const panel = document.querySelector('.ingame-panel')
    if (panel) {
      const rect = (panel as HTMLElement).getBoundingClientRect()
      rects.push([rect.left, rect.top, rect.right, rect.bottom])
    }
  }
  void stripBridge()?.setHextechOverlayHitRects?.(rects)
}

/** 合并同一帧内的多次变更：面板一变就重报，但不要每个 setter 都报一次。 */
function scheduleHitRectPush(): void {
  if (hitRectTimer !== null) {
    return
  }
  hitRectTimer = window.setTimeout(() => {
    hitRectTimer = null
    pushHitRects()
  }, 120)
}

/**
 * 鼠标移动命中测试。
 *
 * 靠 `forward: true`：窗口默认是鼠标穿透的，但移动事件仍会转发到渲染进程，
 * 所以这里能用 elementFromPoint 精确判断"鼠标是不是压在某块可点区域上"，
 * 是就唤醒交互，不是就继续保持穿透 —— 面板不会把游戏那一块的点击吃掉。
 *
 * 这套机制在 `rankpeek-research/…/dsh-followup/exp/forward-mouse` 里用**真实 OS 鼠标事件**
 * 验证过（不是 CDP 注入 ——
 * 那会绕过穿透逻辑，测了等于没测）：悬停到可点区域 ARM=true、移到空白 ARM=false、
 * 真点一下能收到 MOUSEDOWN/MOUSEUP/CLICK。
 *
 * **不要给 root 加 @mouseleave 来恢复穿透**：实测切到可交互那一瞬间 Chromium 会补发
 * 一次合成的 enter/leave，用 leave 去关会"刚唤醒就自己关掉"，点击直接穿到游戏里。
 * 恢复穿透只走 mousemove 的命中测试这一条路。
 */
/**
 * mousemove 的一帧一次合并。
 *
 * 【2026-10-18 性能修复】原来每个 mousemove 都直接做一次 elementFromPoint +
 * 一次 IPC —— 鼠标在面板上划过时每秒几十上百次。现在合并到**每帧最多一次**
 * （requestAnimationFrame），并且命中状态没变化时 setHoverArmed 不再发 IPC。
 * 判定口径与原来完全一致，只是不再重复算。
 */
let moveRaf = 0
let pendingMovePoint: { x: number; y: number } | null = null

function onPanelMouseMove(event: MouseEvent): void {
  pendingMovePoint = { x: event.clientX, y: event.clientY }
  if (moveRaf) {
    return
  }
  moveRaf = window.requestAnimationFrame(() => {
    moveRaf = 0
    const point = pendingMovePoint
    pendingMovePoint = null
    if (!point) {
      return
    }
    applyMouseMove(point.x, point.y)
  })
}

function applyMouseMove(clientX: number, clientY: number): void {
  // 正在输入时强制保持可交互：否则鼠标一离开输入框就穿透，字打不进去。
  // 移开后由 blur 清掉 manualFocused，下一次 mousemove 自然恢复穿透。
  if (manualFocused.value) {
    setHoverArmed(true)
    return
  }
  const el = document.elementFromPoint(clientX, clientY)
  const onHit = Boolean(el && (el as HTMLElement).closest?.('.hit'))
  // TAB 按着时：整块右侧面板都算可点 —— 和主进程按 hitRects 判的口径保持一致，
  // 否则两条链路会互相打架（一个说可点、一个说穿透）。横条不算。
  const inPanel = tabHeld.value && Boolean(el && (el as HTMLElement).closest?.('.ingame-panel'))
  setHoverArmed(onHit || inPanel)
}

/**
 * 图标加载失败就藏掉，别显示碎图。
 *
 * 实测资产代理里确实有一批 id 取不到（海斗专有装备，如 23405 / 11363 / 30060
 * 在 /api/v1/asset/item/ 下是 404），与其挂个破图，不如留白。
 */
function hideBrokenIcon(event: Event): void {
  const el = event.target as HTMLImageElement
  if (el) {
    el.style.visibility = 'hidden'
  }
}

/**
 * 强化名一律**在渲染时解析**，不把名字存进状态。
 *
 * 存名字会踩一个真实的坑：定义表/榜单是异步来的，早于它到达的卡片会把
 * `#2034` 这种 id 名字固化下来，之后定义到了也不会更新（截图里就是这么发现的）。
 * 渲染时解析则会跟着 ref 一起重算。
 */
function augmentName(augmentId?: number | null): string {
  if (augmentId == null) {
    return ''
  }
  return slotRow(augmentId)?.name || '#' + augmentId
}

/**
 * 面板"常驻"开关。
 *
 * 为什么需要：面板默认只在**三张牌都认出来**时出现。识别偶尔会漏一张（合成集 27 条里 2 条），
 * 那一刻面板不出现 —— 玩家就**没有任何办法手动纠错**，那一轮的组合/装备推荐也就全丢了。
 * 打开常驻之后面板一直挂着，点阶段槽位就能手动选。
 *
 * 存 localStorage：跨局保留，不用每局重新打开。
 */
const PIN_STORAGE_KEY = 'hextech.inGamePanelPinned'
const pinned = ref(false)
try {
  pinned.value = localStorage.getItem(PIN_STORAGE_KEY) === '1'
} catch {
  // 隐私模式/存储被禁：保持默认的"自动"即可
}

function togglePinned(): void {
  pinned.value = !pinned.value
  try {
    localStorage.setItem(PIN_STORAGE_KEY, pinned.value ? '1' : '0')
  } catch {
    // 存不上也不影响本次生效
  }
}

/**
 * 右侧面板什么时候显示：**识别到三张牌 || 按住 TAB || 常驻**。
 *
 * ⛔ **这一行被我来回改了三次，谁都不要再动它。** 用户 2026-10-14 的原话：
 *   「就在原来逻辑上加一个按 TAB 时候右侧面板正常显示这么难吗？」
 *   「强化时候右侧也不显示」          ← 我把 detected 去掉造成的
 *   「按 TAB 时候上方的强化不显示是正常行为，因为扫不到强化，
 *     但是不影响右侧的面板行为」
 *
 * 所以就是**原来的逻辑（detected || pinned）再加一个 tabHeld**：
 *
 *   顶部横条 = `v-if="detected"`                —— 只看识别，扫不到就不显示（这是对的）
 *   右侧面板 = `detected || tabHeld || pinned`  —— 识别到就出现；按 TAB 也出现
 *
 * 【我踩的坑，写在这里防止再犯】我两次把它改成 `tabHeld || pinned`
 * （08696ac0 / c7ac07ec），每次都把"识别到牌时面板自动出现"这个**原有行为**弄没了 ——
 * 用户立刻发现"右侧面板消失了""强化时候右侧也不显示"。
 * **原来能用的行为，一个字都不该动；新需求只做加法。**
 */
const panelVisible = computed(() => detected.value || tabHeld.value || pinned.value)
watch(pinned, () => setStripActive(detected.value), { immediate: true })

/**
 * 百分位排名用的"池子"。
 *
 * 为什么需要：胜率 49% 和选取率 8% **直接加权会被胜率完全吃掉**
 * （49*0.6 + 8*0.4 ≈ 32.6，选取率的贡献几乎看不见）。所以先各自换成
 * "在这个英雄的强化里排第几"（0~1），再加权 —— 这就是需求里选的方案 b（全池百分位）。
 *
 * 池子用当前英雄的强化矩阵；矩阵样本不足时退回全局榜，和 slotRow 的口径一致。
 */
const scorePool = computed(() => {
  const championRows = rankingRows.value.filter(
    (row) => row.winRate !== null && row.winRate !== undefined && row.winRate !== ''
  )
  const rows = championRows.length >= 20 ? championRows : augmentBoard.value
  const pick = (row: { winRate?: unknown; pickRate?: unknown }, key: 'winRate' | 'pickRate') => {
    const value = Number(row[key])
    return Number.isFinite(value) ? value : null
  }
  return {
    win: rows.map((row) => pick(row, 'winRate')).filter((v): v is number => v !== null).sort((a, b) => a - b),
    pick: rows.map((row) => pick(row, 'pickRate')).filter((v): v is number => v !== null).sort((a, b) => a - b)
  }
})

/** 值在池子里的百分位（0~1）。池子为空或值缺失时给 0.5（中性，不偏向任何一张）。 */
function percentileOf(sorted: number[], value: unknown): number {
  const num = Number(value)
  if (!sorted.length || !Number.isFinite(num)) {
    return 0.5
  }
  let lo = 0
  let hi = sorted.length
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if (sorted[mid] < num) {
      lo = mid + 1
    } else {
      hi = mid
    }
  }
  return lo / sorted.length
}

/** 普通口径里胜率的权重（需求：胜率要更重，70~80 都可以）。 */
const W_NORMAL_WIN = 0.75
/** 普通分与组合分的权重（甲：两边各自合成一个分，再按这个比例加权）。 */
const W_COMBO_VS_NORMAL = 0.5

/** 普通口径分：榜单的胜率与选取率各自换百分位后加权。 */
function normalScore(augmentId: number): number {
  const row = slotRow(augmentId)
  const pool = scorePool.value
  return (
    W_NORMAL_WIN * percentileOf(pool.win, row?.winRate) +
    (1 - W_NORMAL_WIN) * percentileOf(pool.pick, row?.pickRate)
  )
}

/**
 * 组合口径分：把组合胜率放到**同一个胜率池子**里换百分位。
 *
 * 注意一个性质：组合胜率是按"英雄+已选强化"算的，整组可能整体偏高/偏低，
 * 所以这个百分位会被整体平移 —— 但**同一轮三张牌共享同一个平移量**，
 * 排序不受影响（我们只用它来比这三张）。
 */
function comboScore(augmentId: number): number | null {
  const row = estimateFor(augmentId)
  // 同上：只有"英雄 × 之前 × 当前"那一层才是组合口径。
  // champAug（英雄 × 当前）已经在普通分里算过了，这里再用一次就是重复计权。
  return row && row.confident && row.level === 'combo'
    ? percentileOf(scorePool.value.win, row.winRate)
    : null
}

/**
 * 最终推荐分：**组合可用就按权重合成，不可用就退回普通口径**（需求明确要求）。
 */
function recommendScore(augmentId: number): number {
  const base = normalScore(augmentId)
  const combo = comboScore(augmentId)
  return combo === null ? base : W_COMBO_VS_NORMAL * combo + (1 - W_COMBO_VS_NORMAL) * base
}

/** 这一轮推荐哪张的 augmentId（横条窗口要用，见 stripRecommendedId）。 */
const recommendedId = computed(() => {
  const index = recommendedSlotIndex.value
  return index >= 0 ? slots[index]?.augmentId ?? null : null
})

/** 这一轮三张里推荐哪一张（分数最高）。 */
const recommendedSlotIndex = computed(() => {
  let bestIndex = -1
  let bestScore = -Infinity
  slots.forEach((slot, index) => {
    const augmentId = slot.augmentId
    if (augmentId === null || augmentId <= 0) {
      return
    }
    const score = recommendScore(augmentId)
    if (score > bestScore) {
      bestScore = score
      bestIndex = index
    }
  })
  return bestIndex
})

/**
 * 顶部横条三格的数据（识别结果 -> 展示字段）。
 * 注意**必须放在 recommendedSlotIndex 之后** —— bestSlotIndex 直接引用它，
 * 放前面会踩 TDZ（实测整个组件挂载失败、页面全白）。
 */
const slotInfos = computed<Array<SlotInfo | null>>(() => {
  // **用 stageState 而不是 slots**：slots 会被扫描循环按当前识别结果覆写
  // （没认到牌时就是 [null,null,null]），预览/刚进对局那几秒会把它清空 ——
  // 实测横条因此一直显示"未选择"。stageState 是"这一轮记下来的三张"，
  // 只在一轮开始时写、不会被打扫，也正是横条该显示的东西（和小卡同一个源）。
  const stage = currentStage.value
  const cards = stage === null ? [] : stageCards(stage)
  return [0, 1, 2].map((index) => {
    const card = cards[index]
    return card ? slotRow(card.augmentId) : null
  })
})

/** 横条里哪一格带"最优先"徽标：用最终推荐分（组合不可用时 recommendScore 自己退回普通口径）。 */
const bestSlotIndex = recommendedSlotIndex

/**
 * 组合胜率显示什么。
 *
 * 【修过一次，记下来】原来判的是 `row.confident && row.level === 'combo'`，
 * 不满足就显示"请先在右侧点选"。用户实机撞到：**第一轮明明选了「有始有终」，
 * 第二轮（重掷后）三张牌上却都写着"请先在右侧点选"**。
 *
 * 原因是 L3 格（英雄 × 之前 × 当前）样本不足时，`estimateAugment` 会
 * **向更粗的层收缩**（这正是收缩估计的设计），level 就变成 champAug / pair 了。
 * **把"数据不够"说成"你没点选"是错的** —— 玩家没法从这句话推出该做什么，
 * 而且它和右边面板上明明记着的已选强化自相矛盾。
 *
 * 现在只判一件事：**有没有"之前的强化"**。
 * 有就给数 —— 收缩值本身就是对"英雄 × 之前 × 当前"的最好估计，
 * 层不同用颜色区分（绿=真组合层 / 黄=英雄×当前 / 灰=更粗），
 * 样本量卡片下方本来就单独显示（"样本 · N 场"），可信度玩家自己看得到。
 */
function comboText(augmentId: number): string {
  if (comboAnchorId.value === null) {
    // 真的没有"之前" —— 这是这句提示唯一成立的地方
    return '请先在右侧点选'
  }
  const row = estimateFor(augmentId)
  if (!row || row.winRate === null) {
    return '—'
  }
  // 组合层的样本同样要够 —— 5 场算出来的 60% 和 5 场的组合胜率一样没有意义
  if (row.samples < SAMPLE_MIN) {
    return '样本不足'
  }
  return (row.winRate * 100).toFixed(1) + '%'
}


function rateValue(value: number | string | null | undefined): number {
  if (value === null || value === undefined || value === '') {
    return Number.NEGATIVE_INFINITY
  }
  const numeric = typeof value === 'number' ? value : Number.parseFloat(value)
  return Number.isFinite(numeric) ? numeric : Number.NEGATIVE_INFINITY
}

/** 局内面板里展示一条强化需要的最小字段（英雄矩阵和全局榜单都能映射过来）。 */
interface SlotInfo {
  augmentId: number
  name: string
  /** kSilver / kGold / kPrismatic —— 卡片描边按稀有度上色（跟参考项目一样）。 */
  rarity: string | null
  tier: string | null
  rank: string | null
  winRate: number | string | null
  pickRate: number | string | null
  /** aramgg 口径的样本局数（面板上的「规模」）。 */
  numGames: string | null
  /**
   * 这张卡的数据口径。
   *
   * 本英雄矩阵没有胜率时只能退回 101 的全局榜 —— 那是**所有英雄**的胜率，
   * 跟本英雄的口径不是一回事，所以要在卡面上写清楚，别让人以为是同一个东西。
   */
  scope: 'champion' | 'global' | 'none'
  /**
   * 本英雄口径的样本太薄（< SAMPLE_MIN），**不显示百分比**。
   *
   * 2026-10-22 用户实机撞到「发条魔灵 × 战争交响乐 60.00%」，一查只有 5 场
   * （3 胜 2 负），95% 置信区间是 26%~69%。这种数字会让人真的去选那张牌，
   * 所以改成样本不足时直接写「样本不足」，不给数字。
   */
  insufficient: boolean
}

/** 展示具体百分比前，本英雄口径至少要有的样本场数。 */
const SAMPLE_MIN = 30

function sampleCount(value: unknown): number {
  const n = typeof value === 'number' ? value : Number(value)
  return Number.isFinite(n) ? n : 0
}

/**
 * 查一个强化的展示数据。
 *
 * **不回退全局**（用户 2026-10-17 明确要求）。
 *
 * 以前英雄层样本不足（`winRate=null`）就整张卡改用全局榜，注释还写着"不混着来"——
 * 它确实没混，**但也没告诉玩家现在显示的是全局**。实测：用户看到
 * "阿克尚 × 面包和奶酪 **56.81%**"，那其实是**所有英雄合计**（14381 场）的胜率，
 * 阿克尚自己只有 **3 场**。玩家会因此真的去选这张牌。
 *
 * 现在一律显示**本英雄的真实胜率 + 真实样本数**（样本数在徽标上，写"样本 · 3 场"），
 * 让玩家自己判断可信度 —— 这比替他判断"样本不足所以不给看"更诚实。
 *
 * 只有"英雄还没识别出来"（`augmentStats` 为空）时才走全局，并且由 scope 明确标注"全局"。
 */
function slotRow(augmentId: number | null): SlotInfo | null {
  if (augmentId === null) {
    return null
  }
  // 英雄没识别出来时 augmentStats 是空的、rankingRows 会退回全局榜 ——
  // 那种情况必须走 fromBoard 的口径，不能把全局值当英雄值。
  const hasChampionStats = augmentStats.value.length > 0
  const fromChampion = hasChampionStats
    ? rankingRows.value.find((row) => row.augmentId === augmentId)
    : undefined
  const fromBoard = augmentBoard.value.find((row) => row.augmentId === augmentId)
  const fromDefinitions = augmentDefinitions.value.find((row) => row.augmentId === augmentId)
  if (!fromChampion && !fromBoard && !fromDefinitions) {
    return null
  }
  return {
    augmentId,
    name: fromChampion?.name || fromBoard?.name || fromDefinitions?.name || '#' + augmentId,
    rarity: fromChampion?.rarity ?? fromBoard?.rarity ?? fromDefinitions?.rarity ?? null,
    // T 级已去掉（第三方口径，快照里没有对应物）
    tier: null,
    rank: fromChampion
      ? fromChampion.rank ?? null
      : fromBoard?.winRank == null
        ? null
        : String(fromBoard.winRank),
    winRate: fromChampion ? fromChampion.winRate ?? null : fromBoard?.winRate ?? null,
    pickRate: fromChampion ? fromChampion.pickRate ?? null : fromBoard?.pickRate ?? null,
    numGames: fromChampion ? fromChampion.numGames ?? null : null,
    scope: fromChampion ? 'champion' : fromBoard ? 'global' : 'none',
    // 走本英雄口径但样本太薄 → 不给百分比（全局口径天生几十万，不用管）
    insufficient: fromChampion ? sampleCount(fromChampion.numGames) < SAMPLE_MIN : false
  }
}

function tierLabel(tier: string | null): string {
  if (!tier) {
    return '—'
  }
  return tier.startsWith('T') ? tier : 'T' + tier
}

function formatRate(value: number | string | null | undefined): string {
  const numeric = rateValue(value)
  if (!Number.isFinite(numeric)) {
    return '—'
  }
  return (numeric <= 1 ? numeric * 100 : numeric).toFixed(2) + '%'
}

/** 「规模 · 9.2万」——样本局数，超过一万按万显示。 */
function formatGames(value: string | null): string | null {
  if (!value) {
    return null
  }
  const numeric = Number.parseInt(String(value).replace(/[^0-9]/g, ''), 10)
  if (!Number.isFinite(numeric) || numeric <= 0) {
    return null
  }
  if (numeric >= 10000) {
    return (numeric / 10000).toFixed(1) + '万'
  }
  return String(numeric)
}

/**
 * 面板底部的小徽标：这个强化在该英雄上攒了多少样本局。
 *
 * 之前这里对胜率最高的那张写「推荐」、其余写「规模」，但数字是同一个东西
 * （样本局数），看着像两种指标。现在统一写「样本 · N 局」，
 * 「推荐」由卡片上角那枚金色「最优先」徽标负责。
 */
function badgeText(info: SlotInfo): string {
  const games = formatGames(info.numGames)
  // 本英雄口径直接写「样本 · N 场」；全局口径必须写清"全局"，否则又是混口径
  if (info.scope !== 'global' && games) {
    return t('hextech.overlaySample') + ' · ' + games + t('hextech.overlayGamesUnit')
  }
  if (info.rank) {
    const scope = info.scope === 'global' ? t('hextech.overlayScopeGlobal') + ' · ' : ''
    return scope + t('hextech.colRank') + ' #' + info.rank
  }
  return tierLabel(info.tier)
}

/** 同一份名单只推一次（按首尾 + 数量做指纹）。 */
let pushedNamesSignature = ''
function pushRecognizerNames(names: string[]): Promise<void> | undefined {
  const signature = names.length + ':' + names[0] + ':' + names[names.length - 1]
  if (signature === pushedNamesSignature) {
    return undefined
  }
  pushedNamesSignature = signature
  const api = (window as unknown as {
    electronAPI?: { setHextechRecognizerNames?: (list: string[]) => Promise<number> }
  }).electronAPI
  return api?.setHextechRecognizerNames?.(names).then(
    (count) => {
      console.warn('[hextech-overlay] 识别候选表已推送：' + count + ' 个名字')
    },
    () => undefined
  )
}

async function load(): Promise<void> {
  loading.value = true
  try {
    await refreshGameSession()
    const revision = gameSession.revision
    const data = await apiClient.getHextechOverlay(manualChampionId.value)
    if (!gameSession.isCurrent(revision)) return
    overlay.value = data
    if (!championOptions.value.length) {
      try {
        championOptions.value = await apiClient.getChampionOptions()
      } catch {
        // 英雄名加载失败不影响强化数据
      }
    }
    if (!augmentDefinitions.value.length) {
      try {
        augmentDefinitions.value = await apiClient.getHextechAugmentDefinitions()
      } catch {
        // 拿不到定义时退回用英雄排行当候选
      }
    }
    // **两种模式都要取一次快照统计**（装备推荐 + 英雄强化统计）。
    //
    // 侧栏（选人阶段）的"最适配四个 / 强化榜单"现在也是快照口径，而它以前直接吃
    // overlay.detail.augments，所以从来没有调过 refreshCombo —— 换源之后不补这一句，
    // 侧栏就是空的（实测：最适配四个显示"该英雄暂无强化数据"、榜单 0/0）。
    // 这里传不了候选牌，但主进程在没有候选时照样会回两份统计（见 hextech-combo:panel）。
    void refreshCombo()
    // 全局榜单不再从后端拉 —— augmentBoard 现在是从快照的 globalStats 派生的 computed。
    // 候选表用**101 榜单**而不是"全部定义"：
    // 定义接口里有 594 条，混着 TFT / 竞技场 / 已下线的强化，去重后 474 个——候选越多
    // 越容易认错（实测：474 个时候选分数掉到门槛以下，本来能认的卡变成认不出）。
    // 101 榜单正好是本版本海斗真实在用的 211 个，与从 150 万局对局数据统计出来的完全一致。
    if (augmentBoard.value.length) {
      const names = [
        ...new Set(augmentBoard.value.map((row) => row.name).filter((name): name is string => Boolean(name)))
      ]
      void pushRecognizerNames(names)
    }
  } catch {
    // 单次失败不影响下一次轮询
  } finally {
    loading.value = false
  }
}

/**
 * 截取三个强化标题区域 -> OCR -> 匹配 -> 填进三块面板。
 *
 * 静默模式（轮询用）不弹提示；扫不到就累计 missStreak，连续两次空就收起面板。
 */
async function scanCandidates(options: { silent?: boolean } = {}): Promise<void> {
  if (scanning.value) {
    return
  }
  // 自动轮询（silent）只在海斗局里跑；手动扫描（F1 / 按钮）不受限 ——
  // 那是校准和排障用的，拦掉反而添乱。
  if (options.silent && !hextechOcrAllowed()) {
    return
  }
  scanning.value = true
  scanMessage.value = ''
  let revision = gameSession.revision
  try {
    await refreshGameSession()
    revision = gameSession.revision
    const api = (window as unknown as {
      electronAPI?: {
        recognizeAugmentTitles?: () => Promise<{
          available: boolean
          texts: string[]
          textsBySlot?: string[][]
          message?: string
        }>
      }
    }).electronAPI
    if (!api?.recognizeAugmentTitles) {
      if (!options.silent) {
        flashMessage(t('hextech.overlayScanUnavailable'))
      }
      return
    }
    // 抓屏和识别现在都在主进程按需完成（GDI 抓 978x64，约 6ms，零 GPU），
    // 这里不再有常驻桌面视频流，也就没有"DXGI 冻帧拿到旧画面"那个坑了。
    const outcome = await api.recognizeAugmentTitles!()
    if (!gameSession.isCurrent(revision)) return
    if (!outcome.available) {
      if (!options.silent) {
        flashMessage(t('hextech.overlayScanUnavailable'))
      }
      return
    }
    // 同一个名字可能挂着好几个 id（例：回归基本功 = 4 / 1004）。匹配到没数据的那个，
    // 卡片就只能显示「—」。按名字去重时优先留**有数据**的 id（英雄矩阵或全局榜单里有的）。
    const withData = new Set<number>([
      ...rankingRows.value.map((row) => row.augmentId),
      ...augmentBoard.value.map((row) => row.augmentId)
    ])
    const byName = new Map<string, AugmentCandidate>()
    for (const row of augmentDefinitions.value.length ? augmentDefinitions.value : rankingRows.value) {
      const name = row.name || ''
      if (!name) {
        continue
      }
      const current = byName.get(name)
      if (!current || (!withData.has(current.augmentId) && withData.has(row.augmentId))) {
        byName.set(name, { augmentId: row.augmentId, name })
      }
    }
    const candidates: AugmentCandidate[] = [...byName.values()]
    // 按卡位（左/中/右）各自匹配：顺序不能乱，参考项目也是按卡位写结果
    const perSlot: Array<number | null> = [0, 1, 2].map((index) => {
      const texts = outcome.textsBySlot?.[index] ?? []
      let best: { augmentId: number; confidence: number } | null = null
      for (const text of texts) {
        const match = matchAugmentTitle(text, candidates)
        if (match && (!best || match.confidence > best.confidence)) {
          best = { augmentId: match.augmentId, confidence: match.confidence }
        }
      }
      return best ? best.augmentId : null
    })

    // 等级每 2 秒刷一次就够（只在升级时变），别每 0.25 秒打一次 IPC。
    // 它是"现在是第几轮"的权威口径，和"识别到三张牌"互相印证：
    // 等级说第几轮 + 牌确实出来了 = 就是这一轮；重随不改等级，所以不会被误判。
    if (Date.now() - lastLevelPollAt > 2000) {
      lastLevelPollAt = Date.now()
      void refreshLiveLevel()
    }

    const decision = applyOverlayGate(gate.value, perSlot)
    gate.value = decision.state
    slots.forEach((slot, index) => {
      slot.augmentId = decision.state.slots[index]
    })
    if (decision.opened) {
      setStripActive(true)
      // **每次都按等级同步阶段**，不要把它关在 `if (!roundOpen)` 里面。
      //
      // syncStageFromLevel() 本身是幂等的（只在"更靠后的阶段"时才推进），所以重复调用
      // 是安全的。而它被关在里面时踩过一个坑：正常游戏里 OCR 的背景误读让门控迟迟
      // 判不出"这一轮结束了"，roundOpen 一直是 true → 开轮时整块被跳过 → 阶段不推进
      // → 新的一轮的牌记进上一轮槽位，把上一次点选覆盖掉（用户实测）。
      const levelSynced = syncStageFromLevel()
      if (!roundOpen) {
        roundOpen = true
        // **等级优先**：它是权威口径，重随不会改等级，所以不会被误判成新一轮。
        // 拿不到等级时才回退到"卡片消失又出现"的时间启发式（见 clearedAt 的说明）。
        if (!levelSynced) {
          // 卡片特征：**有任意一张是上一轮就有的 = 重随**（同一轮换牌），阶段不推进；
          // 三张全是新的 = 新一轮。
          const nowIds = slots
            .map((slot) => slot.augmentId)
            .filter((id): id is number => id !== null && id > 0)
          const kept = nowIds.filter((id) => lastRoundCardIds.has(id))
          if (nowIds.length > 0 && kept.length > 0) {
            stripLog('重随（保留 ' + kept.length + ' 张：' + kept.join(',') + '），阶段不推进')
          } else if (nowIds.length > 0) {
            stripLog('三张全新 -> 新一轮')
            beginRound()
          } else {
            // 连牌都没认出来，只能靠时间兜底
            const sinceCleared = Date.now() - clearedAt
            if (clearedAt > 0 && sinceCleared < REROLL_GAP_MS) {
              stripLog('重随（时间兜底 ' + Math.round(sinceCleared / 100) / 10 + 's）')
            } else {
              beginRound()
            }
          }
        }
      }
      // 只在三张牌的签名变了才重记 + 重拉，别每 0.25 秒打一次 IPC。
      //
      // 签名一变就记 + 重拉（原来的行为）。
      //
      // 这里曾经加过一道"连续 N 次一致才落定"的确认闸门，用来挡住换卡动画期的抖动帧 ——
      // **已撤回**：闸门一犹豫面板就整个空掉（实测连续两轮"未选择"），
      // 为了修"偶尔记错一个名字"把"面板正常工作"搞坏了，这个取舍是错的。
      // 抖动帧的问题以后用"先记、后覆盖"的方式解决，不该卡住显示。
      const cardSignature = slots.map((slot) => slot.augmentId ?? 0).join(',')
      if (cardSignature !== lastCardSignature) {
        lastCardSignature = cardSignature
        rememberRound()
        void refreshCombo()
      }
    }
    if (decision.cleared) {
      setStripActive(false)
      roundOpen = false
      clearedAt = Date.now()
      // 快照这一轮的牌，供下次判断"重随还是新一轮"（见 lastRoundCardIds）
      lastRoundCardIds = new Set(
        slots.map((slot) => slot.augmentId).filter((id): id is number => id !== null && id > 0)
      )
      lastCardSignature = ''
      // 面板要没了，输入态一起清：否则输入框已经不在 DOM 里，
      // 窗口还会因为 manualFocused 保持可交互，把游戏那一块的点击吃掉。
      manualFocused.value = false
      manualQuery.value = ''
      void refreshCombo()
      // 每轮小结：这一轮三张各认出了没、没认出的原因是什么。
      // 没有它就算不出真实的单卡成功率 —— 只靠"结果变化"的日志是测不出来的。
      if (roundBest.filled > 0 || roundBest.attempts > 0) {
        stripLog(
          'round summary 三张认出 ' + roundBest.filled + '/3, 采样 ' + roundBest.attempts + ' 轮, 原因=' + JSON.stringify(roundBest.reasons)
        )
      }
      roundBest = { filled: 0, attempts: 0, reasons: {} }
    }
    if (decision.state.visible && !decision.cleared) {
      roundBest.attempts++
      const filled = perSlot.filter((id) => id != null).length
      if (filled > roundBest.filled) roundBest.filled = filled
      const reasonSlots = (outcome as { slots?: Array<{ reason?: string }> }).slots
      if (reasonSlots) {
        for (const s of reasonSlots) {
          if (s?.reason) roundBest.reasons[s.reason] = (roundBest.reasons[s.reason] ?? 0) + 1
        }
      }
    }
    // 每次"状态有变化"才写一行日志，别刷屏
    const signature = perSlot.join(',')
    if (signature !== lastLoggedSignature) {
      lastLoggedSignature = signature
      stripLog(
        'ocr slots=[' + signature + '] texts=' + JSON.stringify(outcome.textsBySlot ?? []) +
          ' visible=' + String(decision.state.visible) +
          ' opened=' + String(decision.opened) +
          ' candidates=' + String(candidates.length) +
          // 闸门特征：**误弹时最需要的就是这一串**。
          // 打团那一下 bg / ink / rel / uniform 到底是多少，直接决定阈值该收到哪里 ——
          // 以前这些只在"没认出来"时才打，所以误弹时反而什么都看不到。
          ' gate=' +
            JSON.stringify(
              ((outcome as { slots?: Array<{ gate?: unknown }> }).slots ?? []).map(
                (s) => s?.gate ?? null
              )
            )
      )
    }
    if (!options.silent) {
      const found = perSlot.filter((id) => id != null).length
      flashMessage(
        found
          ? t('hextech.overlayScanDone', { count: found })
          : t('hextech.overlayScanNoMatch')
      )
    }
  } catch (caught) {
    if (!gameSession.isCurrent(revision)) return
    if (!options.silent) {
      flashMessage(caught instanceof Error ? caught.message : String(caught))
    }
  } finally {
    scanning.value = false
  }
}

let lastLoggedSignature = ''

/**
 * 这一局该不该跑海斗 OCR（阶段 B 的模式门控）。
 *
 * 以前只看 phase：只要 InProgress 就扫，排位 / 普通大乱斗照样跑 OCR + 常驻抓屏
 * —— 那半个核就是这么烧掉的。现在还要模式是海斗。
 *
 * **模式信息拿不到时保守放行**（见 shared/hextechMode.ts）：后端字段一缺失就
 * 静默停掉功能，比多烧点 CPU 更糟；真发生了会打一行 warn。
 */
let missingModeWarned = false
/**
 * 这一局该不该跑识别。
 *
 * ⚠️ **快照的 phase 不在对局里时，它的 queueId/gameMode 描述的不是当前这局，不能拿来拦。**
 *
 * 实测踩过这个坑：**选人阶段的 gameMode 是 ARAM，只有对局里才是海斗的 KIWI**。
 * overlay 是 /overlay 的快照（8 秒一轮，请求失败还不会更新），阶段掉线之后这份
 * "选人阶段的模式信息"会一直挂在那儿，于是门控永远否决 —— 表现就是
 * **贴片窗口开着、整局一条 `[ocr]` 都没有，三张牌全错过**。
 */
function hextechOcrAllowed(): boolean {
  if (!isInGamePhase(overlay.value?.phase)) {
    return true
  }
  const info = { queueId: overlay.value?.queueId, gameMode: overlay.value?.gameMode }
  if (!hasHextechModeInfo(info)) {
    if (!missingModeWarned) {
      missingModeWarned = true
      console.warn('[hextech-overlay] /overlay 没给 queueId/gameMode，模式门控这次失效（保守放行）')
    }
    return true
  }
  return isHextechMode(info)
}

/** 自适应轮询：扫完这一轮再决定下一轮隔多久（有卡片就快，没卡片就慢）。 */
/**
 * 问主进程：游戏主进程在不在。
 *
 * LCU 的 gameflow 在对局中途会掉（见 scheduleRescan 里的说明），这个判据跟 LCU 无关。
 */
function gameProcessRunning(): Promise<boolean> {
  const api = (window as unknown as { electronAPI?: {
    hextechGameSession?: () => Promise<string | null>
    isHextechGameRunning?: () => Promise<boolean>
  } })
    .electronAPI
  if (api?.hextechGameSession) return refreshGameSession()
  return api?.isHextechGameRunning?.() ?? Promise.resolve(false)
}

/** 兜底判据生效只记一次，避免刷屏。 */
let processFallbackLogged = false
/** 识别门控的开关状态，变了才打日志。 */
let lastInHextechGameLogged: boolean | null = null

/** 本轮的识别统计（用于算真实成功率）：三张最多认出几个、失败原因各出现几次。 */
/** 当前这一轮强化三选一开着没有（用来判断"新一轮开始"）。 */
let roundOpen = false
/**
 * 门控刚刚关掉的时刻（毫秒）。
 *
 * 为什么要记它：**重随时卡片会短暂消失**（游戏要播动画），门控于是走 cleared、
 * roundOpen 变 false；等新牌出现时就被当成"进新的一轮"，阶段白白往前推一格 ——
 * 实测就是这么错的：玩家还在 3 级，面板却提示"未点选 7 级"。
 * 一轮真实的对局间隔是分钟级，重随只有一两秒，所以用时间差就能分开。
 */
let clearedAt = 0
/** 卡片消失后多久内重新出现算"重随"而不是"新一轮"（最后兜底用）。 */
const REROLL_GAP_MS = 5000

/**
 * 上一轮那三张牌的 id。
 *
 * **判断"重随"还是"新一轮"最直接的特征**（用户提的）：
 *   - 三张**同时**刷新  = 新一轮（游戏一次给你三张新牌）
 *   - 只有**某一张**变化 = 重随（同一轮换一张）
 * 这比时间可靠，也比等级更贴现场 —— 等级是权威口径（重随不改等级），
 * 卡片特征是现场证据，两者互相印证。
 */
let lastRoundCardIds = new Set<number>()
/** 三张牌的签名，变了才重记记录 + 重拉组合数据。 */
let lastCardSignature = ''

let roundBest: { filled: number; attempts: number; reasons: Record<string, number> } = {
  filled: 0,
  attempts: 0,
  reasons: {}
}

function scheduleRescan(delay: number): void {
  if (rescanTimer !== null) {
    window.clearTimeout(rescanTimer)
  }
  rescanTimer = window.setTimeout(async () => {
    rescanTimer = null
    // 本轮起点：排下一次时用它扣掉本轮耗时，否则实际间隔会变成「扫描耗时 + 档位」
    //（一轮抓屏+识别约 37ms，250ms 档实际会变成 287ms，重掷连拍时越拖越慢）。
    const tickStartedAt = Date.now()
    if (mode.value !== 'in-game') {
      scheduleRescan(IN_GAME_IDLE_MS)
      return
    }
    // 只有「在海斗对局里」才值得跑识别（阶段 B 模式门控）。
    //
    // ⚠️ 不能只看 LCU 的 phase：国服/WeGame 环境下 LCU 会在对局中途把 gameflow
    // session 掉成 None（实测进游戏约 75 秒后 /lol-gameflow/v1/session 直接 404、
    // phase 变成 None）。那一刻起 RP 就再也不扫了，七级/十一级的卡全部错过。
    // 所以加一道与 LCU 无关的兜底判据：游戏主进程在不在。
    const phaseSaysInGame = isInGamePhase(overlay.value?.phase)
    const processSaysInGame = phaseSaysInGame ? false : await gameProcessRunning()
    if (processSaysInGame && !processFallbackLogged) {
      processFallbackLogged = true
      stripLog('LCU 阶段已掉成非对局，改用"游戏主进程在不在"兜底继续识别 processFallback=true')
    }
    // FORCE_SCAN 只在 dev 且 hash 显式带了 scan=1 时为真，生产永远走原来的门控
    const ocrAllowed = hextechOcrAllowed()
    const inHextechGame = FORCE_SCAN || ((phaseSaysInGame || processSaysInGame) && ocrAllowed)
    // 门控的"要不要扫"以前是**完全静默**的：被否掉时日志里一个字都没有，
    // 出问题只能靠猜（实测就这么猜了很久）。这里只在意变化时打一行，把三个输入摊开。
    if (inHextechGame !== lastInHextechGameLogged) {
      lastInHextechGameLogged = inHextechGame
      stripLog(
        '识别门控 ' + (inHextechGame ? '开' : '关') +
          ' phase=' + String(overlay.value?.phase ?? '-') +
          ' queueId=' + String(overlay.value?.queueId ?? '-') +
          ' gameMode=' + String(overlay.value?.gameMode ?? '-') +
          ' phaseInGame=' + phaseSaysInGame +
          ' processInGame=' + processSaysInGame +
          ' modeOk=' + ocrAllowed
      )
    }
    // 只有真正在打海斗才扫：贴片窗口会一直活着，不然识别会没完没了地跑
    if (!inHextechGame) {
      scheduleRescan(IN_GAME_IDLE_MS)
      return
    }
    void scanCandidates({ silent: true }).finally(() => {
      const now = Date.now()
      // 命中期间每秒刷新一次"再保持 10s"，所以连续出卡就一直停在快档
      if (gate.value.visible && now - lastActiveRefreshAt >= ACTIVE_REFRESH_MS) {
        lastActiveRefreshAt = now
        activeUntil = now + ACTIVE_HOLD_MS
      }
      const interval = now < activeUntil ? IN_GAME_ACTIVE_MS : IN_GAME_IDLE_MS
      const elapsed = Date.now() - tickStartedAt
      scheduleRescan(Math.max(0, interval - elapsed))
    })
  }, delay)
}

function closeOverlay(): void {
  const api = (window as unknown as { electronAPI?: { closeWindow?: () => Promise<void> } }).electronAPI
  if (api?.closeWindow) {
    void api.closeWindow()
    return
  }
  window.close()
}

function applyMode(next: 'champ-select' | 'in-game' | 'in-game-strip'): void {
  const api = (window as unknown as { electronAPI?: { setHextechOverlayMode?: (mode: string) => Promise<boolean> } }).electronAPI
  void api?.setHextechOverlayMode?.(next)
}

/**
 * 局内识别轮询节奏（自适应）。
 *
 * 基准 0.5s；**一旦识别到三卡就升到 0.25s，并保持 10 秒**——命中期间每秒刷新一次
 * 这 10 秒，所以"一直在出卡"就一直是 0.25s；最后一次命中之后满 10 秒回到基准。
 *
 * 为什么敢跑这么密：抓屏是主进程按需 GDI 抓一小块（978x64，约 6ms，零 GPU），
 * 识别一轮约 5ms。
 *
 * 两个口径都要知道，别只看一个：
 *
 * **① 只算抓屏**（scripts/devtools/hextech-recognizer-selftest.mjs B 段，实测 6.06ms/次）：
 *     0.5s 档 1.21%     0.25s 档 2.42%
 *   —— 注释里原来写的"1.2% / 2.4%"就是这个口径，**是对的**，不是估的。
 *   （我上一轮误以为它偏低 3 倍，其实是拿它跟整进程数比，口径不同。）
 *
 * **② 整个进程树**（10 秒均值，用合成卡条跑真实识别）：
 *     没卡（0.5s 档）：主进程 2.34%，合计约 2.5%
 *     有卡（0.25s 档）：主进程 6.4~7.5%，渲染进程 0.3~0.8%，合计约 7.3~8.0%
 *
 * 结论：**开销几乎全在主进程的抓屏 + 推理上，渲染层可以忽略**。
 * 鼠标穿透轮询也在那 0.3~0.8% 里 —— 单独 bench（exp/cursor-poll-bench）：
 * getCursorScreenPoint + getBounds 每次 0.0054ms，25Hz 折合 0.0135% 单核。
 * （②测量时屏幕上是合成卡条 + 桌面窗口，真机抓游戏画面可能略有出入。）
 *
 * 而且三选一界面会一直停着等玩家选（实测挂着 60 秒都不消失），不怕错过。
 */
const IN_GAME_IDLE_MS = 500
const IN_GAME_ACTIVE_MS = 250
/** 命中后保持快档的时长。 */
const ACTIVE_HOLD_MS = 10_000
/**
 * 刷新「再保持 10 秒」的最小间隔。
 *
 * 【2026-10-19 改】原来是 1000ms。用户规格是「只要三张卡同时存在就不断刷新这 10 秒」，
 * 而快扫本身就是 250ms 一档，所以对齐到 250ms：每次确认三张卡都在就续一次命。
 * 1 秒的节流会让「刚重掷完、只剩最后一帧能命中」的情况接不上，面板提前掉回慢档。
 */
const ACTIVE_REFRESH_MS = 250
let activeUntil = 0
let lastActiveRefreshAt = 0

watch(
  mode,
  (next) => {
    applyMode(next)
    if (next === 'in-game') {
      // 等窗口切完形态、卡片画出来再截图识别；没卡片就一直空着
      // 是否新局由游戏启动身份判断；同一局的 mode 抖动不清状态。
      window.setTimeout(() => void scanCandidates({ silent: true }), 1200)
    }
  },
  { immediate: true }
)

/**
 * 面板一变就重报可点区域。
 *
 * 依赖列在这里是故意的：面板显隐、展开的阶段、三张牌、推荐列表、输入建议、
 * 未点选提醒 —— 任何一个变了，可点区域的范围就变了。
 */
watchEffect(() => {
  void detected.value
  void openStage.value
  void comboRows.value.length
  void itemRows.value.length
  void manualMatches.value.length
  void missedPickWarning.value
  void stageState[3].pickedId
  void stageState[7].pickedId
  void stageState[11].pickedId
  void stageState[15].pickedId
  scheduleHitRectPush()
})

/**
 * 把面板的**内容高度**回报给主进程，让窗口缩到刚好。
 *
 * 为什么不能固定高度：内容随状态变（有没有装备推荐、有没有展开阶段槽位、有没有提示条），
 * 固定 640 的结果就是内容少时下面一大片空的 —— 用户实测反馈"高度太高、和信息不匹配"。
 */
function reportPanelHeight(): void {
  const api = (window as unknown as {
    electronAPI?: { reportHextechPanelHeight?: (height: number) => void }
  }).electronAPI
  const el = document.querySelector('.ingame-panel') as HTMLElement | null
  if (!api?.reportHextechPanelHeight || !el) {
    return
  }
  api.reportHextechPanelHeight(el.scrollHeight)
}

// 每次重渲染后量一次内容高度报给主进程 —— 内容随状态变（有没有装备推荐、
// 有没有展开阶段槽位、有没有提示条），窗口要跟着缩，否则内容少时下面一大片空的。
onUpdated(() => {
  if (mode.value === 'in-game') {
    reportPanelHeight()
  }
})

onMounted(() => {
  // 三个局内窗口的 HTML title 本来一样，调试时（CDP 按标题选窗口）分不出来。
  // skipTaskbar 之下玩家看不到标题，改了只有好处。
  if (mode.value === 'in-game') {
    document.title = 'RankPeek 海斗面板'
  }
  const preset = readSlotOverride()
  // 预览模式**不跑识别轮询**。
  // 没有游戏时扫描只会得出"没卡"，然后走 decision.cleared 把 setStripActive(false)，
  // 于是面板刚亮就被关掉、窗口退回鼠标穿透 —— 结果就是"看得见但点不动"，
  // 排查了半天才发现是预览自己在跟自己打架。这里直接返回，并把窗口点亮。
  if (previewMode) {
    // **走真实的轮次逻辑**：把三张牌填进 slots，然后调游戏里那同一对
    // beginRound() / rememberRound()。之前预览是自己另写一份种子代码，
    // 结果这两条最容易错的路径（轮次推进、三张牌记进槽位）在离线时**从来没被测过**。
    for (let index = 0; index < PREVIEW.rounds.length; index++) {
      const ids = PREVIEW.rounds[index]
      if (!ids) {
        continue
      }
      ids.forEach((id, slotIndex) => {
        slots[slotIndex].augmentId = id
      })
      beginRound()
      rememberRound()
      // 前两轮算已点选，后两轮留着不点，好让"未点选"提醒也能看到
      if (index < 2) {
        const card = stageCards(HEXTECH_STAGES[index])[0]
        if (card) {
          recordPick(HEXTECH_STAGES[index], card)
        }
      }
    }
    openStage.value = HEXTECH_STAGES[PREVIEW.rounds.length - 1]
    setStripActive(true)
    void refreshCombo()
    void load()
    refreshTimer = setInterval(() => {
      void load()
    }, 8000)
    return
  }
  // 调试预置了卡片就不再跑 OCR 轮询，否则几秒后会被"扫空"清掉
  if (!preset.length) {
    scheduleRescan(IN_GAME_IDLE_MS)
  }
  if (preset.length) {
    // 调试用：直接把三格填上（同时把门控打开，否则面板不显示）
    gate.value = {
      visible: true,
      missStreak: 0,
      slots: [0, 1, 2].map((index) => preset[index] ?? null),
      signature: 'debug'
    }
    preset.forEach((augmentId, index) => {
      slots[index].augmentId = augmentId
    })
  }
  void load()
  refreshTimer = setInterval(() => {
    void load()
  }, 8000)
})

onUnmounted(() => {
  if (refreshTimer) {
    clearInterval(refreshTimer)
    refreshTimer = null
  }
  if (rescanTimer !== null) {
    window.clearTimeout(rescanTimer)
    rescanTimer = null
  }
  if (messageTimer) {
    window.clearTimeout(messageTimer)
    messageTimer = null
  }
})
</script>

<style scoped>
/* ---------- 局内：三张强化卡上方的数据面板（配色照参考项目：暗金 + 象牙白） ---------- */
/* 外壳永远透明：没识别到三选一时，屏幕上不该挂一条空面板（读条界面就会露馅）。 */
.ingame-root {
  position: relative;
  width: 100vw;
  height: 100vh;
  box-sizing: border-box;
  background: transparent;
  /* **绝不能用 drag**：-webkit-app-region: drag 会把整块区域交给系统的窗口拖拽逻辑，
     mousedown/mouseup/click 一律进不到 DOM —— 表现就是"面板看得见、点不动"。
     （选人窗口那边早就踩过一次同类坑，注释在 .pick-panel 上。）
     局内面板 movable:false，本来也不需要拖。 */
  -webkit-app-region: no-drag;
  overflow: hidden;
}

/*
 * 面板的外观挂在「有内容才渲染」的这一层上。
 *
 * ⚠️ 局内这套样式画在一个**透明置顶窗口**上、压在游戏画面之上，所以这里**只用
 * 纯色 + 1px 边框 + 文字 + 小图标**：带 blur 的 box-shadow / text-shadow / 外发光
 * 会让这一层每次重绘都重新栅格化，而 50px 的外阴影还会把窗口的光栅面积撑大一圈。
 * 信息量靠边框色和文字就够 —— 别再往这里加回模糊。
 */
.ingame-panels {
  /* 顶部横条：绝对定位在窗口顶部，位置对齐三张强化卡。
     窗口几何是"横条 + 面板"的并集（见 hextechOverlay.ts 的 inGameUnionBounds），
     所以横条要从窗口左上角开始铺。纯显示 —— 里面没有任何 .hit，鼠标穿透。 */
  position: absolute;
  left: 0;
  top: 0;
  width: 1048px;
  height: 149px;
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 10px;
  box-sizing: border-box;
  padding: 8px 10px;
  background:
    radial-gradient(circle at top right, rgba(194, 156, 109, 0.16), transparent 46%),
    linear-gradient(145deg, rgba(17, 25, 35, 0.95), rgba(9, 14, 19, 0.97));
  border: 1px solid rgba(200, 169, 106, 0.24);
  border-radius: 6px;
}

.ingame-card {
  position: relative;
  display: grid;
  grid-template-columns: 44px minmax(0, 1fr);
  align-items: center;
  gap: 10px;
  min-width: 0;
  padding: 8px 10px 14px;
  border: 1px solid rgba(244, 236, 220, 0.09);
  border-radius: 4px;
  background: linear-gradient(180deg, rgba(244, 236, 220, 0.035), transparent), rgba(12, 18, 25, 0.78);
  color: #f4ecdc;
  overflow: hidden;
}

/* 稀有度描边：跟参考项目同一套色 */
.ingame-card.rarity-kGold {
  border-color: rgba(200, 169, 106, 0.42);
  background: linear-gradient(135deg, rgba(200, 169, 106, 0.16), transparent 48%), rgba(12, 18, 25, 0.84);
}

.ingame-card.rarity-kSilver {
  border-color: rgba(166, 177, 184, 0.32);
  background: linear-gradient(135deg, rgba(166, 177, 184, 0.12), transparent 48%), rgba(12, 18, 25, 0.84);
}

.ingame-card.rarity-kPrismatic {
  border-color: rgba(194, 156, 109, 0.4);
  background: linear-gradient(135deg, rgba(194, 156, 109, 0.14), transparent 48%), rgba(12, 18, 25, 0.84);
}

.ingame-card.best {
  border: 2px solid #e2c384;
  background: rgba(17, 29, 38, 0.92);
}

.ingame-pick {
  position: absolute;
  top: 0;
  right: 0;
  padding: 1px 8px 2px;
  border-radius: 0 0 0 4px;
  background: #e2c384;
  color: #402d00;
  font-size: 10px;
  font-weight: 900;
  line-height: 1.4;
}

.ingame-icon-frame {
  width: 44px;
  height: 44px;
  display: flex;
  align-items: center;
  justify-content: center;
  border: 1px solid rgba(226, 192, 143, 0.34);
  border-radius: 4px;
  background: rgba(8, 21, 30, 0.9);
  overflow: hidden;
}

.ingame-card.best .ingame-icon-frame {
  border-color: rgba(226, 195, 132, 0.62);
}

.ingame-icon {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.ingame-body {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 5px;
}

.ingame-name {
  font-size: 14px;
  font-weight: 900;
  line-height: 1.2;
  color: #f4ecdc;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.ingame-card.best .ingame-name {
  color: #e2c384;
}

.ingame-stats {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 6px;
}

.ingame-stat {
  padding: 3px 7px;
  border: 1px solid rgba(244, 236, 220, 0.1);
  border-radius: 4px;
  background: rgba(7, 10, 13, 0.34);
  white-space: nowrap;
}

.ingame-stat small {
  display: block;
  color: #6f7a82;
  font-size: 9px;
  font-weight: 700;
}

.ingame-stat b {
  color: #f4ecdc;
  font-size: 12px;
  font-weight: 900;
}

.ingame-badge {
  align-self: flex-start;
  padding: 1px 6px;
  border: 1px solid rgba(200, 169, 106, 0.28);
  border-radius: 4px;
  background: rgba(194, 156, 109, 0.1);
  color: #c29c6d;
  font-size: 10px;
  font-weight: 700;
  line-height: 1.5;
  white-space: nowrap;
}

.ingame-card.best .ingame-badge {
  border-color: rgba(226, 195, 132, 0.42);
  background: rgba(226, 195, 132, 0.12);
  color: #e2c384;
}


.ingame-empty {
  grid-column: 1 / -1;
  margin: auto;
  color: #6f7a82;
  font-size: 11px;
}

.ingame-message {
  position: absolute;
  left: 50%;
  top: 2px;
  transform: translateX(-50%);
  z-index: 3;
  margin: 0;
  padding: 1px 8px;
  border: 1px solid rgba(200, 169, 106, 0.28);
  border-radius: 4px;
  background: rgba(7, 10, 13, 0.86);
  color: #e2c27a;
  font-size: 10px;
  white-space: nowrap;
  pointer-events: none;
}

/* ---------- 选人阶段：贴客户端旁边的窄侧栏（观感对齐参考项目 + WeGame 侧栏） ---------- */
.pick-root {
  width: 100vw;
  height: 100vh;
  padding: 6px;
  box-sizing: border-box;
  background: transparent;
}

.pick-panel {
  /* 窄窗和宽窗共用一套 DOM，靠容器查询换布局 */
  container-type: inline-size;
  position: relative;
  display: flex;
  flex-direction: column;
  height: 100%;
  box-sizing: border-box;
  border: 1px solid rgba(200, 169, 106, 0.24);
  border-radius: 6px;
  background: linear-gradient(145deg, rgba(17, 25, 35, 0.97), rgba(9, 14, 19, 0.98));
  box-shadow: inset 0 0 24px rgba(194, 156, 109, 0.08), 0 18px 50px rgba(0, 0, 0, 0.42);
  color: #f4ecdc;
  overflow: hidden;
  /* 拖拽区只留标题栏：整块都是 drag 会把滚轮事件吃掉，榜单就滚不动了 */
  -webkit-app-region: no-drag;
}

.pick-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 8px 10px;
  border-bottom: 1px solid rgba(244, 236, 220, 0.08);
  -webkit-app-region: drag;
}

.champ {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.champ-icon {
  width: 36px;
  height: 36px;
  border-radius: 6px;
  border: 1px solid rgba(200, 169, 106, 0.28);
  flex-shrink: 0;
}

.champ-copy {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}

.champ-name {
  font-size: 14px;
  font-weight: 700;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.champ-meta {
  font-size: 11px;
  color: #a99f8c;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.champ-meta b {
  color: #f4ecdc;
  font-weight: 600;
}

.pick-actions {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-shrink: 0;
  -webkit-app-region: no-drag;
}

.icon-btn {
  width: 24px;
  height: 24px;
  display: flex;
  align-items: center;
  justify-content: center;
  border: 1px solid rgba(200, 169, 106, 0.28);
  border-radius: 4px;
  background: rgba(7, 10, 13, 0.5);
  color: #c29c6d;
  font-size: 13px;
  line-height: 1;
  cursor: pointer;
}

.icon-btn:hover {
  border-color: rgba(226, 194, 122, 0.6);
  color: #e2c27a;
}

.pick-section {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin: 0;
  padding: 8px 10px 6px;
  color: #a99f8c;
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.04em;
}

.pick-count {
  color: #6f7a82;
  font-weight: 600;
}

.pick-empty {
  margin: 0;
  padding: 8px 10px 12px;
  color: #6f7a82;
  font-size: 12px;
}

/* 最适配的四个：宽窗横排、窄窗自动落成一列 */
.best-four {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(168px, 1fr));
  gap: 6px;
  padding: 0 10px;
}

.best-card {
  display: grid;
  grid-template-columns: 30px minmax(0, 1fr) auto;
  align-items: center;
  gap: 8px;
  min-width: 0;
  padding: 6px 8px;
  border: 1px solid rgba(244, 236, 220, 0.09);
  border-radius: 4px;
  background: linear-gradient(180deg, rgba(244, 236, 220, 0.035), transparent), rgba(12, 18, 25, 0.78);
}

.best-icon-frame {
  width: 30px;
  height: 30px;
  display: flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--augment-rarity-border, rgba(226, 192, 143, 0.34));
  border-radius: 4px;
  background: var(--augment-rarity-bg, rgba(8, 21, 30, 0.9));
  box-shadow: inset 0 0 0 1px var(--augment-rarity-inner, transparent);
  overflow: hidden;
}

.best-icon {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.best-copy {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}

.best-name {
  font-size: 12px;
  font-weight: 700;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.best-meta {
  color: #6f7a82;
  font-size: 10px;
  white-space: nowrap;
}

.best-rate {
  color: #e2c27a;
  font-size: 13px;
  font-weight: 900;
  white-space: nowrap;
}

.rarity-tabs {
  display: flex;
  gap: 4px;
  padding: 0 10px 6px;
}

.rarity-tab {
  flex: 1;
  padding: 3px 6px;
  border: 1px solid rgba(200, 169, 106, 0.24);
  border-radius: 4px;
  background: rgba(7, 10, 13, 0.4);
  color: #a99f8c;
  font-size: 11px;
  cursor: pointer;
}

.rarity-tab:hover {
  border-color: rgba(226, 194, 122, 0.5);
  color: #e2c27a;
}

.rarity-tab.active {
  border-color: #e2c27a;
  background: #e2c27a;
  color: #402d00;
  font-weight: 700;
}

.pick-list {
  flex: 1;
  min-height: 0;
  margin: 0;
  padding: 0 6px 6px;
  list-style: none;
  overflow-y: auto;
  -webkit-app-region: no-drag;
  scrollbar-width: thin;
}

.pick-row {
  display: grid;
  grid-template-columns: 22px 24px minmax(0, 1fr) 26px 46px 46px;
  align-items: center;
  gap: 6px;
  padding: 3px 4px;
  border-radius: 3px;
  font-size: 12px;
}

.pick-row:nth-child(odd) {
  background: rgba(244, 236, 220, 0.03);
}

.pick-row:hover {
  background: rgba(194, 156, 109, 0.12);
}

.row-rank {
  color: #6f7a82;
  font-size: 11px;
  text-align: right;
}

.row-icon-frame {
  width: 24px;
  height: 24px;
  display: flex;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--augment-rarity-border, rgba(244, 236, 220, 0.12));
  border-radius: 3px;
  background: var(--augment-rarity-bg, rgba(8, 21, 30, 0.8));
  box-shadow: inset 0 0 0 1px var(--augment-rarity-inner, transparent);
  overflow: hidden;
}

.row-icon {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.row-name {
  min-width: 0;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.row-tier {
  color: #a99f8c;
  font-size: 11px;
}

.row-rate {
  color: #e2c27a;
  font-weight: 700;
  text-align: right;
}

.row-pick {
  color: #6f7a82;
  font-size: 11px;
  text-align: right;
}

/* 窄侧栏：挤掉次要列，别让字挤成一团 */
@container (max-width: 430px) {
  .champ-meta {
    font-size: 10px;
  }

  /* 窄窗只收起"选取率"：T 级要留着（玩家看的就是这套排名） */
  .pick-row {
    grid-template-columns: 20px 24px minmax(0, 1fr) 24px 44px;
  }

  .row-pick {
    display: none;
  }
}
/* ------------------------------------------------------------------ *
 * 局内右侧面板：四个阶段槽位 + 组合推荐 + 装备推荐
 *
 * 交互说明：窗口默认 setIgnoreMouseEvents(true, {forward:true}) 鼠标穿透，
 * 但移动事件仍会转发到渲染层；渲染层用 elementFromPoint 命中 .hit 时
 * 才通过 IPC 唤醒交互。所以这里用 pointer-events:none 兜底，
 * 只有 .hit 是可点的 —— 面板空白处永远不会吃掉游戏的鼠标操作。
 *
 * 刻意**不用 backdrop-filter**：那玩意每帧要过 GPU 合成，在我们已经
 * 把抓屏从 GPU 挪走之后没必要再把它请回来。半透明纯色即可。
 * ------------------------------------------------------------------ */
.ingame-root {
  position: relative;
  width: 100%;
  height: 100%;
  pointer-events: none;
  /* 同上：整块面板都不能是拖拽区，否则点击会被系统吃掉 */
  -webkit-app-region: no-drag;
}

.ingame-panel {
  /* 右侧面板：绝对定位在窗口右侧。
     底边**再往上让出 56px** —— 窗口底(799)只是"小地图上沿"的估算值，
     实机反馈还是会压到小地图，所以留出余量。高度按内容自适应。 */
  position: absolute;
  right: 12px;
  bottom: 110px;
  /* 272 = 320 × 0.85。实机反馈 320 会稍微压到计分板，窄 15% 让开。
     **改这里必须同步改 hextechOverlay.ts 的 IN_GAME_PANEL.width**（那边决定窗口并集）。 */
  width: 272px;
  height: auto;
  max-height: 100%;
  display: flex;
  flex-direction: column;
  gap: 8px;
  box-sizing: border-box;
  padding: 10px;
  border: 1px solid rgba(200, 169, 106, 0.22);
  border-radius: 12px;
  background: rgba(12, 15, 20, 0.92);
  color: #e9e2d4;
  overflow-y: auto;
  overflow-x: hidden;
}

.ingame-panel .hit {
  pointer-events: auto;
}

/* 识别卡的主数据行：**胜率大字号**（玩家最关心的），选取率小字号跟在右边。
   之前两个并排同样字号，主次不分。 */
.ingame-main {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin-top: 2px;
}

.ingame-win {
  color: #f0e6d2;
  font-size: 17px;
  font-weight: 800;
  line-height: 1.1;
}

/* 样本不足：不显示数字，用正常字号写「样本不足」，别撑爆那一行 */
.ingame-win.thin {
  font-size: 12px;
  font-weight: 700;
  color: #9aa4b2;
  letter-spacing: 0.5px;
}

/* 注意类名是 **ingame-pickrate**，不是 ingame-pick ——
   后者是"最优先"角标（position:absolute; top:0; right:0），复用它会让选取率飞到右上角。
   （同类坑踩过两次了：.ingame-mini 那次也是复用了已存在的类名。） */
.ingame-pickrate {
  color: #8a929a;
  font-size: 10px;
}

/* 识别卡第三行：组合胜率 */
.ingame-combo-line {
  display: flex;
  align-items: baseline;
  gap: 6px;
  margin-top: 3px;
  padding-top: 3px;
  border-top: 1px dashed rgba(200, 169, 106, 0.2);
}

.ingame-combo-line small {
  color: #7d858d;
  font-size: 10px;
}

.ingame-combo-line b {
  color: #8fd8a8;
  font-size: 12px;
  font-weight: 800;
}

.ingame-combo-line b.lv-champ {
  color: #e8d08a;
}

.ingame-combo-line b.lv-weak {
  color: #8a929a;
  font-weight: 600;
}

/* 滑块开关（自动/常驻）：两个选项并排，下面一个滑动的指示块。
   用滑块而不是按钮，是因为"当前在哪个状态"要一眼看出来 —— 按钮只显示当前值，
   玩家不知道另一个选项是什么、也不知道点一下会变成什么。 */
.ingame-switch {
  position: relative;
  display: flex;
  align-items: center;
  margin-left: auto;
  padding: 2px;
  border: 1px solid rgba(200, 169, 106, 0.3);
  border-radius: 999px;
  background: rgba(16, 21, 28, 0.95);
  cursor: pointer;
  user-select: none;
}

.ingame-switch-opt {
  position: relative;
  z-index: 1;
  width: 34px;
  text-align: center;
  color: #6f7a82;
  font-size: 10px;
  font-weight: 700;
  line-height: 16px;
  transition: color 0.15s;
}

.ingame-switch-opt.active {
  color: #0f151b;
}

/* 指示块：默认盖在"自动"上，.on 时滑到"常驻" */
.ingame-switch-thumb {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 34px;
  height: 16px;
  border-radius: 999px;
  background: #8fd8a8;
  transition: transform 0.15s ease, background 0.15s;
}

.ingame-switch.on .ingame-switch-thumb {
  transform: translateX(34px);
  background: #e8c87a;
}

.ingame-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 8px;
}

.ingame-title {
  color: #e2c384;
  font-size: 12px;
  font-weight: 800;
}

.ingame-champ {
  color: #9aa4ad;
  font-size: 11px;
}

.ingame-warn {
  margin: 0;
  padding: 5px 8px;
  border: 1px solid rgba(220, 110, 90, 0.35);
  border-radius: 6px;
  background: rgba(200, 90, 70, 0.18);
  color: #f0a894;
  font-size: 11px;
  line-height: 1.35;
}

.ingame-stages {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: 4px;
}

.ingame-stage {
  display: flex;
  flex-direction: column;
  gap: 1px;
  padding: 5px 4px;
  border: 1px solid rgba(200, 169, 106, 0.2);
  border-radius: 7px;
  background: rgba(255, 255, 255, 0.03);
  color: #c9d1d8;
  font-size: 10px;
  text-align: center;
  overflow: hidden;
}

.ingame-stage b {
  color: #e2c384;
  font-size: 11px;
}

.ingame-stage span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ingame-stage.active {
  border-color: rgba(226, 195, 132, 0.55);
  background: rgba(226, 195, 132, 0.12);
}

.ingame-stage.done {
  border-color: rgba(110, 190, 140, 0.45);
}

.ingame-manual {
  display: flex;
  flex-direction: column;
  gap: 3px;
}

.ingame-input {
  box-sizing: border-box;
  width: 100%;
  padding: 4px 7px;
  border: 1px solid rgba(200, 169, 106, 0.25);
  border-radius: 6px;
  background: rgba(255, 255, 255, 0.05);
  color: #e9e2d4;
  font-size: 11px;
  outline: none;
}

.ingame-input::placeholder {
  color: #6f7a82;
}

.ingame-suggests {
  display: flex;
  flex-wrap: wrap;
  gap: 3px;
}

.ingame-suggest {
  padding: 3px 6px;
  border: 1px solid rgba(200, 169, 106, 0.28);
  border-radius: 5px;
  background: rgba(226, 195, 132, 0.1);
  color: #e2c384;
  font-size: 10px;
}

.ingame-suggest:hover {
  background: rgba(226, 195, 132, 0.22);
}

.ingame-cards {
  display: flex;
  flex-direction: column;
  gap: 5px;
}

/* 小卡横排：三张并排，只放图标 + 名字。信息越少越好点（胜率等都在上面的识别卡里）。 */
.ingame-cards {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 6px;
}


/* 小卡：**图标在上、名字在下**（竖排）。
   之前是 grid 三列（图标 | 名字 | 速率），窄面板放三张会被挤到显示不全。
   注意：改的是**这一段**，不是另加一段 —— 之前我另加了一段同名的，
   结果被这里覆盖掉（CSS 同名规则后写的赢），白改一轮。 */
.ingame-mini {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 3px;
  padding: 5px 4px 8px;
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.04);
  color: #e9e2d4;
  font-size: 11px;
  text-align: left;
}

.ingame-mini img {
  width: 30px;
  height: 30px;
  border-radius: 6px;
}

.ingame-mini-name {
  width: 100%;
  text-align: center;
  font-size: 10px;
  overflow: hidden;
  font-weight: 700;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ingame-mini-rate {
  color: #8fd8a8;
  font-weight: 800;
  white-space: nowrap;
}

/* 来源标签（组合/英雄/强化对/全局）：和数字并排、更小更淡，
   用来和下面那行"选取/胜率"（榜单口径）区分开 */
.ingame-mini-src {
  margin-right: 3px;
  color: #6f7a82;
  font-size: 9px;
  font-weight: 600;
}

.ingame-mini-rate.lv-champ {
  color: #c9c07a;
}

.ingame-mini-rate.lv-weak {
  color: #8a949c;
}

.ingame-mini-sub {
  grid-column: 2 / 4;
  display: flex;
  gap: 8px;
  color: #8a949c;
  font-size: 10px;
}

.ingame-mini-bar {
  position: absolute;
  left: 6px;
  right: 6px;
  bottom: 3px;
  height: 3px;
  border-radius: 2px;
  background: rgba(255, 255, 255, 0.07);
  overflow: hidden;
}

.ingame-mini-bar span {
  display: block;
  height: 100%;
  background: linear-gradient(90deg, #c29c6d, #e2c384);
}

.ingame-mini.chosen {
  border-color: rgba(110, 190, 140, 0.6);
  background: rgba(110, 190, 140, 0.14);
}


.ingame-mini-empty {
  grid-column: 1 / -1;
  color: #6f7a82;
}

.ingame-section {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.ingame-section h4 {
  display: flex;
  align-items: baseline;
  gap: 6px;
  margin: 0;
  color: #e2c384;
  font-size: 11px;
}

.ingame-hint {
  color: #6f7a82;
  font-size: 9px;
  font-weight: 400;
}

.ingame-combo {
  display: grid;
  grid-template-columns: 22px 1fr auto auto;
  align-items: center;
  gap: 6px;
  padding: 4px 6px;
  border-radius: 6px;
  background: rgba(255, 255, 255, 0.035);
  font-size: 11px;
}

.ingame-combo img {
  width: 22px;
  height: 22px;
  border-radius: 5px;
}

.ingame-combo-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ingame-combo b {
  color: #8fd8a8;
}

/* 样本不足：不给数字，别让玩家把它当成结论 */
.ingame-combo b.weak {
  color: #6f7a82;
  font-weight: 600;
  font-size: 10px;
}

.ingame-combo small {
  color: #6f7a82;
  font-size: 9px;
}

.ingame-items {
  display: grid;
  grid-template-columns: repeat(6, 1fr);
  gap: 4px;
}

.ingame-item {
  position: relative;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 7px;
  background: rgba(255, 255, 255, 0.04);
  overflow: hidden;
}

.ingame-item img {
  display: block;
  width: 100%;
  aspect-ratio: 1;
}

.ingame-item-rate {
  display: block;
  padding: 1px 0 2px;
  background: rgba(0, 0, 0, 0.55);
  color: #e9e2d4;
  font-size: 9px;
  font-weight: 800;
}

.ingame-item-bonus {
  position: absolute;
  top: 2px;
  right: 2px;
  padding: 0 3px;
  border-radius: 3px;
  background: rgba(110, 190, 140, 0.85);
  color: #10150f;
  font-size: 8px;
  font-weight: 800;
}

.ingame-message {
  margin: 0;
  color: #8a949c;
  font-size: 10px;
}

</style>
