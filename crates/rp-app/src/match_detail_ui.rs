//! Read-through cache shared by the two match detail views.

use std::collections::HashMap;
use std::path::Path;

use rp_store::match_cache::MatchCache;
use rp_store::{MatchDetail, MatchDetailSource, MatchDetailStore};

use crate::match_history_data::{self, DetailKey};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum DetailFetchState {
    #[default]
    Idle,
    Loading,
    Failed,
}

type Scores = HashMap<String, HashMap<String, std::sync::Arc<rp_client::bp_strength::SeaGame>>>;

fn cache_score(scores: &mut Scores, puuid: &str, id: &str, detail: &mut MatchDetail) {
    if let Some(game) = detail
        .sea_source
        .take()
        .as_deref()
        .and_then(rp_client::bp_strength::SeaGame::from_detail)
        .filter(|g| Some(g.id) == id.parse().ok() && g.player(puuid).is_some())
    {
        scores
            .entry(puuid.into())
            .or_default()
            .insert(id.into(), game);
    }
}

/// 对局详情缓存（App 持有）。
#[derive(Default)]
pub struct MatchDetailUi {
    scores: Scores,
    legacy: Option<MatchDetailStore>,
    live: Option<MatchCache>,
    cache: HashMap<String, HashMap<String, Option<MatchDetail>>>,
    requests: HashMap<DetailKey, DetailFetchState>,
}

impl MatchDetailUi {
    pub(crate) fn cached(&self, puuid: &str, id: i64) -> Option<&MatchDetail> {
        self.cache.get(puuid)?.get(&id.to_string())?.as_ref()
    }
    pub fn new() -> Self {
        Self::default()
    }

    /// Release the previous snapshot's file handle before the loader replaces it.
    pub fn release_legacy(&mut self) {
        self.legacy = None;
    }

    pub fn set_db(&mut self, legacy_path: Option<&Path>) {
        self.legacy = legacy_path.and_then(|path| MatchDetailStore::open_readonly(path).ok());
        self.live = MatchCache::open_readonly(&match_history_data::cache_path()).ok();
        self.cache.clear();
        self.scores.clear();
    }

    pub(crate) fn fetch_state(&self, key: &DetailKey) -> DetailFetchState {
        self.requests.get(key).copied().unwrap_or_default()
    }

    pub fn begin_request(&mut self, key: &DetailKey) -> bool {
        if self.get(&key.puuid, &key.match_id).is_some_and(is_full) {
            return false;
        }
        if self.fetch_state(key) == DetailFetchState::Loading {
            return false;
        }
        self.requests.insert(key.clone(), DetailFetchState::Loading);
        true
    }

    pub fn finish_request(&mut self, key: DetailKey, detail: Option<MatchDetail>) {
        if let Some(mut detail) = detail {
            cache_score(&mut self.scores, &key.puuid, &key.match_id, &mut detail);
            self.requests.remove(&key);
            self.live = MatchCache::open_readonly(&match_history_data::cache_path()).ok();
            self.cache
                .entry(key.puuid)
                .or_default()
                .insert(key.match_id, Some(detail));
        } else if self.fetch_state(&key) == DetailFetchState::Loading {
            self.requests.insert(key, DetailFetchState::Failed);
        }
    }

    pub(crate) fn sea_game(
        &mut self,
        puuid: &str,
        id: &str,
    ) -> Option<std::sync::Arc<rp_client::bp_strength::SeaGame>> {
        self.get(puuid, id)?;
        self.scores.get(puuid)?.get(id).cloned()
    }

    pub fn get(&mut self, puuid: &str, match_id: &str) -> Option<&MatchDetail> {
        if !self.cache.contains_key(puuid) {
            self.cache.insert(puuid.to_owned(), HashMap::new());
        }
        let rows = self.cache.get_mut(puuid)?;
        if !rows.contains_key(match_id) {
            let legacy = self
                .legacy
                .as_ref()
                .and_then(|store| store.get_by_match_id(match_id))
                .filter(|detail| {
                    detail
                        .participants
                        .iter()
                        .any(|player| player.puuid.as_deref() == Some(puuid))
                        || detail
                            .participants
                            .iter()
                            .all(|player| player.puuid.is_none())
                });
            let live = if legacy.as_ref().is_some_and(|detail| {
                is_full(detail)
                    && (!matches!(detail.queue_id, Some(420 | 440))
                        || detail.ranked_source.is_some())
            }) {
                None
            } else {
                self.live
                    .as_ref()
                    .and_then(|cache| cache.detail(puuid, match_id).ok().flatten())
                    .map(|mut d| {
                        // A complete batch row needs no per-game detail request.
                        if d.match_id == match_id && crate::data::complete_scoreboard(&d, puuid) {
                            d.source = MatchDetailSource::MatchDetails;
                        }
                        d
                    })
            };
            let mut detail = match (legacy, live) {
                (Some(mut legacy), live) if is_full(&legacy) => {
                    if legacy.ranked_source.is_none() {
                        legacy.ranked_source = live.and_then(|live| live.ranked_source);
                    }
                    Some(legacy)
                }
                (_, Some(live)) if is_full(&live) => Some(live),
                (legacy, live) => legacy.or(live),
            };
            if let Some(d) = detail.as_mut() {
                cache_score(&mut self.scores, puuid, match_id, d);
            }
            rows.insert(match_id.to_owned(), detail);
        }
        rows.get(match_id).and_then(Option::as_ref)
    }
}

fn is_full(detail: &MatchDetail) -> bool {
    detail.source == MatchDetailSource::MatchDetails
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_reported_request_failure_sets_the_failure_state() {
        let key = DetailKey {
            puuid: "player".to_owned(),
            match_id: "12".to_owned(),
        };
        let mut ui = MatchDetailUi::new();
        ui.finish_request(key.clone(), None);
        assert_eq!(ui.fetch_state(&key), DetailFetchState::Idle);
        assert!(ui.begin_request(&key));
        assert_eq!(ui.fetch_state(&key), DetailFetchState::Loading);
        assert!(!ui.begin_request(&key));
        ui.finish_request(key.clone(), None);
        assert_eq!(ui.fetch_state(&key), DetailFetchState::Failed);
        assert!(
            ui.begin_request(&key),
            "reopening can retry the failed request"
        );
        assert_eq!(ui.fetch_state(&key), DetailFetchState::Loading);
    }
}
