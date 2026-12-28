//! 旧库对局详情只读 API：我的战绩页行内详情 / 双方队伍表。
//!
//! 数据来源（按优先级）：
//! 1. match_details.raw_detail_json —— 旧版从后端缓存的 LCU/SGP 对局详情（含 teams 目标、
//!    timeline、challenges；本机 128 场）；
//! 2. match_records.raw_summary_json —— 对局摘要（含 10 名玩家 participants/stats：装备/符文/
//!    召唤师技能/金币/伤害/补刀/KDA；本机 368 场）。详情缺失时用它兜底，
//!    这样列表里的每一场都能展开出行内详情（source 字段标明来源）。
//!
//! 不伪造数据：缺失字段一律 Option::None。H2 里的 Java 缓存（game_detail_cache）结构与
//! 详情 JSON 相同，但 H2 是 Java 专有格式，Rust 侧不解析；详见 docs/research/store-match-detail.md。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Result, StoreError};

/// 详情数据来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchDetailSource {
    /// match_details.raw_detail_json（完整详情）。
    MatchDetails,
    /// match_records.raw_summary_json（摘要兜底）。
    MatchSummary,
}

impl MatchDetailSource {
    /// 字符串标识。
    pub fn as_str(&self) -> &'static str {
        match self {
            MatchDetailSource::MatchDetails => "match_details",
            MatchDetailSource::MatchSummary => "match_summary",
        }
    }
}

/// 对局详情（新 Rust 版 UI 消费）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchDetail {
    /// 对局 id（旧库 match_id，字符串形式；DDragon/SGP 的 gameId）。
    pub match_id: String,
    /// 数值 gameId（能解析时）。
    pub game_id: Option<i64>,
    /// 大区（来自旧库 region 列）。
    pub region: Option<String>,
    /// 队列 id。
    pub queue_id: Option<i64>,
    /// 队列名（来自 match_records.queue_name）。
    pub queue_name: Option<String>,
    /// 游戏模式（KIWI/CLASSIC/...）。
    pub game_mode: Option<String>,
    /// 游戏类型（MATCHED_GAME/...）。
    pub game_type: Option<String>,
    /// 地图 id。
    pub map_id: Option<i64>,
    /// 开局时间（毫秒时间戳）。
    pub game_creation_ms: Option<i64>,
    /// 对局时长（秒）。
    pub duration_secs: Option<i64>,
    /// 游戏版本（旧库基本为 NULL；LCU 详情没有此字段）。
    pub game_version: Option<String>,
    /// 获胜队伍（100/200；无法判断时 None）。
    pub winning_team: Option<i64>,
    /// 原始排位详情中随对局缓存的时间线，仅在需要绘图时解析。
    #[serde(skip)]
    pub ranked_source: Option<Arc<str>>,
    /// 海斗完整计分字段只在界面缓存初始化时使用。
    #[serde(skip)]
    pub sea_source: Option<Arc<str>>,
    /// 数据来源：完整详情 or 摘要兜底。
    pub source: MatchDetailSource,
    /// 参与者（可能是 10 人 / 1 人 / 2 人，按旧数据实际情况）。
    pub participants: Vec<ParticipantDetail>,
    /// 双方队伍（旧 JSON 没有 teams 数组时按 participants 聚合 + teamObjectives 生成）。
    pub teams: Vec<TeamDetail>,
}

