//! Local Haidou snapshots. Only decode the requested champion.
pub mod icons;
mod pack;
pub use pack::{active, bundled, catalog, load, validate, Catalog, Summary};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Count {
    pub n: u32,
    pub w: u32,
}
impl Count {
    pub fn rate(self) -> f64 {
        self.w as f64 / self.n.max(1) as f64
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Weights {
    pub augment: u8,
    pub item: u8,
}
impl Default for Weights {
    fn default() -> Self {
        Self {
            augment: 80,
            item: 20,
        }
    }
}
pub struct Hero {
    pub id: u16,
    pub base: Count,
    pub(crate) rows: HashMap<u64, Row>,
    pub(crate) meta: std::sync::Arc<pack::Meta>,
}
pub(crate) struct Row {
    count: Count,
    items: Vec<(u8, Count)>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub single: Count,
    pub basis: Vec<u16>,
    pub id: u32,
    pub count: Count,
    pub delta: f64,
    pub frequency: f64,
    score: f64,
}
#[derive(Clone, Debug)]
pub struct ResultSet {
    pub hero_rate: f64,
    pub core: Vec<u16>,
    pub current: Count,
    /// If a supported build has no extensions, keep its gear but relax the next-card query.
    pub candidate_core: Vec<u16>,
    pub candidate_base: Count,
    pub candidates: Vec<Entry>,
    pub gear: Vec<Entry>,
}
impl ResultSet {
    /// Only compare the cards actually offered. Never star a negative or fallback result.

    pub fn star(&self, choices: &[u16], selected: usize) -> Option<u16> {
        if !matches!(choices.len(), 3 | 4) || (selected > 0 && self.candidate_core.is_empty()) {
            return None;
        }
        let matches: Vec<_> = self
            .candidates
            .iter()
            .filter(|e| choices.contains(&(e.id as u16)))
            .collect();
        if matches.len() != choices.len() {
            return None;
        }
        matches
            .into_iter()
            .find(|e| e.delta > 0. && e.basis == self.candidate_core && e.count.n >= 30)
            .map(|e| e.id as u16)
    }
}
fn sorted(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.count.n.cmp(&a.count.n))
            .then(a.id.cmp(&b.id))
    });
    entries
}
fn key(index: &[u8]) -> u64 {
    index.iter().fold(0, |a, &v| (a << 8) | u64::from(v))
}
impl Hero {
    fn index(&self, id: u16) -> Option<u8> {
        self.meta
            .aug
            .iter()
            .position(|&a| a == id)
            .map(|i| (i + 1) as u8)
    }
    fn id(&self, i: u8) -> u16 {
        self.meta.aug[i as usize - 1]
    }
    pub fn featured(&self, size: usize, limit: usize) -> Vec<(Vec<u16>, Count)> {
        let mut out = Vec::new();
        for (&k, r) in &self.rows {
            if k == 0 {
                continue;
            }
            let ids: Vec<_> = k
                .to_be_bytes()
                .into_iter()
                .filter(|&a| a != 0)
                .map(|i| self.id(i))
                .collect();
            if size == 0 || ids.len() == size {
                out.push((ids, r.count));
            }
        }
        out.sort_unstable_by(|a, b| {
            b.1.rate()
                .total_cmp(&a.1.rate())
                .then(b.1.n.cmp(&a.1.n))
                .then(a.0.cmp(&b.0))
        });
        if size == 0 {
            let mut used = [false; 7];
            out.retain(|(a, _)| !std::mem::replace(&mut used[a.len()], true));
        }
        out.truncate(limit);
        out
    }
    pub fn recommend(&self, selected: &[u16], weights: Weights) -> ResultSet {
        self.resolve(selected, weights, false)
    }
    pub fn featured_build(&self, selected: &[u16], weights: Weights) -> ResultSet {
        self.resolve(selected, weights, true)
    }
    fn resolve(&self, selected: &[u16], weights: Weights, exact: bool) -> ResultSet {
        let mut indices: Vec<_> = selected
            .iter()
            .filter_map(|&id| self.index(id))
            .take(6)
            .collect();
        indices.sort_unstable();
        indices.dedup();
        // Compare observed performance after shrinking rare contexts toward the hero.
        let mut contexts = Vec::new();
        for mask in 1usize..1usize << indices.len() {
            if mask.count_ones() > 2 {
                continue;
            }
            let ids: Vec<_> = indices
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, i)| *i)
                .collect();
            if let Some(r) = self.rows.get(&key(&ids)) {
                let score =
                    (r.count.w as f64 + 200. * self.base.rate()) / (r.count.n as f64 + 200.);
                contexts.push((ids, score));
            }
        }
        contexts.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut bases = vec![vec![]];
        if let Some((best, _)) = contexts.first() {
            bases.insert(0, best.clone());
            if best.len() == 2 {
                for (ids, _) in &contexts {
                    if ids.len() == 1 && best.contains(&ids[0]) {
                        bases.insert(bases.len() - 1, ids.clone());
                    }
                }
            }
        }
        if exact && self.rows.contains_key(&key(&indices)) {
            bases = vec![indices];
        }
        let core = &bases[0];
        let row = &self.rows[&key(core)];
        let candidate_core = core;
        let mut candidates = vec![];
        for (i, &id) in self.meta.aug.iter().enumerate() {
            if selected.len() >= 6 || selected.contains(&id) {
                continue;
            }
            let ix = (i + 1) as u8;
            let Some(one) = self.rows.get(&(ix as u64)) else {
                continue;
            };
            let single = one.count;
            for basis in &bases {
                let mut ids = basis.clone();
                ids.insert(ids.partition_point(|x| *x < ix), ix);
                let Some(r) = self.rows.get(&key(&ids)) else {
                    continue;
                };
                let current = self.rows[&key(basis)].count;
                let prior = (current.rate() + single.rate() - self.base.rate()).clamp(0., 1.);
                let wr = (r.count.w as f64 + 200. * prior) / (r.count.n as f64 + 200.);
                let frequency = r.count.n as f64 / current.n as f64;
                let w = weights.augment.min(100) as f64 / 100.;
                candidates.push(Entry {
                    id: id.into(),
                    single,
                    basis: basis.iter().map(|&x| self.id(x)).collect(),
                    count: r.count,
                    frequency,
                    delta: r.count.rate() - self.base.rate(),
                    score: w * wr + (1. - w) * frequency,
                });
                break;
            }
        }
        let mut candidates = sorted(candidates);
        candidates.sort_by_key(|e| std::cmp::Reverse(e.basis.len()));
        ResultSet {
            hero_rate: self.base.rate(),
            core: core.iter().map(|&x| self.id(x)).collect(),
            current: row.count,
            candidate_core: candidate_core.iter().map(|&x| self.id(x)).collect(),
            candidate_base: self.rows[&key(candidate_core)].count,
            candidates,
            gear: self.equipment(row, weights.item),
        }
    }
    fn equipment(&self, row: &Row, win_weight: u8) -> Vec<Entry> {
        let current = row.count;
        let mut gear = Vec::new();
        let mut used = Vec::new();
        let mut groups = Vec::new();
        let freq = |ix: u8| {
            row.items
                .iter()
                .find(|x| x.0 == ix)
                .map_or(0., |x| x.1.n as f64 / current.n as f64)
        };
        let mut routes = vec![];
        if let Some(options) = self.meta.routes.get(&self.id) {
            for (a, b, n, v) in options {
                let strength = (freq(*a) * freq(*b)).sqrt() * (*n as f64).powf(0.15);
                if strength > 0. {
                    routes.push((strength, *a, *b, *n, v));
                }
            }
        }
        routes.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut items = Vec::new();
        for &(ix, count) in &row.items {
            let id = self.meta.items[ix as usize - 1];
            let frequency = count.n as f64 / current.n as f64;
            let w = win_weight.min(100) as f64 / 100.;
            let wr = (count.w as f64 + 200. * current.rate()) / (count.n as f64 + 200.);
            items.push(Entry {
                single: count,
                basis: vec![],
                id,
                count,
                frequency,
                delta: count.rate() - self.base.rate(),
                score: w * wr + (1. - w) * frequency,
            });
        }
        for (_, a, b, n, profile) in routes {
            let mut route = vec![];
            for e in &items {
                let ix = (self.meta.items.binary_search(&e.id).unwrap() + 1) as u8;
                let Some(&(_, seen)) = profile.iter().find(|x| x.0 == ix) else {
                    continue;
                };
                let support = seen as f64 / n as f64;
                let overall = self.rows[&0]
                    .items
                    .iter()
                    .find(|x| x.0 == ix)
                    .map_or(0., |x| x.1.n as f64 / self.base.n as f64);
                if support < 0.04 || support < 0.55 * overall {
                    continue;
                }
                let mut entry = e.clone();
                entry.score = if ix == a || ix == b {
                    2. + e.frequency
                } else {
                    e.score * support.sqrt()
                };
                route.push(entry);
            }
            let mut kit = vec![];
            used.clear();
            groups.clear();
            for e in sorted(route) {
                let ix = self.meta.items.binary_search(&e.id).unwrap() + 1;
                if used.iter().any(|j| self.meta.never[ix].contains(j)) {
                    continue;
                }
                if let Some(g) = self.meta.groups.get(&e.id) {
                    if groups.contains(&g) {
                        continue;
                    }
                    groups.push(g);
                }
                used.push(ix as u8);
                kit.push(e);
                if kit.len() == 6 {
                    return kit;
                }
            }
        }
        used.clear();
        groups.clear();
        for e in sorted(items) {
            let ix = self.meta.items.binary_search(&e.id).unwrap() + 1;
            if used.iter().any(|j| self.meta.never[ix].contains(j)) {
                continue;
            }
            if let Some(g) = self.meta.groups.get(&e.id) {
                if groups.contains(&g) {
                    continue;
                }
                groups.push(g);
            }
            used.push(ix as u8);
            gear.push(e);
            if gear.len() == 6 {
                break;
            }
        }
        // A rare item at the top may exclude too many other choices. The pack
        // builder guarantees a compatible set of six under frequency ordering.
        if gear.len() < 6 && win_weight > 0 {
            return self.equipment(row, 0);
        }
        gear
    }
}

#[cfg(test)]
mod tests;

pub fn catalog_id(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
pub fn bundled_catalog_id() -> String {
    catalog_id(include_bytes!("../assets/catalog.json"))
}
