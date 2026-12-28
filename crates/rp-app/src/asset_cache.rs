//! 异步游戏素材缓存（英雄头像/召唤师技能/装备/符文等）。
//!
//! 流程：页面调用 get_or_request(ctx, path) → 未命中时登记请求并返回 None（先画骨架）；
//! App 每帧把 take_requests() 交给数据源后台线程（LcuSource → watcher.fetch_game_asset），
//! 结果经 on_result() 解码成 ColorImage 缓存；下一帧 get_or_request 上传纹理并返回。
//!
//! 约束：LRU 最多 300 条、单张 ≤ 4MB、总字节上限 24MB；失败条目 10 秒后允许重试。

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

/// 最大缓存条目数。
const MAX_ENTRIES: usize = 320;
/// 单张素材最大字节数（4MB）。
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// 总字节上限（24MB）。
const MAX_TOTAL_BYTES: usize = 24 * 1024 * 1024;
/// 失败后重试间隔。
const RETRY_AFTER: Duration = Duration::from_secs(3);

/// 单条素材状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryState {
    /// 已请求，等待后台返回。
    Pending,
    /// 已解码，等待/已上传纹理。
    Ready,
    /// 读取或解码失败。
    Failed,
}

struct Entry {
    image: Option<ColorImage>,
    texture: Option<TextureHandle>,
    bytes: usize,
    state: EntryState,
    requested_at: Instant,
}

/// 异步素材缓存（App 持有）。
pub struct AssetCache {
    entries: HashMap<String, Entry>,
    /// LRU 顺序：front = 最近最少使用。
    order: VecDeque<String>,
    requests: Vec<String>,
    total_bytes: usize,
}