/// 单个参与者（10 名玩家之一）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParticipantDetail {
    /// 参与者序号（1..10）。
    pub participant_id: i64,
    /// 队伍（100/200）。
    pub team_id: i64,
    /// 英雄 id。
    pub champion_id: Option<i64>,
    /// 该场对局结束时的英雄等级。
    pub champion_level: Option<i64>,
    /// 玩家 puuid。
    pub puuid: Option<String>,
    /// 游戏名。
    pub game_name: Option<String>,
    #[serde(default)]
    pub profile_icon_id: Option<u32>,
    /// 标签（tagLine）。
    pub tag_line: Option<String>,
    /// 完整名（gameName#tagLine）。
    pub full_name: Option<String>,
    /// 召唤师等级（旧数据里 participantIdentities 不一定有）。
    pub summoner_level: Option<i64>,
    /// 位置（individualPosition/teamPosition，旧 LCU 数据里可能是 "Invalid"/"NONE"）。
    pub position: Option<String>,
    /// 角色（role，如 SUPPORT/SOLO）。
    pub role: Option<String>,
    /// 分路（lane，如 NONE/MIDDLE）。
    pub lane: Option<String>,
    /// 召唤师技能 1 id。
    pub spell1_id: Option<i64>,
    /// 召唤师技能 2 id。
    pub spell2_id: Option<i64>,
    /// 击杀。
    pub kills: Option<i64>,
    /// 死亡。
    pub deaths: Option<i64>,
    /// 助攻。
    pub assists: Option<i64>,
    /// 是否获胜。
    pub win: Option<bool>,
    /// 金币。
    pub gold_earned: Option<i64>,
    /// 总补刀（小兵 + 野怪）。
    pub cs_total: Option<i64>,
    /// 补小兵数。
    pub cs_minions: Option<i64>,
    /// 补野怪数。
    pub cs_neutral: Option<i64>,
    /// 对英雄伤害。
    pub damage_to_champions: Option<i64>,
    /// 承受伤害。
    pub damage_taken: Option<i64>,
    /// 治疗量。
    pub healing: Option<i64>,
    /// 视野分。
    pub vision_score: Option<i64>,
    /// Signed player gold difference at 15, when provided by the server.
    pub gold_diff15: Option<i64>,
    /// 7 个装备槽（0 表示空槽；任一装备字段缺失则 None）。
    pub items: Option<[i64; 7]>,
    /// 6 个符文（perk0..perk5；字段存在但全 0 视为无符文数据）。
    pub perks: Option<[i64; 6]>,
    /// Per-selection effect counters, when returned by SGP.
    #[serde(default)]
    pub perk_vars: [[i64; 3]; 6],
    /// 主系符文风格。
    pub perk_primary_style: Option<i64>,
    /// 副系符文风格。
    pub perk_sub_style: Option<i64>,
    /// 符文属性碎片（offense/flex/defense）。
    pub stat_perks: Option<StatPerks>,
    /// 已选的海斗强化，按 playerAugment1 至 6 的顺序排列。
    pub augments: Option<Vec<i64>>,
    /// 海斗强化的原始槽位，保留中间的空槽。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub augment_slots: Option<[Option<i64>; 6]>,
    /// 双杀。
    pub double_kills: Option<i64>,
    /// 三杀。
    pub triple_kills: Option<i64>,
    /// 四杀。
    pub quadra_kills: Option<i64>,
    /// 五杀。
    pub penta_kills: Option<i64>,
    /// 最大连杀。
    pub largest_killing_spree: Option<i64>,
    /// 超神次数。
    pub legendary_count: Option<i64>,
    /// 扩展指标（来自旧详情 JSON 的 challenges；摘要通常没有 → None）。
    pub challenges: Option<ParticipantChallenges>,
}

/// 符文属性碎片。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatPerks {
    /// 进攻。
    pub offense: Option<i64>,
    /// 灵活。
    pub flex: Option<i64>,
    /// 防御。
    pub defense: Option<i64>,
}

/// 旧版 participant.stats.challenges 里可稳定取到的扩展指标（详情 JSON 有、摘要通常没有）。
///
/// 只映射旧数据里真实存在的键；不存在的键保持 None，不用 0 伪造。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParticipantChallenges {
    /// 每分钟对英雄伤害（challenges.damagePerMinute）。
    pub damage_per_minute: Option<f64>,
    /// 每分钟金币（challenges.goldPerMinute）。
    pub gold_per_minute: Option<f64>,
    /// 团队伤害占比 0~1（challenges.teamDamagePercentage）。
    pub team_damage_percentage: Option<f64>,
    /// 团队承伤占比 0~1（challenges.damageTakenOnTeamPercentage）。
    pub damage_taken_on_team_percentage: Option<f64>,
    /// 每分钟视野得分（challenges.visionScorePerMinute）。
    pub vision_score_per_minute: Option<f64>,
    /// 真眼/控制守卫放置数（challenges.controlWardsPlaced）。
    pub control_wards_placed: Option<i64>,
    /// 潜行眼放置数（challenges.stealthWardsPlaced）。
    pub stealth_wards_placed: Option<i64>,
    /// 排眼数（challenges.wardTakedowns）。
    pub ward_takedowns: Option<i64>,
    /// 有效治疗与护盾（challenges.effectiveHealAndShielding）。
    pub effective_heal_and_shielding: Option<f64>,
    /// 赏金（challenges.bountyGold）。
    pub bounty_gold: Option<f64>,
}

/// 队伍汇总。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TeamDetail {
    /// 队伍（100/200）。
    pub team_id: i64,
    /// 是否获胜。
    pub win: Option<bool>,
    /// 队伍总击杀（由参与者求和，缺数据时 None）。
    pub kills: Option<i64>,
    /// 队伍总死亡。
    pub deaths: Option<i64>,
    /// 队伍总助攻。
    pub assists: Option<i64>,
    /// 队伍总金币。
    pub gold: Option<i64>,
    /// 队伍对英雄总伤害。
    pub damage_to_champions: Option<i64>,
    /// 队伍目标物（旧详情有 teamObjectives；摘要没有则 None）。
    pub objectives: Option<TeamObjectives>,
    /// 该队参与者 id 列表。
    pub participant_ids: Vec<i64>,
}

/// 队伍目标物。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TeamObjectives {
    /// 推塔数。
    pub turret_kills: Option<i64>,
    /// 破水晶数。
    pub inhibitor_kills: Option<i64>,
    /// 大龙数。
    pub baron_kills: Option<i64>,
    /// 小龙数。
    pub dragon_kills: Option<i64>,
    /// 峡谷先锋数。
    pub herald_kills: Option<i64>,
    /// 虚空巢虫数。
    pub void_grub_kills: Option<i64>,
}

