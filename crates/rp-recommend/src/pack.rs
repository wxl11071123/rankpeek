use super::{Count, Hero, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};
type Result<T> = std::result::Result<T, String>;
#[derive(Deserialize, Serialize, Debug)]
pub struct Summary {
    pub id: u64,
    pub n: u32,
    pub wins: u32,
}
#[derive(Deserialize, Serialize, Debug)]
pub struct Catalog {
    pub patch: String,
    pub games: u32,
    pub minimum: u32,
    pub sha256: String,
    pub heroes: Vec<Summary>,
    pub augments: BTreeMap<u32, (String, u8)>,
    pub items: BTreeMap<u32, String>,
}
#[derive(Deserialize)]
pub(crate) struct Meta {
    pub heroes: BTreeMap<u16, String>,
    pub items: Vec<u32>,
    pub groups: BTreeMap<u32, String>,
    pub aug: Vec<u16>,
    pub games: u32,
    pub min: u32,
    pub patch: String,
    #[serde(default)]
    pub routes: BTreeMap<u16, Vec<(u8, u8, u32, Vec<(u8, u32)>)>>,
    #[serde(default)]
    pub never: Vec<Vec<u8>>,
}
enum Source {
    Embedded(&'static [u8]),
    Disk(Mutex<File>),
}
pub struct Pack {
    pub catalog: Catalog,
    source: Source,
    meta: Arc<Meta>,
    offsets: BTreeMap<u16, (usize, usize)>,
}
fn word(b: &mut &[u8]) -> Result<u32> {
    let mut x = [0; 4];
    b.read_exact(&mut x).map_err(|_| "截断的索引")?;
    Ok(u32::from_le_bytes(x))
}
fn byte(b: &mut &[u8]) -> Result<u8> {
    let (&x, s) = b.split_first().ok_or("截断的数据块")?;
    *b = s;
    Ok(x)
}
fn var(b: &mut &[u8]) -> Result<u32> {
    let mut n = 0;
    for shift in (0..=28).step_by(7) {
        let x = byte(b)?;
        if shift == 28 && x > 15 {
            return Err("数字溢出".into());
        }
        n |= ((x & 127) as u32) << shift;
        if x < 128 {
            return Ok(n);
        }
    }
    Err("无效数字".into())
}
fn count(b: &mut &[u8], max: Count) -> Result<Count> {
    let n = var(b)?;
    let w = var(b)?;
    if n == 0 || w > n || n > max.n || w > max.w || n - w > max.n - max.w {
        return Err("胜场计数异常".into());
    }
    Ok(Count { n, w })
}
pub(crate) fn decode(data: &[u8], meta: &Meta) -> Result<HashMap<u64, Row>> {
    let mut buf = Vec::new();
    flate2::read::GzDecoder::new(data)
        .take(8_388_609)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() > 8_388_608 {
        return Err("英雄数据过大".into());
    }
    let mut b = buf.as_slice();
    let mut t = HashMap::<u64, Row>::new();
    while !b.is_empty() {
        let len = byte(&mut b)?;
        if len > 6 || t.len() > 100_000 || t.is_empty() && len != 0 {
            return Err("错误的组合长度".into());
        }
        let mut k = 0u64;
        let mut max = t.get(&0).map_or(
            Count {
                n: u32::MAX,
                w: u32::MAX / 2,
            },
            |r| r.count,
        );
        for _ in 0..len {
            let i = byte(&mut b)?;
            if i <= k as u8 || i as usize > meta.aug.len() {
                return Err("错误的海克斯索引".into());
            }
            if len > 1 && !t.contains_key(&(i as u64)) {
                return Err("缺少单卡统计".into());
            }
            k = (k << 8) | i as u64;
        }
        if len > 1 {
            max = t.get(&(k >> 8)).ok_or("缺少子集")?.count;
        }
        let c = count(&mut b, max)?;
        if c.n < meta.min {
            return Err("样本不足".into());
        }
        let mut items = vec![];
        let mut i = 0u8;
        for _ in 0..byte(&mut b)? {
            let d = byte(&mut b)?;
            i = i.checked_add(d).ok_or("装备索引溢出")?;
            if d == 0 || i as usize > meta.items.len() {
                return Err("装备索引错误".into());
            }
            items.push((i, count(&mut b, c)?));
        }
        if items.len() < 6 || t.insert(k, Row { count: c, items }).is_some() {
            return Err("重复组合或缺少装备".into());
        }
    }
    if t.is_empty() {
        return Err("空数据".into());
    }
    Ok(t)
}
impl Pack {
    pub fn champion_name(&self, id: u16) -> &str {
        self.meta
            .heroes
            .get(&id)
            .map(String::as_str)
            .unwrap_or("未知英雄")
    }
    fn new(source: Source, header: &[u8], size: usize, catalog: Catalog) -> Result<Self> {
        let mut b = header.strip_prefix(b"RPHD2301").ok_or("未知数据格式")?;
        let n = word(&mut b)? as usize;
        let meta: Meta =
            serde_json::from_slice(b.get(..n).ok_or("缺少版本信息")?).map_err(|e| e.to_string())?;
        b = &b[n..];
        if meta.min < 30
            || meta.games == 0
            || meta.patch != catalog.patch
            || meta.games != catalog.games
            || meta.min != catalog.minimum
            || meta.aug.is_empty()
            || meta.aug.len() > 254
            || meta.items.len() > 254
            || meta.never.len() != meta.items.len() + 1
            || meta.items.windows(2).any(|w| w[0] >= w[1])
            || meta.items.iter().any(|x| !catalog.items.contains_key(x))
            || meta.aug.iter().collect::<HashSet<_>>().len() != meta.aug.len()
            || meta
                .aug
                .iter()
                .any(|&x| x == 0 || !catalog.augments.contains_key(&(x as u32)))
            || meta.heroes.is_empty()
            || meta.heroes.len() != catalog.heroes.len()
            || catalog
                .heroes
                .iter()
                .map(|h| h.id)
                .collect::<HashSet<_>>()
                .len()
                != meta.heroes.len()
            || catalog.heroes.iter().map(|h| h.n as u64).sum::<u64>() != meta.games as u64 * 10
            || catalog.heroes.iter().map(|h| h.wins as u64).sum::<u64>() != meta.games as u64 * 5
        {
            return Err("目录与统计版本不一致".into());
        }
        let mut offset = 12 + n + 4 * meta.heroes.len();
        let mut offsets = BTreeMap::new();
        for &id in meta.heroes.keys() {
            let l = word(&mut b)? as usize;
            if l == 0 || l > 4_194_304 {
                return Err("分块大小异常".into());
            }
            offsets.insert(id, (offset, l));
            offset += l;
        }
        if offset != size {
            return Err("包长度不符".into());
        }
        Ok(Self {
            source,
            meta: Arc::new(meta),
            catalog,
            offsets,
        })
    }
    pub fn hero(&self, id: u16) -> Result<Hero> {
        let &(pos, len) = self.offsets.get(&id).ok_or("此版本暂无该英雄")?;
        let rows = match &self.source {
            Source::Embedded(bytes) => decode(&bytes[pos..pos + len], &self.meta)?,
            Source::Disk(file) => {
                let mut f = file.lock().map_err(|_| "数据包不可用")?;
                let mut buf = vec![0; len];
                f.seek(SeekFrom::Start(pos as u64))
                    .and_then(|_| f.read_exact(&mut buf))
                    .map_err(|e| e.to_string())?;
                drop(f);
                decode(&buf, &self.meta)?
            }
        };
        let base = rows[&0].count;
        if !self
            .catalog
            .heroes
            .iter()
            .any(|h| h.id == id as u64 && h.n == base.n && h.wins == base.w)
        {
            return Err("英雄统计与目录不一致".into());
        }
        Ok(Hero {
            id,
            base,
            rows,
            meta: self.meta.clone(),
        })
    }
}
pub fn bundled() -> &'static Pack {
    static PACK: OnceLock<Pack> = OnceLock::new();
    PACK.get_or_init(|| {
        let raw = include_bytes!("../assets/lean.rph");
        Pack::new(
            Source::Embedded(raw),
            raw,
            raw.len(),
            serde_json::from_str(include_str!("../assets/catalog.json")).expect("catalog"),
        )
        .expect("bundled recommendation")
    })
}
pub fn validate(dir: &Path) -> Result<Pack> {
    let cat: Catalog = serde_json::from_reader(
        File::open(dir.join("catalog.json"))
            .map_err(|e| e.to_string())?
            .take(512 * 1024),
    )
    .map_err(|e| e.to_string())?;
    let mut f = File::open(dir.join("lean.rph")).map_err(|e| e.to_string())?;
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    if size > 128 * 1024 * 1024 {
        return Err("文件过大".into());
    }
    let mut hash = Sha256::new();
    std::io::copy(&mut f, &mut hash).map_err(|e| e.to_string())?;
    if format!("{:x}", hash.finalize()) != cat.sha256 {
        return Err("校验失败".into());
    }
    f.rewind().map_err(|e| e.to_string())?;
    let mut head = vec![];
    (&mut f)
        .take(512 * 1024)
        .read_to_end(&mut head)
        .map_err(|e| e.to_string())?;
    let pack = Pack::new(Source::Disk(Mutex::new(f)), &head, size as usize, cat)?;
    for id in pack.offsets.keys() {
        pack.hero(*id)?;
    }
    Ok(pack)
}
pub fn active() -> &'static Pack {
    static LOCAL: OnceLock<Option<Pack>> = OnceLock::new();
    LOCAL
        .get_or_init(|| {
            // A UAC relaunch may not inherit the launcher's environment.
            let dir = std::env::var_os("RANKPEEK_RECOMMEND_DIR").or_else(|| {
                let adjacent = std::env::current_exe().ok()?.parent()?.join("recommend");
                adjacent.is_dir().then(|| adjacent.into_os_string())
            })?;
            match validate(Path::new(&dir)) {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!("海斗本地包不可用，使用内置包 {e}");
                    None
                }
            }
        })
        .as_ref()
        .unwrap_or_else(|| bundled())
}
pub fn catalog() -> &'static Catalog {
    &active().catalog
}
pub fn load(id: u16) -> Result<Hero> {
    active().hero(id)
}
