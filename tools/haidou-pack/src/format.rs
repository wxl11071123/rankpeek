use flate2::{write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
};
#[derive(Clone, Deserialize, Serialize)]
pub struct Meta {
    #[serde(default)]
    pub routes: BTreeMap<u16, Vec<(u8, u8, u32, Vec<(u8, u32)>)>>,
    #[serde(default)]
    pub never: Vec<Vec<u8>>,
    pub heroes: BTreeMap<u16, String>,
    pub items: Vec<u32>,
    pub groups: BTreeMap<u32, String>,
    pub aug: Vec<u16>,
    pub games: u32,
    pub min: u32,
    pub patch: String,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count {
    pub n: u32,
    pub w: u32,
}
impl Count {
    pub fn rate(self) -> f64 {
        self.w as f64 / self.n.max(1) as f64
    }
    pub fn add(&mut self, win: u8) {
        self.n += 1;
        self.w += (win & 1) as u32;
    }
}
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Row {
    pub count: Count,
    pub items: Vec<(u8, Count)>,
}
pub type Table = HashMap<u64, Row>;
pub fn tier(k: u64) -> usize {
    (64 - k.leading_zeros() as usize).div_ceil(8)
}
pub fn subsets(a: &[u8], mut f: impl FnMut(u64)) {
    let mut keys = [0u64; 64];
    f(0);
    for (i, &x) in a.iter().take_while(|&&x| x > 0).enumerate() {
        for j in 0..(1 << i) {
            let k = (keys[j] << 8) | x as u64;
            keys[j + (1 << i)] = k;
            f(k);
        }
    }
}
impl Meta {
    pub fn gear(&self, r: &Row) -> Vec<u8> {
        let mut groups = Vec::new();
        let mut v = vec![];
        for &(i, _) in &r.items {
            if v.iter().any(|&j| self.never[i as usize].contains(&j)) {
                continue;
            }
            if let Some(g) = self.groups.get(&self.items[i as usize - 1]) {
                if groups.contains(&g) {
                    continue;
                }
                groups.push(g);
            }
            v.push(i);
            if v.len() == 6 {
                break;
            }
        }
        v
    }
}
fn put(mut x: u32, w: &mut Vec<u8>) {
    while x > 127 {
        w.push(x as u8 | 128);
        x >>= 7;
    }
    w.push(x as u8);
}
pub fn serialize(t: &Table, m: &Meta, threshold: u32) -> (usize, Vec<u8>) {
    let mut data = Vec::new();
    let mut keys: Vec<_> = t.keys().copied().collect();
    keys.sort_unstable();
    for k in keys {
        let r = &t[&k];
        let l = tier(k);
        data.push(l as u8);
        data.extend(&k.to_be_bytes()[8 - l..]);
        put(r.count.n, &mut data);
        put(r.count.w, &mut data);
        let must = m.gear(r);
        let mut it: Vec<_> = r
            .items
            .iter()
            .copied()
            .filter(|(id, c)| c.n >= threshold || must.contains(id))
            .collect();
        it.sort_unstable_by_key(|i| i.0);
        data.push(it.len() as u8);
        let mut prev = 0;
        for (i, c) in it {
            data.push(i - prev);
            prev = i;
            put(c.n, &mut data);
            put(c.w, &mut data);
        }
    }
    let mut gz = GzEncoder::new(vec![], Compression::default());
    gz.write_all(&data).unwrap();
    (data.len(), gz.finish().unwrap())
}