/// 旧库详情盘点（字段完整度，供文档/验收）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchDetailInventory {
    /// 库路径。
    pub path: String,
    /// match_records 行数。
    pub match_records: u64,
    /// match_details 行数。
    pub match_details: u64,
    /// 两者都有的对局数。
    pub detail_ids_in_records: u64,
    /// 只有摘要、没有详情的对局数。
    pub summary_only: u64,
    /// 详情 JSON 解析成功数。
    pub detail_parse_ok: u64,
    /// 详情 JSON 解析失败数。
    pub detail_parse_errors: u64,
    /// 摘要 JSON 解析成功数。
    pub summary_parse_ok: u64,
    /// 摘要 JSON 解析失败数。
    pub summary_parse_errors: u64,
    /// 含装备数据的详情数。
    pub details_with_items: u64,
    /// 含非零符文的详情数。
    pub details_with_runes: u64,
    /// 含 teamObjectives 的详情数。
    pub details_with_objectives: u64,
    /// 队列分布（queueId -> 场数，来自 match_records）。
    pub queue_counts: BTreeMap<String, u64>,
    /// 参与者人数分布（详情+摘要合计）。
    pub participant_count_histogram: BTreeMap<String, u64>,
    /// 样例对局 id（最近 10 场详情 + 5 场只有摘要）。
    pub sample_match_ids: Vec<String>,
}

/// 旧库详情只读句柄。
pub struct MatchDetailStore {
    connection: Connection,
    path: PathBuf,
}

impl MatchDetailStore {
    /// 以只读方式打开旧库（或迁移后的新库，schema 相同）。
    pub fn open_readonly(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err(StoreError::InvalidData(format!(
                "match detail database not found: {}",
                path.display()
            )));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let connection = match Connection::open_with_flags(path, flags) {
            Ok(connection) => connection,
            Err(_) => {
                // 只读连接在 WAL 缺少 -shm 时可能失败；降级为可写连接 + query_only（仍不写数据）。
                let connection = Connection::open(path)?;
                connection.pragma_update(None, "query_only", true)?;
                connection
            }
        };
        let _ = connection.pragma_update(None, "query_only", true);
        Ok(Self {
            connection,
            path: path.to_path_buf(),
        })
    }

    /// 库路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 按 match_id 读取详情：先查 match_details，再回退 match_records 摘要。
    pub fn get_by_match_id(&self, match_id: &str) -> Option<MatchDetail> {
        read_match_detail(&self.connection, match_id)
    }

    /// 按数值 game_id 读取详情（内部转成字符串 match_id）。
    pub fn get_by_game_id(&self, game_id: i64) -> Option<MatchDetail> {
        self.get_by_match_id(&game_id.to_string())
    }

    /// 盘点详情覆盖与字段完整度。
    pub fn inventory(&self) -> Result<MatchDetailInventory> {
        inventory_of(&self.connection, &self.path)
    }
}

