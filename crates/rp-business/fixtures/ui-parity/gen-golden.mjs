// 旧版 RP 指数 golden 生成器（Node，跑旧前端打包 chunk）。
// 输入：artifacts/rp-index/raw/{matches-200.json, detail-<gameId>.json, timeline-<gameId>.json}
// 输出：golden-full.json（完整输入下的旧 JS 结果）+ inputs-pruned.json（裁剪后输入）
//       + golden-pruned.json（裁剪输入下的旧 JS 结果；用于验证裁剪等价与 Rust 对拍）

import fs from 'node:fs';
import path from 'node:path';

const rawDir = 'D:/RankPeek-Rust/artifacts/rp-index/raw';
const outDir = 'D:/RankPeek-Rust/artifacts/rp-index';
const chunk = await import('file:///D:/RankPeek-Rust/artifacts/rp-index/matchRpIndex.mjs');
const createMatchRpIndexModel = chunk.c;

const matches = JSON.parse(fs.readFileSync(path.join(rawDir, 'matches-200.json'), 'utf8')).data;
console.log('matches:', matches.length);

const rankedGames = [...new Set(matches.filter(m => m.queueId === 420 || m.queueId === 440).map(m => m.gameId))];
console.log('ranked games:', rankedGames);

const ranked = new Map();
for (const gameId of rankedGames) {
  const detail = JSON.parse(fs.readFileSync(path.join(rawDir, `detail-${gameId}.json`), 'utf8')).data;
  const timeline = JSON.parse(fs.readFileSync(path.join(rawDir, `timeline-${gameId}.json`), 'utf8')).data.timeline;
  ranked.set(String(gameId), { detail, timeline });
}

function selfParticipantIdFromDetail(detail) {
  const identities = detail.participantIdentities ?? [];
  // 旧前端按当前账号 puuid 找自己；这里由调用方传入 match 的 identity
  return identities;
}

function findSelfParticipantId(match, detail) {
  const puuid = match.participantIdentities?.find(i => i.player?.puuid)?.player?.puuid ?? null;
  if (!puuid) return null;
  const detailIdentity = (detail.participantIdentities ?? []).find(i => i.player?.puuid === puuid);
  if (detailIdentity?.participantId) return detailIdentity.participantId;
  const summaryIdentity = (match.participantIdentities ?? []).find(i => i.player?.puuid === puuid);
  return summaryIdentity?.participantId ?? null;
}

function minimalDetailFromSummary(match) {
  return {
    gameId: match.gameId,
    queueId: match.queueId,
    gameDuration: match.gameDuration,
    participants: (match.participants ?? []).map(p => ({
      participantId: p.participantId,
      teamId: p.teamId,
      championId: p.championId,
      teamPosition: p.individualPosition ?? null,
      individualPosition: p.individualPosition ?? null,
      timeline: { lane: p.lane ?? null, role: p.role ?? null },
      stats: { win: p.stats?.win ?? null }
    }))
  };
}

function runModel(entry) {
  try {
    return createMatchRpIndexModel(entry.timeline ?? null, entry.detail ?? null, entry.trendLabelParticipantId
      ? { trendLabelParticipantId: entry.trendLabelParticipantId }
      : undefined);
  } catch (error) {
    return { status: 'threw', reason: String(error && error.message || error) };
  }
}

const fullInputs = [];
for (const match of matches) {
  const game = ranked.get(String(match.gameId));
  const selfId = game ? findSelfParticipantId(match, game.detail) : null;
  fullInputs.push({
    gameId: match.gameId,
    queueId: match.queueId,
    detail: game ? game.detail : minimalDetailFromSummary(match),
    timeline: game ? game.timeline : null,
    trendLabelParticipantId: selfId,
  });
}

const goldenFull = {
  source: 'rankpeek-frontend/dist/renderer/assets/matchRpIndex-B9tsDtam.js',
  generatedAt: new Date().toISOString(),
  trendLabels: (() => {
    const source = fs.readFileSync('D:/rankpeek rebuild/rankpeek-frontend/src/renderer/services/matchRpIndex.ts', 'utf8');
    const match = source.match(/export const RP_TREND_LABELS = \[([\s\S]*?)\] as const/);
    return match ? match[1].split(',').map(item => item.trim().replace(/^'/, '').replace(/'$/, '')).filter(Boolean) : [];
  })(),
  trendLabelsByGame: Object.fromEntries(fullInputs.filter(input => input.detail.queueId === 420 || input.detail.queueId === 440).map(input => {
    const labels = {};
    for (const participant of input.detail.participants) {
      const model = createMatchRpIndexModel(input.timeline, input.detail, { trendLabelParticipantId: participant.participantId });
      if (model.status === 'ready') {
        const player = model.players.find(candidate => candidate.participantId === participant.participantId);
        if (player && player.trendLabel) labels[String(participant.participantId)] = player.trendLabel;
      }
    }
    return [String(input.gameId), labels];
  })),
  matches: fullInputs.map(input => {
    const model = runModel(input);
    const base = { gameId: input.gameId, queueId: input.queueId, status: model.status };
    if (model.status === 'ready') {
      return { ...base, maxMinute: model.maxMinute, players: model.players };
    }
    return { ...base, reason: model.reason };
  }),
};
fs.writeFileSync(path.join(outDir, 'golden-full.json'), JSON.stringify(goldenFull));

