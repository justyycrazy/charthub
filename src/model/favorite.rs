//! 收藏模型：按 `source + instrument_id` 唯一（按品种收藏，不区分图表类型）。

use serde::{Deserialize, Serialize};

use crate::model::market::SourceId;

/// 收藏条目。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FavoriteChart {
    pub source: SourceId,
    pub instrument_id: String,
}

impl FavoriteChart {
    pub fn new(source: SourceId, instrument_id: &str) -> Self {
        Self {
            source,
            instrument_id: instrument_id.to_owned(),
        }
    }
}

/// 收藏存储（持久化为 JSON）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FavoriteStore {
    #[serde(default)]
    pub items: Vec<FavoriteChart>,
}

impl FavoriteStore {
    /// 应用默认收藏：贵州茅台、比特币、黄金主力。
    pub fn with_defaults() -> Self {
        Self {
            items: vec![
                FavoriteChart::new(SourceId::TapeHub, "600519"),
                FavoriteChart::new(SourceId::TapeHub, "BTCUSDT"),
                FavoriteChart::new(SourceId::TapeHub, "AU9999"),
            ],
        }
    }

    /// 空存储（清空收藏后使用）。
    pub fn empty() -> Self {
        Self { items: Vec::new() }
    }

    pub fn contains(&self, fav: &FavoriteChart) -> bool {
        self.items.contains(fav)
    }

    /// 切换收藏状态，返回切换后的状态（true = 已收藏）。
    pub fn toggle(&mut self, fav: FavoriteChart) -> bool {
        if let Some(pos) = self.items.iter().position(|f| f == &fav) {
            self.items.remove(pos);
            false
        } else {
            self.items.push(fav);
            true
        }
    }

    pub fn remove(&mut self, fav: &FavoriteChart) {
        self.items.retain(|f| f != fav);
    }

    /// 全部条目，并按搜索词过滤（匹配品种代码或解析后的名称）。
    pub fn filtered(&self, query: &str) -> Vec<&FavoriteChart> {
        let q = query.trim().to_lowercase();
        self.items
            .iter()
            .filter(|f| {
                if q.is_empty() {
                    true
                } else {
                    let id_match = f.instrument_id.to_lowercase().contains(&q);
                    let name_match = resolved_display_name(f).to_lowercase().contains(&q);
                    id_match || name_match
                }
            })
            .collect()
    }
}

/// 解析收藏条目的显示名称（未命中内置品种时退回 Mock 命名）。
fn resolved_display_name(fav: &FavoriteChart) -> String {
    let asset = crate::data::mock_tapehub::MockTapeHub::asset_of(&fav.instrument_id)
        .unwrap_or(crate::model::market::AssetType::Stock);
    crate::data::mock_tapehub::MockTapeHub::instrument_info(asset, &fav.instrument_id).name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_are_unique_per_instrument() {
        let mut store = FavoriteStore::empty();
        let btc = FavoriteChart::new(SourceId::TapeHub, "BTCUSDT");
        assert!(store.toggle(btc.clone()));
        // 同一品种重复收藏会被切换为取消。
        assert!(!store.toggle(btc.clone()));
        assert!(!store.contains(&btc));

        let moutai = FavoriteChart::new(SourceId::TapeHub, "600519");
        assert!(store.toggle(moutai.clone()));
        assert_eq!(store.items.len(), 1);
    }

    #[test]
    fn removing_one_favorite_does_not_affect_others() {
        let mut store = FavoriteStore::with_defaults();
        let btc = FavoriteChart::new(SourceId::TapeHub, "BTCUSDT");
        store.remove(&btc);
        assert!(!store.contains(&btc));
        // 其他品种不受影响。
        assert_eq!(store.items.len(), 2);
        let moutai = FavoriteChart::new(SourceId::TapeHub, "600519");
        let gold = FavoriteChart::new(SourceId::TapeHub, "AU9999");
        assert!(store.contains(&moutai));
        assert!(store.contains(&gold));
    }

    #[test]
    fn toggle_roundtrip() {
        let mut store = FavoriteStore::empty();
        let fav = FavoriteChart::new(SourceId::LocalCsv, "data");
        assert!(store.toggle(fav.clone()));
        assert!(!store.toggle(fav.clone()));
        assert!(store.items.is_empty());
    }

    #[test]
    fn search_filters_by_code_or_name() {
        let store = FavoriteStore::with_defaults();
        assert_eq!(store.filtered("茅台").len(), 1);
        assert_eq!(store.filtered("600519").len(), 1);
        assert_eq!(store.filtered("btc").len(), 1);
        // 空查询返回全部条目。
        assert_eq!(store.filtered("").len(), 3);
    }

    #[test]
    fn serialization_roundtrip() {
        let store = FavoriteStore::with_defaults();
        let json = serde_json::to_string(&store).expect("序列化失败");
        let restored: FavoriteStore = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored.items, store.items);
    }
}
