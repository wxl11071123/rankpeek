//! 16.24 HN1, 3,896,875 clean games (38,968,750 player outcomes).
//! The same displayed score is used on the home chart, cards and scoreboard.
use super::single_game_event;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

// Preserve the original 1st percentile at 3.0. Extend only the bottom tail
// down to the lowest observed raw score. Each knot is a display threshold.
const KNOTS: [(f64, u8); 12] = [
    (-2.743320851498605, 0),
    (-2.400, 30),
    (-2.018, 35),
    (-1.696, 40),
    (-1.324, 45),
    (-0.708, 55),
    (-0.023, 65),
    (0.661, 75),
    (1.275, 85),
    (1.646, 90),
    (1.967, 95),
    (2.347, 100),
];

fn tenths(raw: f64) -> u8 {
    let upper = KNOTS.partition_point(|&(v, _)| v <= raw);
    if upper == 0 {
        return 0;
    }
    if upper == KNOTS.len() {
        return 100;
    }
    let (x, a) = KNOTS[upper - 1];
    let (y, b) = KNOTS[upper];
    a + (((raw - x) / (y - x) * f64::from(b - a) + 1e-9).floor() as u8)
}

/// Snapshot of the single-game inputs, for display only. Fixed point keeps
/// SeaGame comparable and avoids rounding before calculating the difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comparison {
    pub actual_millionths: i32,
    pub mean_millionths: i32,
    pub z_thousandths: i16,
}
fn comparison(e: &super::Event, champion_id: i64, win: bool) -> Option<[Option<Comparison>; 11]> {
    let h = super::model()
        .heroes
        .get(&u16::try_from(champion_id).ok()?)?;
    let means = &h.means[usize::from(win)];
    Some(std::array::from_fn(|i| {
        // See single_game_event: conversion and KP use damage and kill totals.
        let available = match i {
            2 => e.totals[0] > 0.,
            3 => e.totals[2] > 0.,
            4 | 10 => true,
            _ => e.totals[i] > 0.,
        };
        available.then(|| Comparison {
            actual_millionths: (e.values[i] * 1e6).round() as i32,
            mean_millionths: (means[i] * 1e6).round() as i32,
            z_thousandths: (e.z[i] * 1000.).round() as i16,
        })
    }))
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeaPlayer {
    pub champion_id: i64,
    pub win: bool,
    pub team_id: i64,
    pub tenths: u8,
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
    pub comparison: [Option<Comparison>; 11],
    // Hundredths of a percentage point. Missing team totals are not zero shares.
    pub percentages: [Option<u32>; 6],
}
impl SeaPlayer {
    pub fn score(&self) -> f64 {
        f64::from(self.tenths) / 10.
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeaGame {
    pub id: i64,
    pub created: i64,
    pub players: HashMap<String, SeaPlayer>,
}

impl SeaGame {
    pub fn player(&self, id: &str) -> Option<&SeaPlayer> {
        self.players.get(id)
    }
    pub fn from_game(g: &Value) -> Option<Arc<Self>> {
        if g["queueId"] != 2400 {
            return None;
        }
        let rows = g["participants"].as_array().filter(|v| v.len() == 10)?;
        let id = g["gameId"].as_i64().filter(|i| *i > 0)?;
        let mut players = HashMap::with_capacity(10);
        for p in rows {
            let uid = p["puuid"].as_str()?;
            let e = single_game_event(g, uid)?;
            let percent =
                |i: usize| (e.totals[i] > 0.).then(|| (e.values[i] * 10000.).round() as u32);
            let combined = |a: usize, b: usize| {
                let total = e.totals[a] + e.totals[b];
                (total > 0.).then(|| ((e.own[a] + e.own[b]) / total * 10000.).round() as u32)
            };
            let champion_id = p["championId"].as_i64()?;
            let win = p["win"].as_bool()?;
            let player = SeaPlayer {
                champion_id,
                win,
                comparison: comparison(&e, champion_id, win)?,
                team_id: p["teamId"].as_i64()?,
                tenths: tenths(e.value),
                kills: e.own[2] as u32,
                deaths: e.own[4] as u32,
                assists: e.own[3] as u32,
                percentages: [
                    percent(0),
                    (e.totals[0] > 0.).then(|| (e.values[0] / e.values[1] * 10000.).round() as u32),
                    (e.totals[2] > 0.).then(|| (e.values[3] * 10000.).round() as u32),
                    combined(5, 6),
                    percent(7),
                    combined(8, 9),
                ],
            };
            players.insert(uid.to_owned(), player);
        }
        Some(Arc::new(Self {
            id,
            created: g["gameCreation"].as_i64().unwrap_or(0),
            players,
        }))
    }

    // LCU/legacy details may split score fields and identities across three objects.
    pub fn from_detail(raw: &str) -> Option<Arc<Self>> {
        let mut g: Value = serde_json::from_str(raw).ok()?;
        let identities = g
            .get("participantIdentities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for p in g.get_mut("participants")?.as_array_mut()? {
            if let Some(Value::Object(stats)) = p.get_mut("stats").map(Value::take) {
                for (k, v) in stats {
                    p.as_object_mut()?.entry(k).or_insert(v);
                }
            }
            if p["puuid"].as_str().is_none_or(str::is_empty) {
                let pid = p["participantId"].as_i64()?;
                let identity = identities
                    .iter()
                    .find(|i| i["participantId"].as_i64() == Some(pid))?;
                p["puuid"] = identity["player"]["puuid"].clone();
            }
        }
        Self::from_game(&g)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_uses_hero_outcome_and_never_fills_missing_shares() {
        let mut e = super::super::Event {
            own: [0.; 12],
            totals: [1.; 12],
            values: [0.2; 14],
            value: 0.,
            z: [-1.25; 14],
        };
        e.totals[2] = 0.;
        e.totals[9] = 0.;
        for win in [false, true] {
            let sample = comparison(&e, 22, win).unwrap();
            let expected = super::super::model().heroes[&22].means[win as usize][0];
            assert_eq!(
                sample[0].unwrap().mean_millionths,
                (expected * 1e6).round() as i32
            );
            assert_eq!(sample[2].unwrap().actual_millionths, 200000);
            assert_eq!(sample[2].unwrap().z_thousandths, -1250);
            assert!(sample[3].is_none() && sample[9].is_none());
        }
    }
    #[test]
    fn calibration_is_monotone_and_covers_zero_to_ten() {
        for (x, s) in KNOTS {
            assert_eq!(tenths(x), s);
        }
        assert_eq!(tenths(-4.), 0);
        assert_eq!(tenths(4.), 100);
        assert!(tenths(-2.6) > 0 && tenths(-2.6) < 30);
        let seq: Vec<_> = (-3000..=3000).map(|i| tenths(i as f64 / 1000.)).collect();
        assert!(seq.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] <= 1));
    }
}

#[test]
#[ignore = "pipe a local scoreboard JSON to the test executable"]
fn replay_scoreboard_stdin() {
    let raw = std::io::read_to_string(std::io::stdin()).unwrap();
    let game = SeaGame::from_detail(&raw).expect("invalid scoreboard");
    assert_eq!(game.players.len(), 10);
    let mut scores: Vec<_> = game
        .players
        .values()
        .map(|p| (p.champion_id, p.kills, p.deaths, p.assists, p.tenths))
        .collect();
    scores.sort_unstable();
    println!("(champion, K, D, A, RP tenths) {scores:?}");
}
