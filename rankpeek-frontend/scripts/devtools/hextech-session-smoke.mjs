/** 编译并挂载真实浮窗组件，验证跨局清空与异步旧响应隔离，不抓屏、不启动游戏。 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { createRequire } from 'node:module'
import { parse, compileScript } from '@vue/compiler-sfc'
import { build } from 'esbuild'
import { createRenderer } from 'vue'

const require = createRequire(import.meta.url)
const file = resolve('src/renderer/views/OverlayView.vue')
const descriptor = parse(readFileSync(file, 'utf8'), { filename: file }).descriptor
const script = compileScript(descriptor, { id: '对局清理验证' })
globalThis.__sessionApi = {
  getHextechOverlay: async () => ({ phase: 'None', championId: null }),
  getChampionOptions: async () => [],
  getHextechAugmentDefinitions: async () => [],
  getHextechAugments: async () => []
}
const bundle = await build({
  stdin: { contents: script.content, loader: 'ts', resolveDir: resolve('src/renderer/views') },
  bundle: true, write: false, platform: 'node', format: 'cjs', external: ['vue'],
  define: { 'import.meta.env.DEV': 'false' },
  plugins: [{ name: '只替换外部接口', setup(builder) {
    builder.onResolve({ filter: /^@\// }, ({ path }) => {
      if (['@/api/httpClient', '@/i18n', '@/utils/gameAssetUrls'].includes(path)) return { path, namespace: '替身' }
      return { path: resolve('src/renderer', path.slice(2) + (path.endsWith('.ts') ? '' : '.ts')) }
    })
    builder.onLoad({ filter: /.*/, namespace: '替身' }, ({ path }) => ({
      contents: path === '@/api/httpClient' ? 'export const apiClient = globalThis.__sessionApi' :
        path === '@/i18n' ? 'export const useI18n = () => ({t: (key) => key})' :
        'export const getAugmentIconUrl=()=>""; export const getAugmentRarityClass=()=>""; export const getChampionIconUrl=()=>""; export const getItemIconUrl=()=>""'
    }))
  } }]
})
const module = { exports: {} }
new Function('require', 'module', 'exports', bundle.outputFiles[0].text)(require, module, module.exports)
let processKey = '101:创建时间甲'
let comboReply = async () => ({ available: true, estimates: [], items: [], comboItems: [] })
let scanReply = async () => ({ available: true, texts: [], textsBySlot: [] })
let timerId = 0
globalThis.window = {
  location: { hash: '#/overlay' },
  setTimeout: () => ++timerId, clearTimeout: () => {},
  electronAPI: {
    hextechGameSession: async () => processKey,
    hextechComboPanel: (payload) => comboReply(payload),
    recognizeAugmentTitles: () => scanReply(),
    hextechGameLevel: async () => ({ level: 3 })
  }
}
globalThis.document = { querySelector: () => null, querySelectorAll: () => [] }
globalThis.localStorage = { getItem: () => null }
const component = module.exports.default
let state
const original = component.setup
component.setup = (props, context) => { state = original(props, context); return state }
component.render = () => null
const renderer = createRenderer({
  createComment: () => ({}), insert: () => {}, remove: () => {}, parentNode: () => null,
  nextSibling: () => null, createElement: () => ({}), createText: () => ({}), setText: () => {},
  setElementText: () => {}, patchProp: () => {}
})
const app = renderer.createApp(component)
app.mount({})
try {
  await state.refreshGameSession()
  await new Promise((resolve) => setTimeout(resolve, 5))
  function seed() {
    state.stageState[3].cards = [{ augmentId: 1238, name: '上一局' }, null, null]
    state.stageState[3].pickedId = 1238
    state.roundIndex.value = 1
    state.liveLevel.value = 15
    state.comboItemRows.value = [{ itemId: 1001 }]
    state.slots[0].augmentId = 1238
    state.gate.value.visible = true
  }
  seed()
  processKey = null
  await state.refreshGameSession()
  processKey = '101:创建时间甲'
  await state.refreshGameSession()
  assert.equal(state.stageState[3].pickedId, 1238, '同一局阶段抖动须保留点选')
  let releaseCombo
  comboReply = () => new Promise((resolve) => { releaseCombo = resolve })
  const oldCombo = state.refreshCombo()
  processKey = '202:创建时间乙'
  await state.refreshGameSession()
  assert.equal(state.liveLevel.value, null)
  assert.equal(state.roundIndex.value, 0)
  assert.equal(state.gate.value.visible, false)
  assert.deepEqual(state.slots.map((slot) => slot.augmentId), [null, null, null])
  for (const stage of [3, 7, 11, 15]) assert.equal(state.stageState[stage].pickedId, null)
  releaseCombo({ available: true, estimates: [], items: [{ itemId: 1001 }], comboItems: [{ itemId: 1001 }] })
  await oldCombo
  assert.deepEqual(state.itemRows.value, [])
  assert.deepEqual(state.comboItemRows.value, [])
  let releaseScan
  scanReply = () => new Promise((resolve) => { releaseScan = resolve })
  const oldScan = state.scanCandidates({ silent: true })
  while (!releaseScan) await Promise.resolve()
  processKey = '303:创建时间丙'
  await state.refreshGameSession()
  releaseScan({ available: true, texts: ['上一局'], textsBySlot: [['上一局'], ['上一局'], ['上一局']] })
  await oldScan
  assert.equal(state.roundIndex.value, 0)
  assert.equal(state.gate.value.visible, false)
  console.log('真实浮窗组件 PASS：同局保留、新局清空、旧推荐与旧识别均丢弃')
} finally {
  app.unmount()
  delete globalThis.__sessionApi
}