/// 用已有连接按 match_id 读取详情（UI 侧可复用现有连接）。
pub fn read_match_detail(connection: &Connection, match_id: &str) -> Option<MatchDetail> {
    // 1) 完整详情。
    let detail: Option<(String, String)> = connection
        .query_row(
            "SELECT region, raw_detail_json FROM match_details WHERE match_id = ?1 LIMIT 1",
            [match_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .ok();
    // 2) 摘要兜底。
    let summary: Option<(String, String, Option<String>, Option<String>)> = connection
        .query_row(
            "SELECT region, raw_summary_json, queue_name, game_version FROM match_records WHERE match_id = ?1 LIMIT 1",
            [match_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .ok();

    let mut merged: Option<MatchDetail> = None;
    if let Some((region, raw)) = detail {
        merged =
            parse_match_detail_json(&raw, Some(region.as_str()), MatchDetailSource::MatchDetails);
    }
    if merged.is_none() {
        if let Some((region, raw, queue_name, game_version)) = summary {
            let mut parsed = parse_match_detail_json(
                &raw,
                Some(region.as_str()),
                MatchDetailSource::MatchSummary,
            );
            if let Some(parsed) = parsed.as_mut() {
                if parsed.queue_name.is_none() {
                    parsed.queue_name = queue_name;
                }
                if parsed.game_version.is_none() {
                    parsed.game_version = game_version;
                }
            }
            merged = parsed;
        }
    }
    // 详情来自 match_details 时，用 match_records 补 queue_name/game_version。
    if let Some(parsed) = merged.as_mut() {
        if parsed.queue_name.is_none() || parsed.game_version.is_none() {
            if let Ok((queue_name, game_version)) = connection.query_row(
                "SELECT queue_name, game_version FROM match_records WHERE match_id = ?1 LIMIT 1",
                [match_id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            ) {
                if parsed.queue_name.is_none() {
                    parsed.queue_name = queue_name;
                }
                if parsed.game_version.is_none() {
                    parsed.game_version = game_version;
                }
            }
        }
    }
    merged
}

/// 解析一段旧版对局 JSON（match_details 或 match_records 的 raw_*_json）。
pub fn parse_match_detail_json(
    raw: &str,
    region: Option<&str>,
    source: MatchDetailSource,
) -> Option<MatchDetail> {
    let root: Value = serde_json::from_str(raw).ok()?;
    let match_id = value_to_string(root.get("gameId"))
        .or_else(|| value_to_string(root.get("game_id")))
        .unwrap_or_default();
    if match_id.is_empty() {
        return None;
    }
    let participants_value = root.get("participants").and_then(Value::as_array)?;
    let identities = root.get("participantIdentities").and_then(Value::as_array);

    // participantId -> player
    let mut identity_by_participant: HashMap<i64, &Value> = HashMap::new();
    if let Some(identities) = identities {
        for identity in identities {
            if let Some(participant_id) = identity
                .get("participantId")
                .or_else(|| identity.get("participant_id"))
                .and_then(Value::as_i64)
            {
                if let Some(player) = identity.get("player") {
                    identity_by_participant.insert(participant_id, player);
                }
            }
        }
    }

    let mut participants = Vec::with_capacity(participants_value.len());
    for participant in participants_value {
        let participant_id = participant
            .get("participantId")
            .or_else(|| participant.get("participant_id"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let team_id = participant
            .get("teamId")
            .or_else(|| participant.get("team_id"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let stats = participant.get("stats");
        let player = identity_by_participant.get(&participant_id).copied();
        let timeline = participant.get("timeline");
        let game_name = player
            .and_then(|player| pick_string(player, &["gameName", "game_name", "displayName"]));
        let tag_line = player.and_then(|player| pick_string(player, &["tagLine", "tag_line"]));
        let full_name = player
            .and_then(|player| pick_string(player, &["fullName", "full_name"]))
            .or_else(|| match (game_name.as_deref(), tag_line.as_deref()) {
                (Some(game_name), Some(tag_line)) if !tag_line.is_empty() => {
                    Some(format!("{game_name}#{tag_line}"))
                }
                _ => None,
            });
        let runes = read_runes(stats, participant);
        let augment_slots = collect_augment_slots(stats, participant);

        let mut detail = ParticipantDetail {
            participant_id,
            team_id,
            champion_id: participant.get("championId").and_then(Value::as_i64),
            champion_level: champion_level(stats, participant),
            puuid: player.and_then(|player| pick_string(player, &["puuid"])),
            game_name,
            profile_icon_id: player
                .and_then(|v| pick_i64(v, &["profileIcon", "profileIconId", "profile_icon_id"]))
                .or_else(|| pick_i64(participant, &["profileIcon", "profileIconId"]))
                .and_then(|n| n.try_into().ok()),
            tag_line,
            full_name,
            summoner_level: player
                .and_then(|player| pick_i64(player, &["summonerLevel", "summoner_level"])),
            cs_total: None,
            position: pick_string(participant, &["individualPosition", "teamPosition"])
                .or_else(|| timeline.and_then(|timeline| pick_string(timeline, &["role"]))),
            role: pick_string(participant, &["role"])
                .or_else(|| timeline.and_then(|timeline| pick_string(timeline, &["role"]))),
            lane: pick_string(participant, &["lane"])
                .or_else(|| timeline.and_then(|timeline| pick_string(timeline, &["lane"]))),
            spell1_id: pick_i64(participant, &["spell1Id"])
                .or_else(|| stat_i64(stats, participant, &["spell1Id"])),
            spell2_id: pick_i64(participant, &["spell2Id"])
                .or_else(|| stat_i64(stats, participant, &["spell2Id"])),
            kills: stat_i64(stats, participant, &["kills"]),
            deaths: stat_i64(stats, participant, &["deaths"]),
            assists: stat_i64(stats, participant, &["assists"]),
            win: stat_bool(stats, participant, &["win"]),
            gold_earned: stat_i64(stats, participant, &["goldEarned"]),
            cs_minions: stat_i64(stats, participant, &["totalMinionsKilled"]),
            cs_neutral: stat_i64(stats, participant, &["neutralMinionsKilled"]),
            damage_to_champions: stat_i64(stats, participant, &["totalDamageDealtToChampions"]),
            damage_taken: stat_i64(stats, participant, &["totalDamageTaken"]),
            healing: stat_i64(stats, participant, &["totalHeal"]),
            vision_score: stat_i64(stats, participant, &["visionScore"]),
            gold_diff15: {
                let keys = &[
                    "earlyGoldDiff",
                    "laneGoldDiff15",
                    "goldDiff15",
                    "goldDiffAt15",
                    "goldDifferenceAt15",
                    "fifteenMinuteGoldDiff",
                ];
                stat_i64(stats, participant, keys).or_else(|| {
                    let challenges = stats
                        .and_then(|v| v.get("challenges"))
                        .or_else(|| participant.get("challenges"))?;
                    stat_i64(None, challenges, keys)
                })
            },
            items: collect_i64_array(
                stats,
                participant,
                &[
                    "item0", "item1", "item2", "item3", "item4", "item5", "item6",
                ],
            ),
            perks: runes.ids,
            perk_primary_style: runes.primary,
            perk_sub_style: runes.secondary,
            stat_perks: runes.shards,
            perk_vars: runes.vars,
            augments: augment_slots.map(|slots| slots.into_iter().flatten().collect()),
            augment_slots,
            double_kills: stat_i64(stats, participant, &["doubleKills"]),
            triple_kills: stat_i64(stats, participant, &["tripleKills"]),
            quadra_kills: stat_i64(stats, participant, &["quadraKills"]),
            penta_kills: stat_i64(stats, participant, &["pentaKills"]),
            largest_killing_spree: stat_i64(stats, participant, &["largestKillingSpree"]),
            legendary_count: stat_i64(stats, participant, &["legendaryCount"]),
            challenges: parse_challenges(stats),
        };
        detail.cs_total = match (detail.cs_minions, detail.cs_neutral) {
            (Some(minions), Some(neutral)) => Some(minions + neutral),
            (Some(minions), None) => Some(minions),
            (None, Some(neutral)) => Some(neutral),
            (None, None) => None,
        };
        participants.push(detail);
    }

    // teamObjectives: [{teamId, turretKills, ...}]
    let objectives_by_team = parse_team_objectives(&root);
    let teams = if let Some(teams_value) = root
        .get("teams")
        .and_then(Value::as_array)
        .filter(|teams| !teams.is_empty())
    {
        parse_teams_from_json(teams_value, &participants)
    } else {
        synthesize_teams(&participants, &objectives_by_team)
    };
    let winning_team = teams
        .iter()
        .find(|team| team.win == Some(true))
        .map(|team| team.team_id)
        .or_else(|| {
            participants
                .iter()
                .find(|participant| participant.win == Some(true))
                .map(|participant| participant.team_id)
        });

    let duration_raw = root.get("gameDuration").and_then(Value::as_i64);
    let duration_secs = duration_raw.map(|value| {
        // LCU v4 是秒；个别数据源会给毫秒，超过 24h 视为毫秒。
        if value > 86_400 {
            value / 1000
        } else {
            value
        }
    });
    let creation_raw = root.get("gameCreation").and_then(Value::as_i64);
    let game_creation_ms = creation_raw.map(|value| {
        if value < 10_000_000_000 {
            value * 1000
        } else {
            value
        }
    });
    let game_id = root
        .get("gameId")
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.parse::<i64>().ok()))
        })
        .or_else(|| match_id.parse::<i64>().ok());
    let queue_id = root.get("queueId").and_then(Value::as_i64);
    let ranked_source = match (&source, queue_id) {
        (MatchDetailSource::MatchDetails, Some(420 | 440)) => {
            let timeline = root
                .get("timeline")
                .filter(|value| value.is_object())
                .unwrap_or(&root);
            let same_game = value_to_string(timeline.get("gameId"))
                .is_none_or(|timeline_id| timeline_id == match_id);
            let has_frames = timeline
                .get("frames")
                .and_then(Value::as_array)
                .is_some_and(|frames| !frames.is_empty());
            (same_game && has_frames).then(|| Arc::from(raw))
        }
        _ => None,
    };

    Some(MatchDetail {
        match_id,
        game_id,
        region: region.map(str::to_string),
        queue_id,
        queue_name: None,
        game_mode: pick_string(&root, &["gameMode"]),
        game_type: pick_string(&root, &["gameType"]),
        map_id: root.get("mapId").and_then(Value::as_i64),
        game_creation_ms,
        duration_secs,
        game_version: pick_string(&root, &["gameVersion"]),
        winning_team,
        ranked_source,
        sea_source: (queue_id == Some(2400) && participants.len() == 10).then(|| Arc::from(raw)),
        source,
        participants,
        teams,
    })
}

fn parse_team_objectives(root: &Value) -> HashMap<i64, TeamObjectives> {
    let mut map = HashMap::new();
    let Some(objectives) = root.get("teamObjectives").and_then(Value::as_array) else {
        return map;
    };
    for objective in objectives {
        let Some(team_id) = objective.get("teamId").and_then(Value::as_i64) else {
            continue;
        };
        map.insert(
            team_id,
            TeamObjectives {
                turret_kills: pick_i64(objective, &["turretKills"]),
                inhibitor_kills: pick_i64(objective, &["inhibitorKills"]),
                baron_kills: pick_i64(objective, &["baronKills"]),
                dragon_kills: pick_i64(objective, &["dragonKills"]),
                herald_kills: pick_i64(objective, &["heraldKills"]),
                void_grub_kills: pick_i64(objective, &["voidGrubKills"]),
            },
        );
    }
    map
}

fn parse_teams_from_json(
    teams_value: &[Value],
    participants: &[ParticipantDetail],
) -> Vec<TeamDetail> {
    let mut teams = Vec::new();
    for team in teams_value {
        let Some(team_id) = pick_i64(team, &["teamId"]) else {
            continue;
        };
        let objectives = team.get("objectives").map(|objectives| TeamObjectives {
            turret_kills: nested_objective(objectives, &["turret", "turrets"], &["kills"]),
            inhibitor_kills: nested_objective(objectives, &["inhibitor", "inhibitors"], &["kills"]),
            baron_kills: nested_objective(objectives, &["baron", "barons"], &["kills"]),
            dragon_kills: nested_objective(objectives, &["dragon", "dragons"], &["kills"]),
            herald_kills: nested_objective(objectives, &["herald", "heralds"], &["kills"]),
            void_grub_kills: nested_objective(objectives, &["voidGrub", "voidGrubs"], &["kills"]),
        });
        let mut detail = TeamDetail {
            team_id,
            win: team
                .get("win")
                .and_then(|result| match result.as_str() {
                    Some("Win") => Some(true),
                    Some("Fail") => Some(false),
                    _ => result.as_bool(),
                })
                .or_else(|| team_wins(participants, team_id)),
            objectives,
            participant_ids: participants
                .iter()
                .filter(|participant| participant.team_id == team_id)
                .map(|participant| participant.participant_id)
                .collect(),
            ..TeamDetail::default()
        };
        fill_team_totals(&mut detail, participants);
        teams.push(detail);
    }
    teams
}

fn synthesize_teams(
    participants: &[ParticipantDetail],
    objectives_by_team: &HashMap<i64, TeamObjectives>,
) -> Vec<TeamDetail> {
    let mut team_ids: Vec<i64> = participants
        .iter()
        .map(|participant| participant.team_id)
        .collect();
    team_ids.sort_unstable();
    team_ids.dedup();
    team_ids
        .into_iter()
        .map(|team_id| {
            let mut team = TeamDetail {
                team_id,
                win: team_wins(participants, team_id),
                objectives: objectives_by_team.get(&team_id).copied(),
                participant_ids: participants
                    .iter()
                    .filter(|participant| participant.team_id == team_id)
                    .map(|participant| participant.participant_id)
                    .collect(),
                ..TeamDetail::default()
            };
            fill_team_totals(&mut team, participants);
            team
        })
        .collect()
}

fn team_wins(participants: &[ParticipantDetail], team_id: i64) -> Option<bool> {
    let wins: Vec<Option<bool>> = participants
        .iter()
        .filter(|participant| participant.team_id == team_id)
        .map(|participant| participant.win)
        .collect();
    if wins.is_empty() {
        return None;
    }
    if wins.iter().all(|win| *win == Some(true)) {
        Some(true)
    } else if wins.iter().all(|win| *win == Some(false)) {
        Some(false)
    } else {
        wins.iter().find_map(|win| *win)
    }
}

fn fill_team_totals(team: &mut TeamDetail, participants: &[ParticipantDetail]) {
    let members: Vec<&ParticipantDetail> = participants
        .iter()
        .filter(|participant| participant.team_id == team.team_id)
        .collect();
    team.kills = sum_optional(members.iter().map(|member| member.kills));
    team.deaths = sum_optional(members.iter().map(|member| member.deaths));
    team.assists = sum_optional(members.iter().map(|member| member.assists));
    team.gold = sum_optional(members.iter().map(|member| member.gold_earned));
    team.damage_to_champions =
        sum_optional(members.iter().map(|member| member.damage_to_champions));
}

fn sum_optional(values: impl Iterator<Item = Option<i64>>) -> Option<i64> {
    let mut total = 0i64;
    let mut any = false;
    for value in values.flatten() {
        total += value;
        any = true;
    }
    if any {
        Some(total)
    } else {
        None
    }
}

fn nested_objective(objectives: &Value, names: &[&str], inner: &[&str]) -> Option<i64> {
    for name in names {
        if let Some(value) = objectives.get(*name) {
            if let Some(number) = value.as_i64() {
                return Some(number);
            }
            if let Some(object) = value.as_object() {
                for key in inner {
                    if let Some(number) = object.get(*key).and_then(Value::as_i64) {
                        return Some(number);
                    }
                }
            }
        }
    }
    None
}

fn parse_challenges(stats: Option<&Value>) -> Option<ParticipantChallenges> {
    let challenges = stats?.get("challenges")?.as_object()?;
    if challenges.is_empty() {
        return None;
    }
    let number = |key: &str| challenges.get(key).and_then(Value::as_f64);
    let integer = |key: &str| {
        challenges.get(key).and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_f64().map(|raw| raw as i64))
        })
    };
    Some(ParticipantChallenges {
        damage_per_minute: number("damagePerMinute"),
        gold_per_minute: number("goldPerMinute"),
        team_damage_percentage: number("teamDamagePercentage"),
        damage_taken_on_team_percentage: number("damageTakenOnTeamPercentage"),
        vision_score_per_minute: number("visionScorePerMinute"),
        control_wards_placed: integer("controlWardsPlaced"),
        stealth_wards_placed: integer("stealthWardsPlaced"),
        ward_takedowns: integer("wardTakedowns"),
        effective_heal_and_shielding: number("effectiveHealAndShielding"),
        bounty_gold: number("bountyGold"),
    })
}

fn stat_value<'a>(
    stats: Option<&'a Value>,
    participant: &'a Value,
    key: &str,
) -> Option<&'a Value> {
    stats
        .and_then(|stats| stats.get(key))
        .or_else(|| participant.get(key))
}

