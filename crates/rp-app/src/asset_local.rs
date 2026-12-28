//! 图标类型 + ID 的本地直读/补写缓存。
//!
//! 先读本版缓存，再用内置图标。缺图时继续尝试旧缓存和客户端。
//! 不把内置图标复制到用户目录，玩家头像始终按需获取。

use std::path::PathBuf;

/// 图标类型（目录名与旧版 game-assets/lcu 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Champion,
    Profile,
    Item,
    Spell,
    Perk,
    Augment,
}

impl Kind {
    pub fn dir(self) -> &'static str {
        match self {
            Self::Champion => "champion",
            Self::Profile => "profile",
            Self::Item => "item",
            Self::Spell => "spell",
            Self::Perk => "perk",
            Self::Augment => "augment",
        }
    }

    /// 旧版缓存常见扩展名顺序（profile 为 jpg）。
    pub fn ext_candidates(self) -> &'static [&'static str] {
        match self {
            Self::Profile => &["jpg", "png", "jpeg", "webp"],
            _ => &["png", "jpg", "jpeg", "webp"],
        }
    }

    /// 本机缺图时用于下载的 LCU 路径；perk/augment 路径来自目录，无法仅凭 ID 构造。
    pub fn download_path(self, id: i64) -> Option<String> {
        let path = match self {
            Self::Champion => format!("/lol-game-data/assets/v1/champion-icons/{id}.png"),
            Self::Profile => format!("/lol-game-data/assets/v1/profile-icons/{id}.jpg"),
            Self::Item => format!("/lol-game-data/assets/v1/items/{id}.png"),
            Self::Spell => format!("/lol-game-data/assets/v1/summoner-spells/{id}.png"),
            Self::Perk | Self::Augment => return None,
        };
        Some(path)
    }

    pub fn preferred_ext(self) -> &'static str {
        match self {
            Self::Profile => "jpg",
            _ => "png",
        }
    }
}

/// Rust 自有缓存根：RANKPEEK_ASSET_CACHE_ROOT 覆盖，默认 %LOCALAPPDATA%/RankPeek-Rust/asset-cache。
pub fn rust_root() -> Option<PathBuf> {
    if let Ok(root) = std::env::var("RANKPEEK_ASSET_CACHE_ROOT") {
        return Some(PathBuf::from(root));
    }
    Some(crate::settings_store::ui_data_root().join("asset-cache"))
}

/// 旧版只读图标缓存根。
pub fn legacy_root() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|root| {
        PathBuf::from(root)
            .join("RankPeek")
            .join("game-assets")
            .join("lcu")
    })
}

/// 类型+ID 在缓存中的稳定键（同类型+ID 在途去重、纹理缓存共用）。
pub fn key(kind: Kind, id: i64) -> String {
    format!("id://{}/{id}", kind.dir())
}

/// 解析 id://<kind>/<id>。
pub fn parse_key(path: &str) -> Option<(Kind, i64)> {
    let rest = path.strip_prefix("id://")?;
    let (dir, id) = rest.split_once('/')?;
    let kind = match dir {
        "champion" => Kind::Champion,
        "profile" => Kind::Profile,
        "item" => Kind::Item,
        "spell" => Kind::Spell,
        "perk" => Kind::Perk,
        "augment" => Kind::Augment,
        _ => return None,
    };
    Some((kind, id.parse().ok()?))
}

/// 后台请求串：base key + 可选下载长路径（hex 编码，避免 query 转义）。
pub fn request(kind: Kind, id: i64, download: Option<&str>) -> String {
    let base = key(kind, id);
    match download {
        Some(path) if !path.is_empty() => {
            let hex: String = path.bytes().map(|byte| format!("{byte:02x}")).collect();
            format!("{base}?dl={hex}")
        }
        _ => base,
    }
}

