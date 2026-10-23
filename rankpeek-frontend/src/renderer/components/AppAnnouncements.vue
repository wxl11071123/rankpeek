<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { currentLocale, t } from '@/i18n'
import {
  dismissRankPeekAnnouncement,
  fetchRankPeekAnnouncements,
  isRankPeekAnnouncementDismissed,
  type RankPeekAnnouncement
} from '@/services/rankpeekCloudClient'

const announcements = ref<RankPeekAnnouncement[]>([])

/*
 * 启动弹窗。
 *
 * 只有服务端标了 display === 'modal' 的公告才会弹 —— 其余照旧只躺在铃铛面板里，
 * 不打扰人。关掉之后记在本地（dismissRankPeekAnnouncement），不会重复弹。
 *
 * 服务端默认是 'panel'，所以老公告的行为一点没变；要弹窗得显式指定。
 */
const modalAnnouncement = computed(() => {
  return announcements.value.find(item =>
    item.display === 'modal' && !isRankPeekAnnouncementDismissed(item.id)
  ) ?? null
})

onMounted(() => {
  void loadAnnouncements()
})

async function loadAnnouncements() {
  // 只在 app:getVersion 失败时用到；不能写死具体版本号，否则会随版本过期
  let version = '0.0.0'
  try {
    version = await window.electronAPI?.getVersion?.() ?? version
  } catch {
    // 公告是可选功能，绝不能影响启动
  }

  announcements.value = await fetchRankPeekAnnouncements({
    version,
    platform: window.electronAPI?.platform ?? navigator.platform,
    locale: currentLocale.value,
    channel: 'stable'
  })
}

function dismissActiveAnnouncement() {
  const announcement = modalAnnouncement.value
  if (!announcement) {
    return
  }
  dismissRankPeekAnnouncement(announcement.id)
  announcements.value = announcements.value.filter(item => item.id !== announcement.id)
}

async function openAnnouncementLink() {
  const linkUrl = modalAnnouncement.value?.linkUrl
  if (!linkUrl) {
    return
  }

  if (!window.electronAPI?.openExternal) {
    window.open(linkUrl, '_blank', 'noopener,noreferrer')
    return
  }

  const result = await window.electronAPI.openExternal(linkUrl)
  if (result && !result.success) {
    window.open(linkUrl, '_blank', 'noopener,noreferrer')
  }
}
</script>

<template>
  <div
    v-if="modalAnnouncement"
    class="announcement-modal-overlay"
    role="dialog"
    aria-modal="true"
    :aria-label="modalAnnouncement.title"
    @click.self="dismissActiveAnnouncement"
  >
    <section class="announcement-modal" :class="`level-${modalAnnouncement.level}`">
      <h2 class="announcement-modal-title">{{ modalAnnouncement.title }}</h2>
      <p class="announcement-modal-body">{{ modalAnnouncement.body }}</p>
      <div class="announcement-modal-actions">
        <button
          v-if="modalAnnouncement.linkUrl"
          class="announcement-modal-primary"
          type="button"
          @click="openAnnouncementLink"
        >
          {{ t('settings.announcementOpenLink') }}
        </button>
        <button
          class="announcement-modal-close"
          type="button"
          @click="dismissActiveAnnouncement"
        >
          {{ t('settings.announcementGotIt') }}
        </button>
      </div>
    </section>
  </div>
</template>

<style scoped>
.announcement-modal-overlay {
  position: fixed;
  inset: 0;
  z-index: 4000;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  background: rgba(6, 9, 16, 0.62);
  backdrop-filter: blur(2px);
}

.announcement-modal {
  box-sizing: border-box;
  width: min(560px, 100%);
  max-height: min(78vh, 720px);
  overflow-y: auto;
  padding: 22px 24px;
  border: 1px solid rgba(var(--accent-rgb), 0.34);
  border-radius: var(--radius-lg);
  background: var(--surface-elevated, rgba(16, 21, 32, 0.98));
  box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5);
  color: var(--text-primary);
}

.announcement-modal.level-warning {
  border-color: rgba(245, 158, 11, 0.42);
}

.announcement-modal.level-critical {
  border-color: rgba(239, 68, 68, 0.42);
}

.announcement-modal-title {
  margin: 0 0 12px;
  font-size: 18px;
  line-height: 1.3;
}

/* 公告正文里的换行和 - 列表要原样保留 */
.announcement-modal-body {
  margin: 0;
  white-space: pre-wrap;
  font-size: 13.5px;
  line-height: 1.75;
  color: var(--text-secondary);
}

.announcement-modal-actions {
  display: flex;
  justify-content: flex-end;
  gap: 10px;
  margin-top: 20px;
}

.announcement-modal-primary,
.announcement-modal-close {
  padding: 8px 18px;
  border: 1px solid var(--border-color);
  border-radius: var(--radius-md);
  background: transparent;
  color: var(--text-primary);
  font-size: 13px;
  cursor: pointer;
}

.announcement-modal-primary {
  border-color: rgba(var(--accent-rgb), 0.5);
  background: rgba(var(--accent-rgb), 0.16);
  color: var(--accent-color);
}

.announcement-modal-primary:hover,
.announcement-modal-close:hover {
  background: rgba(var(--accent-rgb), 0.22);
}
</style>
