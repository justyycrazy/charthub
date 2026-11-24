//! TapeHub 查询收藏；本地文件不支持收藏。

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::model::market::{AssetType, Exchange, IntervalId, MarketSegment};

pub const FAVORITE_STORE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteItem {
    pub instrument: String,
    /// 已应用图表状态栏显示的 Provider（可能包含 variant）。
    pub provider: String,
    /// 发起查询时选择的 TapeHub 通道。
    pub feed: String,
    pub asset: AssetType,
    pub segment: Option<MarketSegment>,
    pub exchange: Exchange,
    pub interval: IntervalId,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
}

impl FavoriteItem {
    pub fn symbol(&self) -> Option<&str> {
        self.instrument
            .splitn(3, '-')
            .nth(2)
            .filter(|symbol| !symbol.is_empty())
    }

    pub fn date_range_label(&self) -> String {
        format!(
            "{} ~ {}",
            self.date_from.as_deref().unwrap_or("不限"),
            self.date_to.as_deref().unwrap_or("不限")
        )
    }

    pub fn date_range(&self) -> Result<(Option<NaiveDate>, Option<NaiveDate>), String> {
        fn parse(value: Option<&str>) -> Result<Option<NaiveDate>, String> {
            value
                .map(|value| {
                    NaiveDate::parse_from_str(value, "%Y-%m-%d")
                        .map_err(|_| format!("无效收藏日期：{value}"))
                })
                .transpose()
        }
        Ok((
            parse(self.date_from.as_deref())?,
            parse(self.date_to.as_deref())?,
        ))
    }

