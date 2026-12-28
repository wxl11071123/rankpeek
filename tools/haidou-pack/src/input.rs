// RP3 reader adapted from local rp-hextech-guides 514bdd1.
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::{error::Error, fs, path::Path};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
const FLAGS_KNOWN: u8 = 0x80;
// Normal surrender (bit 2) is allowed. IGNB alone is not an early ending.
const ABNORMAL: u8 = (1 << 1) | (1 << 3) | (1 << 4);
#[derive(Clone, Copy, Debug, Default)]
pub struct Player {
    pub hero: u16,
    pub win: bool,
    pub augs: [u16; 6],
    pub items: [u32; 6],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Invalid {
    Format,
    Fields,
    DuplicatePlayer,
    Abnormal,
}

pub fn decode(blob: &[u8], n: usize) -> std::result::Result<([Player; 10], bool), Invalid> {
    if n != 10 || blob.len() != 954 || &blob[..4] != b"RP3\0" {
        return Err(Invalid::Format);
    }
    let mut players = [Player::default(); 10];
    let mut persons = [[0u8; 16]; 10];
    let mut known = true;
    let mut abnormal = false;
    let mut teams = [0; 2];
    let mut winner = None;
    for (i, row) in blob[4..].chunks_exact(95).enumerate() {
        let hero = u16::from_le_bytes(row[..2].try_into().unwrap());
        let team = match row[2] {
            100 => 0,
            200 => 1,
            _ => return Err(Invalid::Fields),
        };
        let flags = row[3];
        let win = flags & 1 != 0;
        let winning_team = if win { team } else { 1 - team };
        if hero == 0 || winner.is_some_and(|expected| expected != winning_team) {
            return Err(Invalid::Fields);
        }
        teams[team] += 1;
        winner = Some(winning_team);
        let identity: [u8; 16] = row[44..60].try_into().unwrap();
        // A zero identity is missing metadata, not proof that two slots are the same player.
        if identity != [0; 16] && persons[..i].contains(&identity) {
            return Err(Invalid::DuplicatePlayer);
        }
        persons[i] = identity;
        known &= flags & FLAGS_KNOWN != 0;
        abnormal |= flags & ABNORMAL != 0;
        let mut augs = [0; 6];
        let mut len = 0;
        let mut items = [0; 6];
        for j in 0..6 {
            let id = u16::from_le_bytes(row[4 + 2 * j..6 + 2 * j].try_into().unwrap());
            if !matches!(id, 0 | 3170..=3173 | 3176) && !augs[..len].contains(&id) {
                augs[len] = id;
                len += 1;
            }
            items[j] = u32::from_le_bytes(row[16 + 4 * j..20 + 4 * j].try_into().unwrap());
        }
        augs[..len].sort_unstable();
        players[i] = Player {
            hero,
            win,
            augs,
            items,
        };
    }
    if teams != [5, 5] {
        return Err(Invalid::Fields);
    }
    if abnormal {
        return Err(Invalid::Abnormal);
    }
    Ok((players, known))
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Cleaning {
    pub scanned: u64,
    pub invalid_row: u64,
    pub duplicate_game: u64,
    pub short_game: u64,
    pub invalid_format: u64,
    pub invalid_fields: u64,
    pub duplicate_player: u64,
    pub abnormal_game: u64,
    pub eligible: u64,
    pub eligible_unknown_flags: u64,
}

pub fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA query_only=ON; BEGIN DEFERRED;")?;
    let unique: i64 = db.query_row(
        "SELECT count(*) FROM pragma_table_info('games') WHERE pk > 0 AND (name != 'game_id' OR pk != 1)", [], |row| row.get(0))?;
    let key: i64 = db.query_row(
        "SELECT count(*) FROM pragma_table_info('games') WHERE name = 'game_id' AND pk = 1",
        [],
        |row| row.get(0),
    )?;
    if unique != 0 || key != 1 {
        return Err("games.game_id must be the only primary key".into());
    }
    Ok(db)
}

#[derive(Deserialize)]
struct ItemSpec {
    champions: Vec<Champion>,
    items: Vec<Item>,
}
#[derive(Deserialize)]
struct Champion {
    id: u16,
    name: String,
}
#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type")]
    kind: String,
    canonical_ids: Vec<u32>,
}
#[derive(Deserialize)]
struct Catalog {
    items: Vec<Vec<u32>>,
}

pub struct Mapping {
    pub champions: BTreeMap<u16, String>,
    pub aliases: HashMap<u32, u32>,
    pub groups: BTreeMap<u32, &'static str>,
}

impl Mapping {
    pub fn read(spec_path: &Path, catalog_path: Option<&Path>) -> Result<Self> {
        let spec: ItemSpec = serde_json::from_slice(&fs::read(spec_path)?)?;
        if let Some(path) = catalog_path {
            let catalog: Catalog = serde_json::from_slice(&fs::read(path)?)?;
            let normalize = |mut groups: Vec<Vec<u32>>| {
                for group in &mut groups {
                    group.sort_unstable();
                }
                groups.sort_unstable();
                groups
            };
            let a = normalize(catalog.items);
            let b = normalize(spec.items.iter().map(|i| i.canonical_ids.clone()).collect());
            if a != b {
                return Err("catalog and item-spec alias groups differ".into());
            }
        }
        let champions = spec.champions.into_iter().map(|x| (x.id, x.name)).collect();
        let mut aliases = HashMap::new();
        let mut groups = BTreeMap::new();
        let mut seen = HashSet::new();
        for item in spec.items {
            let id = *item
                .canonical_ids
                .iter()
                .min()
                .ok_or("empty item alias group")?;
            for &raw in &item.canonical_ids {
                if raw == 0 || !seen.insert(raw) {
                    return Err(format!("invalid or repeated item alias {raw}").into());
                }
            }
            // Basic Boots are classified as footwear in the source, but not a complete item.
            if id == 1001 || !matches!(item.kind.as_str(), "成装" | "特殊装备" | "鞋子") {
                continue;
            }
            for raw in item.canonical_ids {
                aliases.insert(raw, id);
            }
            let group = if item.kind == "鞋子" {
                Some("boots")
            } else {
                match id {
                    3003 | 3004 | 3040 | 3042 | 3119 | 3121 => Some("tear"),
                    3053 | 3156 | 6673 => Some("lifeline"),
                    _ => None,
                }
            };
            if let Some(group) = group {
                groups.insert(id, group);
            }
        }
        Ok(Self {
            champions,
            aliases,
            groups,
        })
    }
}
