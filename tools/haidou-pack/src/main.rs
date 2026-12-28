mod format;
mod input;
use format::*;
use rayon::prelude::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
};
fn calculate(data: &[u8], m: &Meta) -> Table {
    let floor = (data.len() as u32 / 13 / 2000).clamp(m.min, 200);
    let mut small = vec![Count::default(); 65536];
    for a in data.chunks_exact(13) {
        small[0].add(a[12]);
        for (i, &x) in a[..6].iter().take_while(|&&x| x != 0).enumerate() {
            small[x as usize].add(a[12]);
            for &y in &a[..i] {
                small[y as usize * 256 + x as usize].add(a[12]);
            }
        }
    }
    let mut counts = HashMap::<u64, Count>::new();
    for a in data.chunks_exact(13) {
        subsets(&a[..6], |mut k| {
            if k <= 65535 {
                return;
            }
            let orig = k;
            while k > 255 {
                let x = k as u8;
                k >>= 8;
                let mut j = k;
                while j > 0 {
                    if small[(j as u8) as usize * 256 + x as usize].n < floor {
                        return;
                    }
                    j >>= 8;
                }
            }
            counts.entry(orig).or_default().add(a[12]);
        });
    }
    counts.retain(|_, c| c.n >= floor);
    for (i, c) in small.into_iter().enumerate() {
        if c.n >= floor {
            counts.insert(i as u64, c);
        }
    }
    let mut gear: HashMap<u64, Vec<Count>> = counts
        .keys()
        .map(|&k| (k, vec![Count::default(); m.items.len() + 1]))
        .collect();
    for a in data.chunks_exact(13) {
        subsets(&a[..6], |k| {
            if let Some(row) = gear.get_mut(&k) {
                for &x in a[6..12].iter().take_while(|&&x| x != 0) {
                    row[x as usize].add(a[12]);
                }
            }
        });
    }
    counts
        .into_iter()
        .map(|(k, count)| {
            let mut items: Vec<_> = gear
                .remove(&k)
                .unwrap()
                .into_iter()
                .enumerate()
                .filter(|(_, c)| c.n > 0)
                .map(|(i, c)| (i as u8, c))
                .collect();
            items.sort_unstable_by_key(|&(x, c)| (std::cmp::Reverse(c.n), m.items[x as usize - 1]));
            (k, Row { count, items })
        })
        .collect()
}