// ---- 裁剪输入（只保留 RP 索引算法读取的字段） ----
const KEEP_FRAME_FIELDS = ['participantId', 'currentGold', 'totalGold', 'level', 'minionsKilled', 'jungleMinionsKilled'];
const KEEP_EVENT_FIELDS = ['eventType', 'timestamp', 'killerId', 'victimId', 'assistingParticipantIds', 'participantId', 'monsterType', 'teamId'];
const KEEP_STATS = ['win', 'kills', 'deaths', 'assists', 'goldEarned', 'totalMinionsKilled', 'neutralMinionsKilled', 'totalDamageDealtToChampions', 'totalDamageTaken', 'visionScore'];

function pick(obj, keys) {
  const out = {};
  for (const key of keys) {
    if (obj && obj[key] !== undefined) out[key] = obj[key];
  }
  return out;
}

function pruneTimeline(timeline) {
  if (!timeline) return null;
  const events = (timeline.events ?? []).map(ev => {
    const kept = pick(ev, KEEP_EVENT_FIELDS);
    // rawEventJson 只保留给需要 monsterSubType 的精英野怪事件
    if (ev.eventType === 'ELITE_MONSTER_KILL' && typeof ev.rawEventJson === 'string') {
      kept.rawEventJson = ev.rawEventJson;
    }
    return kept;
  });
  const frames = (timeline.frames ?? []).map(frame => {
    const participantFrames = {};
    for (const [key, value] of Object.entries(frame.participantFrames ?? {})) {
      participantFrames[key] = pick(value, KEEP_FRAME_FIELDS);
    }
    return { timestamp: frame.timestamp, participantFrames };
  });
  return { events, frames };
}

function pruneDetail(detail) {
  if (!detail) return null;
  return {
    gameId: detail.gameId,
    queueId: detail.queueId,
    gameDuration: detail.gameDuration,
    participants: (detail.participants ?? []).map(p => ({
      participantId: p.participantId,
      teamId: p.teamId,
      championId: p.championId,
      teamPosition: p.teamPosition ?? null,
      individualPosition: p.individualPosition ?? null,
      timeline: pick(p.timeline ?? {}, ['lane', 'role', 'teamPosition', 'rawLane', 'rawRole']),
      stats: pick(p.stats ?? {}, KEEP_STATS),
    })),
  };
}

const prunedInputs = fullInputs.map(input => ({
  gameId: input.gameId,
  queueId: input.queueId,
  detail: pruneDetail(input.detail),
  timeline: pruneTimeline(input.timeline),
  trendLabelParticipantId: input.trendLabelParticipantId,
}));

const goldenPruned = {
  source: goldenFull.source,
  generatedAt: goldenFull.generatedAt,
  trendLabels: goldenFull.trendLabels,
  trendLabelsByGame: goldenFull.trendLabelsByGame,
  matches: prunedInputs.map(input => {
    const model = runModel(input);
    const base = { gameId: input.gameId, queueId: input.queueId, status: model.status };
    if (model.status === 'ready') {
      return { ...base, maxMinute: model.maxMinute, players: model.players };
    }
    return { ...base, reason: model.reason };
  }),
};

// 校验裁剪等价
const fullByGame = new Map(goldenFull.matches.map(m => [String(m.gameId), JSON.stringify(m)]));
let diff = 0;
for (const match of goldenPruned.matches) {
  if (fullByGame.get(String(match.gameId)) !== JSON.stringify(match)) {
    diff += 1;
    if (diff <= 3) console.log('PRUNE DIFF', match.gameId, JSON.stringify(match).slice(0, 200));
  }
}
console.log('prune diffs:', diff);

fs.writeFileSync(path.join(outDir, 'inputs-pruned.json'), JSON.stringify(prunedInputs));
fs.writeFileSync(path.join(outDir, 'golden-pruned.json'), JSON.stringify(goldenPruned));

const ready = goldenFull.matches.filter(m => m.status === 'ready');
const unavailable = goldenFull.matches.filter(m => m.status !== 'ready');
console.log('golden ready:', ready.length, 'unavailable:', unavailable.length);
console.log('reasons:', JSON.stringify(unavailable.reduce((acc, m) => { acc[m.reason] = (acc[m.reason] ?? 0) + 1; return acc; }, {})));
for (const m of ready) {
  const scores = m.players.map(p => p.finalScore);
  console.log('ready game', m.gameId, 'queue', m.queueId, 'maxMinute', m.maxMinute, 'players', m.players.length, 'scores', scores.join(','), 'labels', m.players.map(p => p.trendLabel ?? '-').join('|'));
}
console.log('sizes: inputs-pruned', fs.statSync(path.join(outDir, 'inputs-pruned.json')).size, 'golden-pruned', fs.statSync(path.join(outDir, 'golden-pruned.json')).size);