fn stat_i64(stats: Option<&Value>, participant: &Value, keys: &[&str]) -> Option<i64> {
    for key in keys {
        if let Some(value) = stat_value(stats, participant, key).and_then(Value::as_i64) {
            return Some(value);
        }
    }
    None
}

fn champion_level(stats: Option<&Value>, participant: &Value) -> Option<i64> {
    let extra = stats.and_then(|stats| stats.get("extraFields"));
    ["champLevel", "championLevel", "level"]
        .into_iter()
        .find_map(|key| {
            [stats, Some(participant), extra]
                .into_iter()
                .flatten()
                .filter_map(|record| record.get(key))
                .find(|value| !value.is_null())
                .and_then(|value| {
                    value
                        .as_i64()
                        .or_else(|| value.as_str()?.trim().parse().ok())
                })
        })
        .filter(|level| *level > 0)
}

fn stat_bool(stats: Option<&Value>, participant: &Value, keys: &[&str]) -> Option<bool> {
    for key in keys {
        if let Some(value) = stat_value(stats, participant, key).and_then(Value::as_bool) {
            return Some(value);
        }
    }
    None
}

// SGP uses perks.styles[].selections, LCU also returns flat perk0..5 or
// perks.perkIds. A zero placeholder must never shadow a valid selection.
#[derive(Default)]
struct Runes {
    ids: Option<[i64; 6]>,
    vars: [[i64; 3]; 6],
    primary: Option<i64>,
    secondary: Option<i64>,
    shards: Option<StatPerks>,
}
fn read_runes(stats: Option<&Value>, participant: &Value) -> Runes {
    fn positive(value: &Value) -> Option<i64> {
        value
            .as_i64()
            .or_else(|| value.as_str()?.parse().ok())
            .filter(|n| *n > 0)
    }
    let records = [
        stats,
        Some(participant),
        stats.and_then(|s| s.get("extraFields")),
        participant.get("extraFields"),
    ];
    let sources = || records.into_iter().flatten();
    let nested = || sources().filter_map(|v| v.get("perks"));
    let field = |v: &Value, keys: &[&str]| keys.iter().find_map(|k| v.get(*k).and_then(positive));
    let mut vars = [[0; 3]; 6];
    let mut ids = [0; 6];
    let mut present = false;
    for (i, key) in ["perk0", "perk1", "perk2", "perk3", "perk4", "perk5"]
        .iter()
        .enumerate()
    {
        let (tree, slot) = if i < 4 { (0, i) } else { (1, i - 4) };
        let picked = nested().find_map(|r| {
            r.get("styles")?
                .get(tree)?
                .get("selections")?
                .get(slot)?
                .get("perk")
                .and_then(positive)
        });
        let id = picked
            .or_else(|| sources().find_map(|r| r.get(*key).and_then(positive)))
            .or_else(|| nested().find_map(|r| r.get("perkIds")?.get(i).and_then(positive)));
        present |= id.is_some() || sources().any(|r| r.get(*key).is_some());
        ids[i] = id.unwrap_or_default();
        if let Some(id) = id {
            if let Some(v) = nested()
                .filter_map(|r| r.get("styles")?.get(tree)?.get("selections")?.get(slot))
                .find(|v| v.get("perk").and_then(positive) == Some(id))
            {
                vars[i] = ["var1", "var2", "var3"]
                    .map(|k| v.get(k).and_then(positive).unwrap_or_default());
            }
        }
    }
    let style = |i: usize, keys: &[&str]| {
        nested()
            .find_map(|r| r.get("styles")?.get(i)?.get("style").and_then(positive))
            .or_else(|| sources().find_map(|r| field(r, keys)))
            .or_else(|| nested().find_map(|r| field(r, keys)))
    };
    let shard = |key: &str| nested().find_map(|r| r.get("statPerks")?.get(key).and_then(positive));
    let stats = StatPerks {
        offense: shard("offense"),
        flex: shard("flex"),
        defense: shard("defense"),
    };
    Runes {
        ids: present.then_some(ids),
        vars,
        primary: style(
            0,
            &[
                "perkPrimaryStyle",
                "perkStyle",
                "primaryStyle",
                "primaryStyleId",
            ],
        ),
        secondary: style(
            1,
            &[
                "perkSubStyle",
                "subStyle",
                "secondaryStyle",
                "secondaryStyleId",
            ],
        ),
        shards: (stats.offense.is_some() || stats.flex.is_some() || stats.defense.is_some())
            .then_some(stats),
    }
}