// Overlapping clusters anchored on pairs with high co-occurrence and lift.
fn routes(data: &[u8], m: &Meta) -> Vec<(u8, u8, u32, Vec<(u8, u32)>)> {
    let mut freq = vec![0u32; 65536];
    for r in data.chunks_exact(13) {
        for (i, &a) in r[6..12].iter().take_while(|&&x| x != 0).enumerate() {
            freq[a as usize] += 1;
            for &b in &r[6..6 + i] {
                freq[a.min(b) as usize * 256 + a.max(b) as usize] += 1;
            }
        }
    }
    let mut pairs = vec![];
    for (k, &n) in freq.iter().enumerate().skip(256) {
        if n < 100 {
            continue;
        }
        let (i, j) = (k / 256, k % 256);
        if [i, j]
            .iter()
            .any(|x| m.groups.get(&m.items[x - 1]).is_some_and(|g| g == "boots"))
        {
            continue;
        }
        let score = n as f64 * n as f64 / (freq[i] as f64 * freq[j] as f64).sqrt();
        pairs.push((score, i as u8, j as u8, n));
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out = vec![];
    let mut used = vec![];
    for (_, a, b, n) in pairs {
        if used.contains(&a) || used.contains(&b) {
            continue;
        }
        let mut items = vec![0u32; 256];
        for r in data.chunks_exact(13) {
            let gear = &r[6..12];
            if gear.contains(&a) && gear.contains(&b) {
                for &x in gear {
                    items[x as usize] += 1;
                }
            }
        }
        let mut v: Vec<_> = items
            .into_iter()
            .enumerate()
            .skip(1)
            .filter(|(_, n)| *n >= 5)
            .map(|(i, c)| (i as u8, c))
            .collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        v.truncate(32);
        if v.len() < 6 {
            continue;
        }
        out.push((a, b, n, v));
        used.extend([a, b]);
        if out.len() == 6 {
            break;
        }
    }
    out
}
fn index(items: &Meta, players: &BTreeMap<u16, Vec<u8>>, train: bool) -> Meta {
    let mut m = items.clone();
    let mut seen = vec![false; 65536];
    m.games = 0;
    for a in players.values() {
        for r in a.chunks_exact(13).take_while(|r| !train || r[12] < 2) {
            m.games += 1;
            for (j, &x) in r[6..12].iter().take_while(|&&x| x > 0).enumerate() {
                for &y in &r[6..6 + j] {
                    seen[x.min(y) as usize * 256 + x.max(y) as usize] = true;
                }
            }
        }
    }
    m.routes = players
        .par_iter()
        .map(|(&id, records)| {
            let end = if train {
                records.chunks_exact(13).take_while(|x| x[12] < 2).count() * 13
            } else {
                records.len()
            };
            (id, routes(&records[..end], items))
        })
        .collect();
    m.games /= 10;
    let n = m.items.len();
    m.never = vec![vec![]; n + 1];
    for i in 1..=n {
        for j in i + 1..=n {
            if !seen[i * 256 + j] {
                m.never[i].push(j as u8);
                m.never[j].push(i as u8);
            }
        }
    }
    m
}

fn write_pack(
    path: &Path,
    m: &Meta,
    players: &BTreeMap<u16, Vec<u8>>,
    spec: &Value,
    train: bool,
) -> input::Result<()> {
    let blocks: Vec<_> = players
        .par_iter()
        .map(|(&id, a)| {
            let split = a
                .chunks_exact(13)
                .position(|r| r[12] >= 2)
                .unwrap_or(a.len() / 13)
                * 13;
            let rows = calculate(if train { &a[..split] } else { a }, m);
            if !rows.contains_key(&0)
                || rows.len() < 2
                || rows.values().any(|r| m.gear(r).len() != 6)
            {
                return Err(format!("英雄 {id} 样本不足或无法推荐完整六件"));
            }
            let mut sizes = [0u32; 7];
            for k in rows.keys() {
                sizes[tier(*k)] += 1;
            }
            let summary = rp_recommend::Summary {
                id: id.into(),
                n: rows[&0].count.n,
                wins: rows[&0].count.w,
            };
            Ok((summary, sizes, serialize(&rows, m, 10).1))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut bytes = b"RPHD2301".to_vec();
    let raw = serde_json::to_vec(m)?;
    bytes.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&raw);
    for (_, _, b) in &blocks {
        bytes.extend_from_slice(&(b.len() as u32).to_le_bytes());
    }
    for (_, _, b) in &blocks {
        bytes.extend_from_slice(b);
    }
    let mut augments = BTreeMap::new();
    let mut items = BTreeMap::new();
    for a in spec["augments"].as_array().ok_or("缺少强化")? {
        let id = u16::try_from(a["id"].as_u64().ok_or("缺少强化ID")?)?;
        if m.aug.contains(&id) {
            augments.insert(
                id.into(),
                serde_json::from_value(json!([a["name"], a["rarity"]]))?,
            );
        }
    }
    for a in spec["items"].as_array().ok_or("缺少装备")? {
        for id in a["canonical_ids"].as_array().ok_or("缺少装备ID")? {
            items.insert(
                serde_json::from_value(id.clone())?,
                serde_json::from_value(a["name"].clone())?,
            );
        }
    }
    let mut heroes = vec![];
    let mut counts = [0u32; 7];
    for (h, s, _) in blocks {
        heroes.push(h);
        for i in 0..=6 {
            counts[i] += s[i];
        }
    }
    heroes.sort_by_key(|h| std::cmp::Reverse(h.n));
    let catalog = rp_recommend::Catalog {
        heroes,
        items,
        augments,
        games: m.games,
        patch: m.patch.clone(),
        minimum: m.min,
        sha256: format!("{:x}", Sha256::digest(&bytes)),
    };
    fs::create_dir(path)?;
    fs::write(path.join("lean.rph"), &bytes)?;
    fs::write(path.join("catalog.json"), serde_json::to_vec(&catalog)?)?;
    fs::write(path.join("counts.json"), serde_json::to_vec(&counts)?)?;
    println!(
        "{} {} games={} rows={counts:?} bytes={} {}",
        path.display(),
        m.patch,
        m.games,
        bytes.len(),
        catalog.sha256
    );
    Ok(())
}

// Compare conditional equipment with hero-only equipment and check the best
// recommendation in later games, stratified by number of final augments.
fn audit(dir: &Path, players: &BTreeMap<u16, Vec<u8>>, m: &Meta) -> input::Result<Value> {
    let train = rp_recommend::validate(dir)?;
    let (mut pair_total, mut dynamic, mut fixed) = (0u64, 0u64, 0u64);
    let mut decisions = 0u64;
    let mut above = 0u64;
    let mut hits = 0u64;
    let mut base_hits = 0u64;
    let mut cases = 0u64;
    let mut total = 0u64;
    for (&id, records) in players {
        let h = train.hero(id)?;
        let baseline = h.recommend(&[], Default::default());
        let mut strata = HashMap::<u64, [Count; 7]>::new();
        let mut pairs = HashMap::new();
        let mut kits = HashMap::new();
        let mut next = vec![];
        for e in &baseline.candidates {
            let k = m.aug.iter().position(|&x| x == e.id as u16).unwrap() as u64 + 1;
            let group = h.recommend(&[e.id as u16], Default::default());
            if group.candidate_core.len() == 1 && group.candidates.len() >= 3 {
                for entry in group.candidates.iter().filter(|x| !x.basis.is_empty()) {
                    let ix = m.aug.iter().position(|&x| x == entry.id as u16).unwrap() as u64 + 1;
                    pairs.insert(k * 256 + ix, entry.count.n);
                }
                let best = group
                    .candidates
                    .iter()
                    .find(|x| !x.basis.is_empty())
                    .map_or(group.candidates[0].id, |e| e.id);
                let j = m.aug.iter().position(|&x| x == best as u16).unwrap() as u64 + 1;
                next.push((k, k.min(j) * 256 + k.max(j)));
            }
            let kit: Vec<_> = group
                .gear
                .iter()
                .map(|x| (m.items.binary_search(&x.id).unwrap() + 1) as u8)
                .collect();
            kits.insert(k, kit);
        }
        let base: Vec<_> = baseline
            .gear
            .iter()
            .map(|x| (m.items.binary_search(&x.id).unwrap() + 1) as u8)
            .collect();
        for r in records.chunks_exact(13).filter(|r| r[12] >= 2) {
            let len = r[..6].iter().take_while(|&&v| v != 0).count();
            for (i, &a) in r[..len].iter().enumerate() {
                let k = u64::from(a);
                total += 1;
                for &b in &r[..i] {
                    pair_total += 1;
                    if let Some(&n) = pairs.get(&(u64::from(b) * 256 + k)) {
                        dynamic += 1;
                        fixed += u64::from(n >= 200);
                    }
                }
                if let Some(kit) = kits.get(&k) {
                    cases += 1;
                    hits += kit.iter().filter(|x| r[6..12].contains(x)).count() as u64;
                    base_hits += base.iter().filter(|x| r[6..12].contains(x)).count() as u64;
                    strata.entry(k).or_default()[len].add(r[12]);
                    for &b in &r[..i] {
                        strata.entry(u64::from(b) * 256 + k).or_default()[len].add(r[12]);
                    }
                }
            }
        }
        for (k, pair) in next {
            if let Some(ys) = strata.get(&pair) {
                let mut diff = 0.;
                for (i, c) in ys.iter().enumerate() {
                    if c.n > 0 {
                        diff += c.w as f64 - c.n as f64 * strata[&k][i].rate();
                    }
                }
                decisions += 1;
                above += u64::from(diff > 0.);
            }
        }
    }
    if decisions == 0 || cases == 0 {
        return Err("后段样本不足，无法验收".into());
    }
    Ok(
        json!({"pairs":pair_total,"dynamic":dynamic,"fixed":fixed,"contexts":decisions,"aboveMatchedBase":above,"singleCoverage":cases as f64/total as f64,"gearHits":hits as f64/cases as f64,"heroOnlyHits":base_hits as f64/cases as f64}),
    )
}
fn main() -> input::Result<()> {
    use input::{connect, decode, Cleaning, Invalid, Mapping};
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() != 5 {
        return Err("usage: rp-haidou-pack DB PATCH SPEC NEW_DIR".into());
    }
    let patch = &args[2];
    if patch.split('.').count() != 2 || !patch.split('.').all(|x| x.parse::<u16>().is_ok()) {
        return Err("patch must be major.minor".into());
    }
    if Path::new(&args[4]).exists() {
        return Err("目标已存在，请指定新目录".into());
    }
    let db = connect(Path::new(&args[1]))?;
    let map = Mapping::read(Path::new(&args[3]), None)?;
    let spec: Value = serde_json::from_slice(&fs::read(&args[3])?)?;
    if spec["patch"].as_str() != Some(patch) {
        return Err("patch and dictionary version differ".into());
    }
    let keys: Vec<u32> = map
        .aliases
        .values()
        .copied()
        .collect::<BTreeSet<u32>>()
        .into_iter()
        .collect();
    let alias: HashMap<u32, u8> = map
        .aliases
        .iter()
        .map(|(id, c)| (*id, (keys.binary_search(c).unwrap() + 1) as u8))
        .collect();
    if keys.len() >= 255 || keys.len() < 6 {
        return Err("invalid item dictionary size".into());
    }
    let aug: Vec<u16> = spec["augments"]
        .as_array()
        .ok_or("missing augments")?
        .iter()
        .filter(|a| a["recommendable"] == true)
        .map(|a| serde_json::from_value(a["id"].clone()))
        .collect::<Result<_, _>>()?;
    if aug.is_empty()
        || aug.len() >= 255
        || aug.contains(&0)
        || aug.iter().collect::<BTreeSet<_>>().len() != aug.len()
    {
        return Err("invalid augment dictionary".into());
    }
    let augmap: HashMap<u16, u8> = aug
        .iter()
        .enumerate()
        .map(|(i, a)| (*a, i as u8 + 1))
        .collect();
    let mut players: BTreeMap<u16, Vec<(u64, [u8; 13])>> = BTreeMap::new();
    let mut hours = BTreeMap::new();
    let mut bad = BTreeMap::new();
    let mut clean = BTreeMap::<String, Cleaning>::new();
    let mut limits = BTreeMap::new();
    let mut q=db.prepare("SELECT version,creation,duration,n_players,players,game_id FROM games WHERE version LIKE ?1")?;
    let mut rows = q.query([format!("{patch}.%")])?;
    let mut total = 0;
    while let Some(r) = rows.next()? {
        let v: &str = r.get_ref(0)?.as_str()?;
        if !clean.contains_key(v) {
            clean.insert(v.into(), Cleaning::default());
        }
        let s = clean.get_mut(v).unwrap();
        s.scanned += 1;
        if s.scanned.checked_rem(500_000) == Some(0) {
            eprintln!("{v}: {}", s.scanned);
        }
        let t = r.get::<_, u64>(1)?;
        let duration = r.get::<_, i64>(2)?;
        if r.get::<_, i64>(5)? <= 0 || t == 0 || duration < 0 {
            s.invalid_row += 1;
            continue;
        }
        if duration < 480 {
            s.short_game += 1;
            continue;
        }
        let (p, known) = match decode(r.get_ref(4)?.as_blob()?, r.get(3)?) {
            Ok(d) => d,
            Err(e) => {
                match e {
                    Invalid::Fields => s.invalid_fields += 1,
                    Invalid::Abnormal => s.abnormal_game += 1,
                    Invalid::Format => s.invalid_format += 1,
                    Invalid::DuplicatePlayer => s.duplicate_player += 1,
                };
                continue;
            }
        };
        let entry = limits.entry(v.to_owned()).or_insert((t, t));
        entry.0 = entry.0.min(t);
        entry.1 = entry.1.max(t);
        s.eligible += 1;
        s.eligible_unknown_flags += u64::from(!known);
        *hours.entry(t / 3600000).or_insert(0u64) += 1;
        total += 1;
        for pp in p {
            if !map.champions.contains_key(&pp.hero) {
                return Err(format!("unknown champion {}", pp.hero).into());
            }
            let mut rec = [0u8; 13];
            let mut a = 0;
            for x in pp.augs.into_iter().filter(|x| *x != 0) {
                if let Some(&id) = augmap.get(&x) {
                    rec[a] = id;
                    a += 1;
                } else {
                    *bad.entry(x).or_insert(0usize) += 1;
                }
            }
            rec[..a].sort_unstable();
            let mut i = 6;
            for x in pp.items {
                if let Some(&id) = alias.get(&x) {
                    if !rec[6..i].contains(&id) {
                        rec[i] = id;
                        i += 1;
                    }
                }
            }
            rec[12] = pp.win as u8;
            players.entry(pp.hero).or_default().push((t, rec));
        }
    }
    drop(rows);
    drop(q);
    drop(db);
    if hours.len() < 2 {
        return Err("至少需要两个小时的对局数据".into());
    }
    let mut pre = 0u64;
    let (&cut, _) = hours
        .iter()
        .min_by_key(|(_, n)| {
            let d = (pre * 5).abs_diff(total * 4);
            pre += **n;
            d
        })
        .unwrap();
    let mut train = 0;
    let mut records = BTreeMap::new();
    if players.len() != map.champions.len() {
        return Err("采集英雄与字典不一致".into());
    }
    for (id, mut rows) in players {
        rows.sort_unstable_by_key(|x| x.0);
        let mut data = Vec::with_capacity(rows.len() * 13);
        for (t, mut rec) in rows {
            if t / 3600000 >= cut {
                rec[12] |= 2;
            } else {
                train += 1;
            }
            data.extend_from_slice(&rec);
        }
        records.insert(id, data);
    }

    let out = Path::new(&args[4]);
    fs::create_dir(out)?;
    let info = json!({"versions":clean,"timeRange":limits,"excluded":bad,"train":train/10,"test":total-train/10,"cut":cut*3600000});
    println!("{info}");
    fs::write(out.join("clean.json"), serde_json::to_vec_pretty(&info)?)?;
    if !bad.is_empty() {
        return Err("存在字典未覆盖的强化，请先核对版本".into());
    }
    let meta = Meta {
        patch: patch.clone(),
        min: 30,
        routes: Default::default(),
        heroes: map.champions,
        items: keys,
        groups: map
            .groups
            .into_iter()
            .map(|(id, g)| (id, g.to_owned()))
            .collect(),
        aug,
        games: 0,
        never: vec![],
    };
    let train_meta = index(&meta, &records, true);
    let temp = out.join("validation");
    write_pack(&temp, &train_meta, &records, &spec, true)?;
    let report = audit(&temp, &records, &train_meta)?;
    println!("{report}");
    fs::write(
        out.join("holdout.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    let m = index(&meta, &records, false);
    let dir = out.join("candidate");
    write_pack(&dir, &m, &records, &spec, false)?;
    let verified = rp_recommend::validate(&dir)?;
    if verified.catalog.games != total as u32 {
        return Err("总场数不符".into());
    }
    for file in ["lean.rph", "catalog.json", "counts.json"] {
        fs::remove_file(temp.join(file))?;
    }
    fs::remove_dir(temp)?;
    fs::write(
        out.join("verified.sha256"),
        verified.catalog.sha256.as_bytes(),
    )?;
    Ok(())
}
