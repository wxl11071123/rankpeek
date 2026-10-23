#!/usr/bin/env node
/**
 * 海斗局内面板的「一局报告」：把 dev 日志读成一张表。
 *
 *   node scripts/devtools/hextech-session-report.mjs <日志文件...>
 *
 * 用来回答实机验证时最关心的几个问题，不用人肉 grep：
 *   1. 这一局跑了几轮、每轮三张认出几张、没认出的原因是什么
 *   2. 点选记录了几次（配合 [mouse-policy] 判断"看得见但点不动"）
 *   3. 鼠标穿透有没有真的在工作（ignore=false 出现过就说明悬停唤醒生效）
 *   4. 抓屏 / 识别耗时分布，组合快照有没有载入，面板落在哪
 *   5. 所有 WARN / 异常
 */
import { readFileSync, existsSync } from 'node:fs'

const files = process.argv.slice(2)
if (!files.length) {
  console.error('用法: node scripts/devtools/hextech-session-report.mjs <日志文件...>')
  process.exit(2)
}

const num = (s) => { const v = Number(s); return Number.isFinite(v) ? v : null }
const stats = (arr) => {
  if (!arr.length) return '—'
  const s = [...arr].sort((a, b) => a - b)
  const p = (q) => s[Math.min(s.length - 1, Math.floor(q * s.length))]
  return 'n=' + s.length + ' 中位 ' + p(0.5).toFixed(1) + 'ms  p90 ' + p(0.9).toFixed(1) + 'ms  最大 ' + s[s.length - 1].toFixed(1) + 'ms'
}