/// 解析请求串；返回 (类型, ID, 可选下载路径)。
pub fn parse_request(path: &str) -> Option<(Kind, i64, Option<String>)> {
    let (base, query) = path
        .split_once('?')
        .map_or((path, None), |(b, q)| (b, Some(q)));
    let (kind, id) = parse_key(base)?;
    let download = query.and_then(|query| {
        let hex = query.strip_prefix("dl=")?;
        if hex.len() % 2 != 0 {
            return None;
        }
        let bytes: Option<Vec<u8>> = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).ok())
            .collect();
        String::from_utf8(bytes?).ok()
    });
    Some((kind, id, download))
}

/// 请求串对应的缓存 key（去掉 ?dl=）。
pub fn base_key(path: &str) -> &str {
    path.split_once('?').map_or(path, |(base, _)| base)
}

fn read_cache<T>(
    root: &std::path::Path,
    kind: Kind,
    id: i64,
    decode: &impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    let dir = root.join(kind.dir());
    kind.ext_candidates().iter().find_map(|ext| {
        let bytes = std::fs::read(dir.join(format!("{id}.{ext}"))).ok()?;
        decode(&bytes)
    })
}

/// Decode each candidate at most once. Corrupt disk entries may fall through.
pub fn lookup_with<T>(kind: Kind, id: i64, decode: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
    let id32 = u32::try_from(id).ok()?;
    rust_root()
        .and_then(|root| read_cache(&root, kind, id, &decode))
        .or_else(|| rp_recommend::icons::get(kind.dir(), id32).and_then(&decode))
        .or_else(|| legacy_root().and_then(|root| read_cache(&root, kind, id, &decode)))
}

pub fn lookup(kind: Kind, id: i64) -> Option<Vec<u8>> {
    lookup_with(kind, id, |bytes| {
        (!bytes.is_empty()).then(|| bytes.to_vec())
    })
}

/// 后台补图成功：只写 Rust 自有缓存，旧目录绝不动。
pub fn write(kind: Kind, id: i64, bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let Some(root) = rust_root() else {
        return false;
    };
    let dir = root.join(kind.dir());
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    std::fs::write(dir.join(format!("{id}.{}", kind.preferred_ext())), bytes).is_ok()
}

/// 普通长路径（catalog 生成）→ 类型+ID；成功字节顺带补写 Rust 自有缓存。
pub fn cache_from_download_path(path: &str, bytes: &[u8]) -> bool {
    let lower = path.to_ascii_lowercase();
    let kind = if lower.contains("/champion-icons/") {
        Kind::Champion
    } else if lower.contains("/profile-icons/") {
        Kind::Profile
    } else if lower.contains("/items/") {
        Kind::Item
    } else if lower.contains("/summoner-spells/") {
        Kind::Spell
    } else {
        return false;
    };
    let Some(name) = path.rsplit('/').next() else {
        return false;
    };
    let Some((stem, _)) = name.rsplit_once('.') else {
        return false;
    };
    let Ok(id) = stem.parse::<i64>() else {
        return false;
    };
    write(kind, id, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_round_trip_and_download_paths() {
        assert_eq!(key(Kind::Item, 1001), "id://item/1001");
        assert_eq!(parse_key("id://item/1001"), Some((Kind::Item, 1001)));
        assert_eq!(
            Kind::Item.download_path(1001).as_deref(),
            Some("/lol-game-data/assets/v1/items/1001.png")
        );
        assert_eq!(
            Kind::Spell.download_path(4).as_deref(),
            Some("/lol-game-data/assets/v1/summoner-spells/4.png")
        );
        assert!(parse_key("/lol-game-data/assets/v1/items/1001.png").is_none());
    }

    #[test]
    #[ignore = "本机旧版只读缓存验收；需 %APPDATA%/RankPeek/game-assets/lcu"]
    fn direct_id_samples_hit_local_disk() {
        for (kind, id) in [(Kind::Item, 1001), (Kind::Item, 3153), (Kind::Spell, 4)] {
            let bytes = read_cache(&legacy_root().unwrap(), kind, id, &|b| Some(b.to_vec()))
                .unwrap_or_else(|| panic!("local miss {:?}/{id}", kind));
            assert!(!bytes.is_empty(), "empty {:?}/{id}", kind);
        }
    }
}
