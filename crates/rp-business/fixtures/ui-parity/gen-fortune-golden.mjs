// 旧前端抽签逻辑 golden 生成器（Node 跑 esbuild 打包后的 homeInsights.mjs）。
// 输出：crates/rp-business/fixtures/ui-parity/fortune_golden.json
// 说明：drawDailyFortune(record, todayKey, random) 的 random 可注入，因此可完全离线复现旧选择逻辑。

import fs from 'node:fs';

const mod = await import('file:///D:/RankPeek-Rust/artifacts/rp-index/homeInsights.mjs');
const { FORTUNE_POOL, drawDailyFortune } = mod;

function recordFrom(ids, startDay = 1) {
  return {
    history: ids.map((id, index) => ({
      date: `2026-04-${String(startDay + index).padStart(2, '0')}`,
      fortuneId: id,
    })),
  };
}

const cases = [];
function run(name, ids, todayKey, rngValues, startDay = 1) {
  const record = recordFrom(ids, startDay);
  let cursor = 0;
  const random = () => {
    const value = rngValues[Math.min(cursor, rngValues.length - 1)] ?? 0;
    cursor += 1;
    return value;
  };
  const result = drawDailyFortune(record, todayKey, random);
  cases.push({
    name,
    history: record.history,
    todayKey,
    rngValues,
    result: {
      fortuneId: result.fortune.id,
      alreadyDrawn: result.alreadyDrawn,
      history: result.record.history,
    },
  });
}

const poolIds = FORTUNE_POOL.map(fortune => fortune.id);
run('empty-random-0', [], '2026-05-06', [0]);
run('empty-random-last', [], '2026-05-06', [0.999999]);
run('empty-random-half', [], '2026-05-06', [0.5]);
run('recent-seven-exclusion-0', poolIds.slice(0, 7), '2026-05-06', [0]);
run('recent-seven-exclusion-half', poolIds.slice(0, 7), '2026-05-06', [0.5]);
function runHistory(name, history, todayKey, rngValues) {
  const record = { history };
  let cursor = 0;
  const random = () => {
    const value = rngValues[Math.min(cursor, rngValues.length - 1)] ?? 0;
    cursor += 1;
    return value;
  };
  const result = drawDailyFortune(record, todayKey, random);
  cases.push({
    name,
    history: record.history,
    todayKey,
    rngValues,
    result: {
      fortuneId: result.fortune.id,
      alreadyDrawn: result.alreadyDrawn,
      history: result.record.history,
    },
  });
}
runHistory('cached-same-day', [{ date: '2026-05-06', fortuneId: 'omen-42' }], '2026-05-06', [0.9]);
runHistory('different-day-redraw', [{ date: '2026-05-06', fortuneId: 'omen-42' }], '2026-05-07', [0]);
run('history-truncate-14', poolIds.slice(0, 14), '2026-05-06', [0.25]);

const golden = {
  source: 'rankpeek-frontend/src/renderer/utils/homeInsights.ts（esbuild 打包为 homeInsights.mjs）',
  generatedAt: new Date().toISOString(),
  pool: FORTUNE_POOL.map(fortune => ({ id: fortune.id, label: fortune.label, tone: fortune.tone, text: fortune.text })),
  cases,
};
const out = 'D:/RankPeek-Rust/crates/rp-business/fixtures/ui-parity/fortune_golden.json';
fs.writeFileSync(out, JSON.stringify(golden));
console.log('cases:', cases.length, 'pool:', golden.pool.length, 'bytes:', fs.statSync(out).size);
for (const item of cases) {
  console.log(item.name, '->', item.result.fortuneId, 'alreadyDrawn:', item.result.alreadyDrawn, 'history:', item.result.history.length);
}