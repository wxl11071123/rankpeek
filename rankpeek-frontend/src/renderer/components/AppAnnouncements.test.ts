import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const source = readFileSync(new URL('./AppAnnouncements.vue', import.meta.url), 'utf8')

test('app announcement modal only pops for display=modal and fetches current app metadata', () => {
  assert.match(source, /fetchRankPeekAnnouncements/)
  assert.match(source, /dismissRankPeekAnnouncement/)
  assert.match(source, /isRankPeekAnnouncementDismissed/)
  assert.match(source, /window\.electronAPI\?\.getVersion/)
  assert.match(source, /platform:\s*window\.electronAPI\?\.platform \?\? navigator\.platform/)
  assert.match(source, /locale:\s*currentLocale\.value/)
  assert.match(source, /channel:\s*'stable'/)

  // 只有 display === 'modal' 才弹窗；panel 的照旧只躺在铃铛面板里，不打扰人
  assert.match(source, /item\.display === 'modal'/)

  // 弹窗本体：遮罩 + dialog 语义 + 点遮罩关闭
  assert.match(source, /class="announcement-modal-overlay"/)
  assert.match(source, /role="dialog"/)
  assert.match(source, /aria-modal="true"/)
  assert.match(source, /@click\.self="dismissActiveAnnouncement"/)
  assert.match(source, /settings\.announcementGotIt/)
  assert.match(source, /settings\.announcementOpenLink/)

  // 已经不是当年那个横幅了
  assert.doesNotMatch(source, /app-announcement-banner/)
})