fn collect_i64_array<const N: usize>(
    stats: Option<&Value>,
    participant: &Value,
    keys: &[&str; N],
) -> Option<[i64; N]> {
    let mut present = false;
    let mut output = [0i64; N];
    for (index, key) in keys.iter().enumerate() {
        if let Some(value) = stat_value(stats, participant, key) {
            present = true;
            output[index] = value.as_i64().unwrap_or(0);
        }
    }
    if present {
        Some(output)
    } else {
        None
    }
}

fn collect_augment_slots(stats: Option<&Value>, participant: &Value) -> Option<[Option<i64>; 6]> {
    let keys = [
        "playerAugment1",
        "playerAugment2",
        "playerAugment3",
        "playerAugment4",
        "playerAugment5",
        "playerAugment6",
    ];
    let extra = stats.and_then(|stats| stats.get("extraFields"));
    let mut present = false;
    let slots = keys.map(|key| {
        let value = [stats, Some(participant), extra]
            .into_iter()
            .flatten()
            .filter_map(|record| record.get(key))
            .find(|value| !value.is_null())?;
        present = true;
        value
            .as_i64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .filter(|id| *id > 0)
    });
    present.then_some(slots)
}

fn pick_i64(value: &Value, keys: &[&str]) -> Option<i64> {
    for key in keys {
        if let Some(number) = value.get(*key).and_then(Value::as_i64) {
            return Some(number);
        }
    }
    None
}