    fn same_identity(&self, other: &Self) -> bool {
        self.instrument == other.instrument
            && self.interval == other.interval
            && self.date_from == other.date_from
            && self.date_to == other.date_to
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteStore {
    #[serde(default = "favorite_version")]
    pub version: u32,
    #[serde(default)]
    pub items: Vec<FavoriteItem>,
}

const fn favorite_version() -> u32 {
    FAVORITE_STORE_VERSION
}

impl Default for FavoriteStore {
    fn default() -> Self {
        Self {
            version: FAVORITE_STORE_VERSION,
            items: Vec::new(),
        }
    }
}

impl FavoriteStore {
    pub fn with_defaults() -> Self {
        Self {
            version: FAVORITE_STORE_VERSION,
            items: vec![
                FavoriteItem {
                    instrument: "CN-SSE-600519".to_owned(),
                    provider: "akshare".to_owned(),
                    feed: "auto".to_owned(),
                    asset: AssetType::Stock,
                    segment: Some(MarketSegment::CnStock),
                    exchange: Exchange::Sse,
                    interval: IntervalId::D1,
                    date_from: Some("2025-11-24".to_owned()),
                    date_to: Some("2026-11-24".to_owned()),
                },
                FavoriteItem {
                    instrument: "GLOBAL-CRYPTO-BTCUSD".to_owned(),
                    provider: "tiingo".to_owned(),
                    feed: "auto".to_owned(),
                    asset: AssetType::Crypto,
                    segment: None,
                    exchange: Exchange::Global,
                    interval: IntervalId::D1,
                    date_from: Some("2025-11-24".to_owned()),
                    date_to: Some("2026-11-24".to_owned()),
                },
                FavoriteItem {
                    instrument: "CN-SHFE-AU".to_owned(),
                    provider: "tqsdk".to_owned(),
                    feed: "auto".to_owned(),
                    asset: AssetType::Commodity,
                    segment: Some(MarketSegment::CnMain),
                    exchange: Exchange::Shfe,
                    interval: IntervalId::D1,
                    date_from: Some("2025-11-24".to_owned()),
                    date_to: Some("2026-11-24".to_owned()),
                },
            ],
        }
    }

    pub fn contains(
        &self,
        instrument: &str,
        interval: IntervalId,
        date_from: Option<NaiveDate>,
        date_to: Option<NaiveDate>,
    ) -> bool {
        let date_from = date_from.map(|date| date.format("%Y-%m-%d").to_string());
        let date_to = date_to.map(|date| date.format("%Y-%m-%d").to_string());
        self.items.iter().any(|item| {
            item.instrument == instrument
                && item.interval == interval
                && item.date_from == date_from
                && item.date_to == date_to
        })
    }

    pub fn toggle(&mut self, favorite: FavoriteItem) -> bool {
        if let Some(position) = self
            .items
            .iter()
            .position(|item| item.same_identity(&favorite))
        {
            self.items.remove(position);
            false
        } else {
            self.items.push(favorite);
            true
        }
    }

    pub fn remove(&mut self, favorite: &FavoriteItem) {
        self.items.retain(|item| !item.same_identity(favorite));
    }

    pub fn filtered(&self, query: &str) -> Vec<&FavoriteItem> {
        let query = query.trim().to_lowercase();
        self.items
            .iter()
            .filter(|item| query.is_empty() || item.instrument.to_lowercase().contains(&query))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(instrument: &str, interval: IntervalId, from: &str, to: &str) -> FavoriteItem {
        FavoriteItem {
            instrument: instrument.to_owned(),
            provider: "akshare".to_owned(),
            feed: "auto".to_owned(),
            asset: AssetType::Stock,
            segment: Some(MarketSegment::CnStock),
            exchange: Exchange::Sse,
            interval,
            date_from: Some(from.to_owned()),
            date_to: Some(to.to_owned()),
        }
    }

    #[test]
    fn favorites_use_instrument_interval_and_dates_as_identity() {
        let mut store = FavoriteStore::default();
        let base = sample("CN-SSE-000001", IntervalId::M15, "2026-10-24", "2026-11-24");
        assert!(store.toggle(base.clone()));
        assert!(store.toggle(sample(
            "CN-SSE-000001",
            IntervalId::D1,
            "2026-10-24",
            "2026-11-24"
        )));
        assert!(store.toggle(sample(
            "CN-SSE-000001",
            IntervalId::M15,
            "2026-09-24",
            "2026-11-24"
        )));
        assert!(store.toggle(sample(
            "CN-SSE-000001",
            IntervalId::M15,
            "2026-10-24",
            "2026-11-23"
        )));
        assert_eq!(store.items.len(), 4);
        assert!(store.contains(
            &base.instrument,
            base.interval,
            Some(NaiveDate::from_ymd_opt(2026, 10, 24).unwrap()),
            Some(NaiveDate::from_ymd_opt(2026, 11, 24).unwrap()),
        ));
        assert!(!store.toggle(base));
        assert_eq!(store.items.len(), 3);
    }

    #[test]
    fn removing_one_favorite_does_not_affect_other_date_ranges() {
        let mut store = FavoriteStore::default();
        let first = sample("CN-SSE-000001", IntervalId::D1, "2026-01-01", "2026-06-30");
        let second = sample("CN-SSE-000001", IntervalId::D1, "2026-07-01", "2026-11-24");
        store.toggle(first.clone());
        store.toggle(second.clone());
        store.remove(&first);
        assert_eq!(store.items, vec![second]);
    }

    #[test]
    fn search_only_matches_instrument() {
        let store = FavoriteStore::with_defaults();
        assert_eq!(store.filtered("600519").len(), 1);
        assert_eq!(store.filtered("crypto").len(), 1);
        assert_eq!(store.filtered("global").len(), 1);
        assert_eq!(store.filtered("2025-11-24").len(), 0);
        assert_eq!(store.filtered("d1").len(), 0);
        assert_eq!(store.filtered("akshare").len(), 0);
        assert_eq!(store.filtered("茅台").len(), 0);
        assert_eq!(store.filtered("").len(), 3);
    }

    #[test]
    fn serialization_stays_version_one_with_complete_query_fields() {
        let store = FavoriteStore::with_defaults();
        let json = serde_json::to_string(&store).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["items"][0]["interval"], "d1");
        assert_eq!(value["items"][0]["asset"], "stock");
        assert_eq!(value["items"][0]["segment"], "cn_stock");
        assert_eq!(value["items"][0]["exchange"], "sse");
        assert_eq!(value["items"][0]["provider"], "akshare");
        assert_eq!(value["items"][0]["feed"], "auto");
        assert!(value["items"][0].get("source").is_none());
        assert!(value["items"][0].get("symbol").is_none());
        let restored: FavoriteStore = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, store);
    }

    #[test]
    fn dates_roundtrip_and_invalid_dates_are_rejected() {
        let favorite = sample("CN-SSE-000001", IntervalId::D1, "2026-01-01", "2026-06-30");
        assert_eq!(favorite.date_range_label(), "2026-01-01 ~ 2026-06-30");
        assert_eq!(
            favorite.date_range().unwrap(),
            (
                NaiveDate::from_ymd_opt(2026, 1, 1),
                NaiveDate::from_ymd_opt(2026, 6, 30),
            )
        );
        let mut invalid = favorite;
        invalid.date_from = Some("2026/01/01".to_owned());
        assert!(invalid.date_range().is_err());
    }
}
