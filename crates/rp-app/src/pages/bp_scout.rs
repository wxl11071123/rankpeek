use eframe::egui;
use rp_client::{
    bp_strength::{self, Rating},
    sidecar::LcuSidecar,
};
use rp_core::{client::ClientSnapshot, game::GameflowPhase};
use rp_overlay::input::{BpRow, BpTeam};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

type Answer = (String, Option<Rating>);
struct Job {
    generation: u64,
    id: u64,
    rx: mpsc::Receiver<Answer>,
}
#[derive(Default)]
pub(crate) struct Scout {
    account: Option<(u16, u64)>,
    generation: u64,
    cancelled: Arc<AtomicBool>,
    jobs: Vec<Job>,
    done: HashMap<u64, Answer>,
    displayed: [u64; 5],
    pub(crate) team: BpTeam,
}
impl Scout {
    pub(crate) fn lookup(&self, s: &ClientSnapshot, i: u8) -> Option<String> {
        if i >= 5
            || !s.is_haidou()
            || s.phase != GameflowPhase::ChampSelect
            || !s.state.is_connected()
            || self.account != Some((s.port?, s.summoner.as_ref()?.summoner_id))
        {
            return None;
        }
        let id = s
            .champ_select
            .as_ref()?
            .my_team
            .get(i as usize)?
            .summoner_id;
        if id == 0 || self.displayed[i as usize] != id {
            return None;
        }
        let name = &self.done.get(&id)?.0;
        name.contains('#').then(|| name.clone())
    }
    pub(crate) fn sync(&mut self, ctx: &egui::Context, s: &ClientSnapshot, enabled: bool) {
        let active = enabled
            && s.state.is_connected()
            && s.phase == GameflowPhase::ChampSelect
            && s.is_haidou();
        let account = s
            .port
            .filter(|_| active)
            .map(|p| (p, s.summoner.as_ref().map_or(0, |v| v.summoner_id)));
        if self.account != account {
            self.generation += 1;
            self.cancelled.store(true, Ordering::Release);
            self.cancelled = Arc::default();
            self.done.clear();
            self.team = BpTeam::default();
            self.account = account;
        }
        self.jobs.retain(|j| {
            let result = match j.rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(_) => Answer::default(),
            };
            if j.generation == self.generation {
                self.done.insert(j.id, result);
            }
            false
        });
        let Some(lobby) = s.champ_select.as_ref().filter(|_| account.is_some()) else {
            return;
        };
        let mut team = BpTeam::default();
        let mut strengths = Vec::new();
        let mut pending = false;
        let mut seen = std::collections::HashSet::new();
        for (i, p) in lobby.my_team.iter().take(5).enumerate() {
            let id = p.summoner_id;
            self.displayed[i] = id;
            let me = p.cell_id == lobby.local_player_cell_id;
            let mut row = BpRow {
                can_lookup: false,
                name: format!("玩家 {}", i + 1),
                me,
                grade: "未知".into(),
                note: "资料不可用".into(),
            };
            if id != 0 && seen.insert(id) {
                if let Some((name, rating)) = self.done.get(&id) {
                    if !name.is_empty() {
                        row.name = crate::privacy::mask_display(
                            name.split('#').next().unwrap_or_default(),
                            None,
                        );
                        row.can_lookup = name.contains('#');
                    }
                    if let Some(r) = rating {
                        row.grade = r.grade().into();
                        if let Some(v) = r.strength {
                            strengths.push(v);
                        }
                        row.note = if r.strength.is_none() {
                            format!("仅 {} 场", r.games)
                        } else if r.feature.is_empty() {
                            format!("近 {} 场", r.games)
                        } else {
                            r.feature.into()
                        };
                    }
                } else {
                    pending = true;
                    row.grade = "分析中".into();
                    row.note.clear();
                    if self.jobs.len() < 5
                        && !self
                            .jobs
                            .iter()
                            .any(|j| j.generation == self.generation && j.id == id)
                    {
                        let (tx, rx) = mpsc::channel();
                        let wake = ctx.clone();
                        let stop = self.cancelled.clone();
                        let delay = self.jobs.len() as u64 * 70;
                        let port = s.port;
                        let task = move || {
                            std::thread::sleep(Duration::from_millis(delay));
                            let get = || {
                                if stop.load(Ordering::Acquire) {
                                    return None;
                                }
                                let client =
                                    LcuSidecar::connect().filter(|c| Some(c.port()) == port)?;
                                let user = client.summoner_brief(id).ok()?;
                                if stop.load(Ordering::Acquire) {
                                    return None;
                                }
                                let name = if user.game_name.is_empty() || user.tag_line.is_empty()
                                {
                                    user.game_name
                                } else {
                                    format!("{}#{}", user.game_name, user.tag_line)
                                };
                                Some((name, bp_strength::lookup(&client, &user.puuid)))
                            };
                            let _ = tx.send(get().unwrap_or_default());
                            wake.request_repaint();
                        };
                        let _ = std::thread::Builder::new()
                            .name("bp-scout".into())
                            .spawn(task);
                        self.jobs.push(Job {
                            generation: self.generation,
                            id,
                            rx,
                        });
                    }
                }
            }
            team.players.push(row);
        }
        team.summary = summary(&strengths, pending);
        self.team = team;
        if pending {
            ctx.request_repaint_after(Duration::from_millis(350));
        }
    }
}
fn summary(scores: &[f64], pending: bool) -> String {
    if pending {
        return format!("正在分析近期表现 · 已评估 {} 人", scores.len());
    }
    if scores.len() != 5 {
        return "样本不足 · 暂不判断全队风险".into();
    }
    let avg = scores.iter().sum::<f64>() / 5.;
    if avg <= -0.55 {
        "近期整体表现偏弱 · 注意开团时机"
    } else if avg >= 0.55 {
        "近期整体表现较强 · 多配合队友"
    } else if scores.iter().any(|&v| v < -1.1) {
        "个人表现有落差 · 留意高风险队友"
    } else {
        "近期整体表现平稳"
    }
    .into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_never_labels_team() {
        assert!(summary(&[-2.; 4], false).contains("不足"));
        assert!(summary(&[-2.; 5], false).contains("偏弱"));
        assert!(summary(&[0.9; 5], false).contains("较强"));
    }
    #[test]
    fn swaps_keep_results_and_old_jobs_cannot_cross_sessions() {
        let ctx = egui::Context::default();
        let mut s = ClientSnapshot {
            phase: GameflowPhase::ChampSelect,
            queue_id: Some(2400),
            port: Some(99),
            summoner: Some(rp_core::client::SummonerInfo {
                summoner_id: 1,
                ..Default::default()
            }),
            state: rp_core::client::ConnectionState::Connected,
            ..Default::default()
        };
        let mut scout = Scout::default();
        scout.sync(&ctx, &s, true);
        let mut lobby = rp_core::champ_select::ChampSelectSnapshot::default();
        for id in 1..=5 {
            lobby
                .my_team
                .push(rp_core::champ_select::ChampSelectPlayer {
                    cell_id: id as i32 - 1,
                    summoner_id: id,
                    ..Default::default()
                });
            scout.done.insert(
                id,
                (
                    format!("n{id}#123"),
                    Some(Rating {
                        games: 30,

                        strength: Some(1.),
                        ..Default::default()
                    }),
                ),
            );
        }
        s.champ_select = Some(lobby);
        scout.sync(&ctx, &s, true);
        let before = scout.team.clone();
        assert_eq!(before.players.len(), 5);
        assert!(before.players[0].me);
        assert_eq!(scout.lookup(&s, 2).as_deref(), Some("n3#123"));
        assert!(scout.lookup(&s, 5).is_none());
        s.champ_select.as_mut().unwrap().my_team.swap(1, 2);
        assert!(scout.lookup(&s, 2).is_none());
        s.champ_select.as_mut().unwrap().my_team.swap(1, 2);
        s.champ_select.as_mut().unwrap().my_team[0].champion_id = 22;
        scout.sync(&ctx, &s, true);
        assert_eq!(before, scout.team);
        assert!(scout.jobs.is_empty());
        let (tx, rx) = mpsc::channel();
        tx.send(Answer::default()).unwrap();
        scout.jobs.push(Job {
            generation: scout.generation,
            id: 6,
            rx,
        });
        scout.sync(&ctx, &s, false);
        assert!(scout.done.is_empty() && scout.team.players.is_empty());
    }
}