fn pick_string(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn value_to_string(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(number) = value.as_i64() {
        return Some(number.to_string());
    }
    if let Some(text) = value.as_str() {
        if !text.is_empty() {
            return Some(text.to_string());
        }
    }
    None
}

fn inventory_of(connection: &Connection, path: &Path) -> Result<MatchDetailInventory> {
    let mut inventory = MatchDetailInventory {
        path: path.display().to_string(),
        match_records: 0,
        match_details: 0,
        detail_ids_in_records: 0,
        summary_only: 0,
        detail_parse_ok: 0,
        detail_parse_errors: 0,
        summary_parse_ok: 0,
        summary_parse_errors: 0,
        details_with_items: 0,
        details_with_runes: 0,
        details_with_objectives: 0,
        queue_counts: BTreeMap::new(),
        participant_count_histogram: BTreeMap::new(),
        sample_match_ids: Vec::new(),
    };

    let mut summary_ids = Vec::new();
    {
        let mut statement = connection.prepare(
            "SELECT match_id, queue_id, raw_summary_json FROM match_records ORDER BY id DESC",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let match_id: String = row.get(0)?;
            let queue_id: Option<i64> = row.get(1)?;
            let raw: String = row.get(2)?;
            inventory.match_records += 1;
            *inventory
                .queue_counts
                .entry(
                    queue_id
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| "unknown".to_string()),
                )
                .or_insert(0) += 1;
            match parse_match_detail_json(&raw, None, MatchDetailSource::MatchSummary) {
                Some(detail) => {
                    inventory.summary_parse_ok += 1;
                    let count = detail.participants.len();
                    *inventory
                        .participant_count_histogram
                        .entry(count.to_string())
                        .or_insert(0) += 1;
                }
                None => inventory.summary_parse_errors += 1,
            }
            summary_ids.push(match_id);
        }
    }

    let mut detail_ids = Vec::new();
    {
        let mut statement = connection
            .prepare("SELECT match_id, raw_detail_json FROM match_details ORDER BY id DESC")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let match_id: String = row.get(0)?;
            let raw: String = row.get(1)?;
            inventory.match_details += 1;
            detail_ids.push(match_id);
            match parse_match_detail_json(&raw, None, MatchDetailSource::MatchDetails) {
                Some(detail) => {
                    inventory.detail_parse_ok += 1;
                    if detail
                        .participants
                        .iter()
                        .any(|participant| participant.items.is_some())
                    {
                        inventory.details_with_items += 1;
                    }
                    if detail.participants.iter().any(|participant| {
                        participant
                            .perks
                            .map(|perks| perks.iter().any(|perk| *perk > 0))
                            .unwrap_or(false)
                    }) {
                        inventory.details_with_runes += 1;
                    }
                    if detail.teams.iter().any(|team| team.objectives.is_some()) {
                        inventory.details_with_objectives += 1;
                    }
                }
                None => inventory.detail_parse_errors += 1,
            }
        }
    }
    let summary_set: std::collections::HashSet<&String> = summary_ids.iter().collect();
    inventory.detail_ids_in_records = detail_ids
        .iter()
        .filter(|match_id| summary_set.contains(match_id))
        .count() as u64;
    inventory.summary_only = inventory
        .match_records
        .saturating_sub(inventory.detail_ids_in_records);

    inventory
        .sample_match_ids
        .extend(detail_ids.iter().take(10).cloned());
    for match_id in summary_ids.iter() {
        if inventory.sample_match_ids.len() >= 15 {
            break;
        }
        if !detail_ids.contains(match_id) {
            inventory.sample_match_ids.push(match_id.clone());
        }
    }
    Ok(inventory)
}