impl Default for AssetCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AssetCache {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            requests: Vec::new(),
            total_bytes: 0,
        }
    }

    /// 取纹理；未缓存则登记后台请求并返回 None（调用方先画骨架/占位）。
    ///
    /// 返回 Some 时纹理可直接绘制；同一路径重复调用不会重复请求。
    pub fn get_or_request(&mut self, ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
        if self.entries.contains_key(path) {
            if let Some(entry) = self.entries.get_mut(path) {
                // 失败条目保留首次失败时间，3s 后可重试；每帧刷新会导致永不重试。
                if entry.state != EntryState::Failed {
                    entry.requested_at = Instant::now();
                }
            }
            if let Some(texture) = self
                .entries
                .get(path)
                .and_then(|entry| entry.texture.clone())
            {
                self.touch(path);
                return Some(texture);
            }
            let image = self
                .entries
                .get_mut(path)
                .and_then(|entry| entry.image.take());
            if let Some(image) = image {
                let texture = ctx.load_texture(path.to_owned(), image, TextureOptions::LINEAR);
                if let Some(entry) = self.entries.get_mut(path) {
                    entry.texture = Some(texture.clone());
                    entry.state = EntryState::Ready;
                }
                self.touch(path);
                return Some(texture);
            }
            let retry = match self.entries.get_mut(path) {
                Some(entry)
                    if entry.state == EntryState::Failed
                        && entry.requested_at.elapsed() > RETRY_AFTER =>
                {
                    entry.state = EntryState::Pending;
                    entry.requested_at = Instant::now();
                    true
                }
                _ => false,
            };
            if retry {
                self.requests.push(path.to_owned());
            }
            return None;
        }
        self.entries.insert(
            path.to_owned(),
            Entry {
                image: None,
                texture: None,
                bytes: 0,
                state: EntryState::Pending,
                requested_at: Instant::now(),
            },
        );
        self.order.push_back(path.to_owned());
        self.requests.push(path.to_owned());
        self.evict_if_needed();
        None
    }

    /// 取走待发送的后台请求（App 交给数据源）。
    pub fn take_requests(&mut self) -> Vec<String> {
        std::mem::take(&mut self.requests)
    }

    /// 后台结果到达：解码并缓存；失败标记（下次调用可重试）。
    pub fn on_result(&mut self, path: &str, bytes: Option<Vec<u8>>) {
        let Some(entry) = self.entries.get_mut(path) else {
            return;
        };
        let Some(bytes) = bytes else {
            entry.state = EntryState::Failed;
            return;
        };
        if bytes.len() > MAX_IMAGE_BYTES {
            entry.state = EntryState::Failed;
            return;
        }
        match crate::assets::decode_avatar(&bytes) {
            Some(image) => {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes) + bytes.len();
                entry.bytes = bytes.len();
                entry.image = Some(image);
                entry.state = EntryState::Ready;
            }
            None => entry.state = EntryState::Failed,
        }
    }

    /// 类型+ID 同步直读：本地命中当帧返回纹理；本机缺图才登记后台请求。
    /// fallback 为 catalog 映射出的 LCU 长路径（items.json/summoner-spells.json/perks.json 的 iconPath）。
    /// 返回 None 表示缺图/等待中；无 fallback 且本机无缓存时不发请求（避免 404 直路径）。
    pub fn get_by_id_with(
        &mut self,
        ctx: &egui::Context,
        kind: crate::asset_local::Kind,
        id: i64,
        fallback: Option<&str>,
    ) -> Option<TextureHandle> {
        if id <= 0 {
            return None;
        }
        let key = crate::asset_local::key(kind, id);
        if !self.entries.contains_key(&key) {
            if let Some((image, size)) = crate::asset_local::lookup_with(kind, id, |bytes| {
                if bytes.len() > MAX_IMAGE_BYTES {
                    return None;
                }
                crate::assets::decode_avatar(bytes).map(|image| (image, bytes.len()))
            }) {
                self.total_bytes += size;
                self.entries.insert(
                    key.clone(),
                    Entry {
                        image: Some(image),
                        texture: None,
                        bytes: size,
                        state: EntryState::Ready,
                        requested_at: Instant::now(),
                    },
                );
                self.order.push_back(key.clone());
                self.evict_if_needed();
            }
        }
        if let Some(entry) = self.entries.get_mut(&key) {
            // 本机缺图且已失败：拿到 catalog fallback 后允许立即用正确长路径重试。
            if entry.state == EntryState::Failed {
                if let Some(download) = fallback {
                    entry.state = EntryState::Pending;
                    entry.requested_at = Instant::now();
                    self.requests
                        .push(crate::asset_local::request(kind, id, Some(download)));
                }
            }
            return self.get_or_request(ctx, &key);
        }
        let direct = kind.download_path(id);
        let download = fallback.or(direct.as_deref());
        let download = download?;
        self.entries.insert(
            key.clone(),
            Entry {
                image: None,
                texture: None,
                bytes: 0,
                state: EntryState::Pending,
                requested_at: Instant::now(),
            },
        );
        self.order.push_back(key.clone());
        self.requests
            .push(crate::asset_local::request(kind, id, Some(download)));
        self.evict_if_needed();
        None
    }

    /// 兼容入口：直接 ID 查询（champion/profile 有默认下载路径；item/spell/perk 缺图需 fallback）。
    pub fn get_by_id(
        &mut self,
        ctx: &egui::Context,
        kind: crate::asset_local::Kind,
        id: i64,
    ) -> Option<TextureHandle> {
        self.get_by_id_with(ctx, kind, id, None)
    }

    /// 是否有页面正在等待该路径（用于与账号头像请求区分）。
    pub fn is_pending(&self, path: &str) -> bool {
        self.entries
            .get(path)
            .map(|entry| entry.state == EntryState::Pending)
            .unwrap_or(false)
    }

    /// 当前缓存条目数（测试/日志用）。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 未连接时把请求放回队列（不丢弃、不标记失败）。
    pub fn requeue(&mut self, paths: Vec<String>) {
        for path in paths {
            if let Some(entry) = self.entries.get_mut(&path) {
                if entry.state == EntryState::Pending {
                    entry.requested_at = Instant::now();
                }
            }
            self.requests.push(path);
        }
    }

    fn touch(&mut self, path: &str) {
        if let Some(position) = self.order.iter().position(|item| item == path) {
            self.order.remove(position);
        }
        self.order.push_back(path.to_owned());
    }

    fn evict_if_needed(&mut self) {
        while self.entries.len() > MAX_ENTRIES || self.total_bytes > MAX_TOTAL_BYTES {
            // 绝不淘汰 Pending：结果晚到后 on_result 找不到条目会直接丢图。
            let Some(oldest) = self
                .order
                .iter()
                .find(|path| {
                    self.entries
                        .get(*path)
                        .is_some_and(|entry| entry.state != EntryState::Pending)
                })
                .cloned()
            else {
                break;
            };
            if let Some(position) = self.order.iter().position(|path| *path == oldest) {
                self.order.remove(position);
            }
            if let Some(entry) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_icons_need_no_client_or_catalog() {
        use crate::asset_local::Kind::*;
        let ctx = egui::Context::default();
        let mut cache = AssetCache::new();
        for (kind, id) in [
            (Champion, 22),
            (Item, 3599),
            (Item, 3600),
            (Item, 4004),
            (Perk, 8000),
            (Perk, 8005),
            (Spell, 4),
            (Augment, 2087),
        ] {
            let icon = cache.get_by_id(&ctx, kind, id).expect("missing icon");
            assert_eq!(icon.id(), cache.get_by_id(&ctx, kind, id).unwrap().id());
        }
        assert!(cache.take_requests().is_empty());
        assert!(cache.total_bytes > 0);
        let path = "/lol-game-data/assets/future.png";
        assert!(cache
            .get_by_id_with(&ctx, Item, 99999999, Some(path))
            .is_none());
        assert_eq!(
            cache.take_requests(),
            [crate::asset_local::request(Item, 99999999, Some(path))]
        );
    }

    #[test]
    fn pending_request_is_deduplicated() {
        let ctx = egui::Context::default();
        let mut cache = AssetCache::new();
        let path = "/lol-game-data/assets/v1/champion-icons/1.png";
        assert!(cache.get_or_request(&ctx, path).is_none());
        assert_eq!(cache.take_requests(), vec![path.to_owned()]);
        assert!(cache.get_or_request(&ctx, path).is_none());
        assert!(cache.take_requests().is_empty());
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn failed_result_allows_retry_window() {
        let ctx = egui::Context::default();
        let mut cache = AssetCache::new();
        let path = "/lol-game-data/assets/v1/champion-icons/2.png";
        let _ = cache.get_or_request(&ctx, path);
        cache.take_requests();
        cache.on_result(path, None);
        assert!(cache.get_or_request(&ctx, path).is_none());
        assert!(cache.take_requests().is_empty());
    }

    #[test]
    fn pending_entries_survive_capacity_pressure() {
        let ctx = egui::Context::default();
        let mut cache = AssetCache::new();
        for index in 0..(MAX_ENTRIES + 40) {
            let path = format!("/lol-game-data/assets/v1/items/{index}.png");
            assert!(cache.get_or_request(&ctx, &path).is_none());
        }
        // Pending 不淘汰：允许暂时超出条目上限，避免结果晚到后丢图。
        assert!(cache.len() > MAX_ENTRIES);
        let failed = "/lol-game-data/assets/v1/items/0.png";
        cache.on_result(failed, None);
        let fresh = "/lol-game-data/assets/v1/items/fresh.png";
        assert!(cache.get_or_request(&ctx, fresh).is_none());
        assert!(!cache.is_pending(failed));
    }

    #[test]
    fn lru_caps_entries() {
        let ctx = egui::Context::default();
        let mut cache = AssetCache::new();
        let paths: Vec<String> = (0..(MAX_ENTRIES + 20))
            .map(|index| format!("/lol-game-data/assets/v1/champion-icons/{index}.png"))
            .collect();
        for path in &paths {
            let _ = cache.get_or_request(&ctx, path);
        }
        // Pending 不进淘汰；结果失败后才允许被 LRU 清掉。
        assert!(cache.len() > MAX_ENTRIES);
        for path in &paths {
            cache.on_result(path, None);
        }
        let _ = cache.get_or_request(&ctx, "/lol-game-data/assets/v1/champion-icons/fresh.png");
        assert!(cache.len() <= MAX_ENTRIES);
    }
}