for (const file of files) {
  if (!existsSync(file)) { console.log('\n### ' + file + '  (不存在)'); continue }
  const lines = readFileSync(file, 'utf8').split(/\r?\n/)
  const rounds = []          // { filled, attempts, reasons }
  const picks = []           // { stage, augment, name }
  const ocrSlots = []        // { ids, texts, opened }
  const captureMs = []
  const ocrMs = []
  const policy = []          // 'ignore=true|false'
  let newGames = 0
  let stripCount = 0
  let flicker = 0
  let snapshot = null
  let panelBounds = null
  const bad = []

  for (const raw of lines) {
    const line = raw.replace(/^\[\d+\]\s*/, '')
    if (line.includes('新的一局')) newGames++
    if (line.includes('判为阶段抖动')) flicker++
    const m1 = line.match(/round summary 三张认出 (\d)\/3, 采样 (\d+) 轮, 原因=(\{.*\})/)
    if (m1) rounds.push({ filled: num(m1[1]), attempts: num(m1[2]), reasons: m1[3] })
    const m2 = line.match(/pick stage=(\d+) augment=(\d+) name=(\S+)/)
    if (m2) picks.push({ stage: num(m2[1]), augment: num(m2[2]), name: m2[3] })
    const m3 = line.match(/strip\] ocr slots=\[([^\]]*)\] texts=(\[.*?\]) visible=(\w+) opened=(\w+)/)
    if (m3) {
      stripCount++
      const ids = m3[1].split(',').map((x) => x.trim())
      if (m3[4] === 'true') ocrSlots.push({ ids, texts: m3[2], opened: true })
    }
    const m4 = line.match(/\[ocr\] capture=(\d+)ms ocr=(\d+)ms/)
    if (m4) { captureMs.push(num(m4[1])); ocrMs.push(num(m4[2])) }
    const m5 = line.match(/\[mouse-policy\] ignore=(\w+)/)
    if (m5) policy.push(m5[1])
    const m6 = line.match(/\[hextech-combo\] (快照加载\S+)(.*)/)
    if (m6) snapshot = (m6[1] + m6[2]).trim().slice(0, 120)
    const m7 = line.match(/\[in-game-panel\] (.*)/)
    if (m7) panelBounds = m7[1].trim().slice(0, 140)
    if (/\[WARN\]|\[ERROR\]|失败|Error:|error TS/.test(line) && !line.includes('快照加载失败时')) {
      bad.push(line.trim().slice(0, 160))
    }
  }

  console.log('\n### ' + file)
  console.log('  局数(新的一局 触发)        ' + newGames + (flicker ? '   阶段抖动判据触发 ' + flicker + ' 次' : ''))
  console.log('  识别到卡片的采样帧         ' + stripCount + ' 帧，其中三张齐全 ' + ocrSlots.length + ' 帧')
  console.log('  组合快照                   ' + (snapshot ?? '（日志里没有）'))
  console.log('  局内面板                   ' + (panelBounds ?? '（日志里没有）'))
  console.log('  抓屏耗时 ' + stats(captureMs))
  console.log('  识别耗时 ' + stats(ocrMs))

  const hoverOn = policy.filter((x) => x === 'false').length
  const hoverOff = policy.filter((x) => x === 'true').length
  // 注意区分两种情况：**日志里根本没有 [mouse-policy]** = 那份日志是加这行日志之前的版本，
  // 不能据此说"悬停没生效"（第一版就是这么误报的）。
  const policyNote = policy.length === 0
    ? '   <- 这份日志里没有 [mouse-policy]（旧版本日志），无法判断穿透是否工作'
    : hoverOn === 0
      ? '   <- **悬停唤醒一次都没触发：面板看得见但点不动**'
      : '   <- 悬停唤醒生效'
  console.log('  穿透状态切换               ignore=false ' + hoverOn + ' 次 / ignore=true ' + hoverOff + ' 次' + policyNote)

  const combos = []
  for (const raw of lines) {
    const m = raw.replace(/^\[\d+\]\s*/, '').match(/combo rows=(\d+) confident=(\d+) items=(\d+) level=(\S+) loaded=(\w+) champ=(\d+) anchor=(\d+)/)
    if (m) combos.push({ rows: +m[1], confident: +m[2], items: +m[3], level: m[4], loaded: m[5] === 'true', champ: +m[6], anchor: +m[7] })
  }
  if (combos.length) {
    const last = combos[combos.length - 1]
    console.log('  组合/装备推荐             rows=' + last.rows + '(可信 ' + last.confident + ') items=' + last.items +
      ' 主导层=' + last.level + ' 快照=' + (last.loaded ? '已载入' : '**未载入**') +
      ' champ=' + (last.champ || '**未知**') + ' anchor=' + last.anchor)
    if (!last.loaded) console.log('    -> 快照没载入：面板上不会有组合/装备推荐（先跑 build-hextech-combo-snapshot.py）')
    else if (last.rows === 0) console.log('    -> 有快照但没有候选估计：多半是候选为空（这一轮三张没认全）')
    else if (last.items === 0 && last.champ === 0) {
      // 注意别说成"退到强化对层"——拿不到英雄时如果连 anchor 也没有（还没点选过），
      // 实际会退到最弱的"全局"层。直接引用日志里的主导层，不猜。
      console.log('    -> 没有装备推荐：拿不到英雄。组合推荐的实际主导层是 "' + last.level +
        '"' + (last.anchor === 0 ? '（anchor=0，还没点选过，所以只能给全局口径）' : ''))
    }
  } else {
    console.log('  组合/装备推荐             （日志里没有 combo 行 —— 旧版本日志）')
  }
  console.log('  点选记录                   ' + (picks.length ? picks.map((p) => p.stage + '级=' + p.name).join('  ') : '（0 次）' +
    (hoverOn > 0 && picks.length === 0 ? '   <- 穿透关掉了却没点选：点击没进 DOM' : '')))
  if (rounds.length) {
    console.log('  每轮识别：')
    rounds.forEach((r, i) => {
      console.log('    第 ' + (i + 1) + ' 轮  三张认出 ' + r.filled + '/3  采样 ' + r.attempts + ' 轮  原因 ' + r.reasons)
    })
    const perfect = rounds.filter((r) => r.filled === 3).length
    console.log('    -> ' + perfect + '/' + rounds.length + ' 轮三张全中')
  } else {
    console.log('  每轮识别：日志里没有 round summary（这一局可能没跑到选强化，或用的旧版本）')
  }
  if (bad.length) {
    console.log('  异常行 ' + bad.length + ' 条（前 5）：')
    bad.slice(0, 5).forEach((b) => console.log('    ' + b))
  }
}