#[cfg(test)]
mod rune_tests {
    use super::*;
    #[test]
    fn sgp_runes_survive_empty_legacy_fields_and_partial_primary() {
        let p = serde_json::json!({"stats":{"perk0":0,"perkSubStyle":0,"perks":{}},
          "perks":{"styles":[{"style":8200,"selections":[{"perk":8214},{"perk":8226}]},
                          {"style":8300,"selections":[{"perk":8304},{"perk":8345}]}],
                    "statPerks":{"offense":5008,"flex":5008,"defense":5011}}});
        let r = read_runes(p.get("stats"), &p);
        assert_eq!(r.ids, Some([8214, 8226, 0, 0, 8304, 8345]));
        assert_eq!((r.primary, r.secondary), (Some(8200), Some(8300)));
        assert_eq!(r.shards.unwrap().defense, Some(5011));
    }
    #[test]
    fn extra_fields_and_flat_lcu_runes() {
        let p = serde_json::json!({"stats":{"perk0":8005,"extraFields":{"perks":{"perkIds":[0,8009,9104,8014,8139,8135],"perkStyle":8000,"perkSubStyle":8100}}}});
        let r = read_runes(p.get("stats"), &p);
        assert_eq!(r.ids, Some([8005, 8009, 9104, 8014, 8139, 8135]));
        assert_eq!((r.primary, r.secondary), (Some(8000), Some(8100)));
    }
}
