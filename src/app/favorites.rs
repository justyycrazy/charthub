//! 收藏：按完整 TapeHub 查询配置收藏、恢复与持久化。

use std::path::PathBuf;

use crate::app::{ChartHubApp, ConfigFile, NavMode, TAPEHUB_FEEDS};
use crate::model::favorite::{FavoriteItem, FavoriteStore};
use crate::model::market::{AssetType, MarketSegment, SourceId};
use crate::model::settings::{self, Loaded};
use crate::state::{DEFAULT_TAPEHUB_FEED, DraftConfig, ToastKind};

pub(crate) fn load_favorites(path: Option<&std::path::Path>) -> Loaded<FavoriteStore> {
    let Some(path) = path else {
        return Loaded::new(FavoriteStore::with_defaults());
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<FavoriteStore>(
            text.strip_prefix('\u{feff}').unwrap_or(&text),
        ) {
            Ok(store) if store.version == crate::model::favorite::FAVORITE_STORE_VERSION => {
                Loaded::new(store)
            }
            Ok(_) => Loaded::recovered(
                FavoriteStore::with_defaults(),
                "收藏版本不受支持，已回退到默认收藏".to_owned(),
            ),
            Err(_) => Loaded::recovered(
                FavoriteStore::with_defaults(),
                "收藏文件损坏，已回退到默认收藏".to_owned(),
            ),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Loaded::new(FavoriteStore::with_defaults())
        }
        Err(error) => Loaded::recovered(
            FavoriteStore::with_defaults(),
            format!(
                "收藏文件读取失败，已回退到默认收藏（{}；{error}）",
                path.display()
            ),
        ),
    }
}

impl ChartHubApp {
    // ------------------------------------------------------------------
    // 收藏
    // ------------------------------------------------------------------

    pub fn toggle_favorite_current(&mut self) {
        let Some(applied) = self.tabs[self.active].applied.clone() else {
            self.push_toast(ToastKind::Info, "当前标签尚未应用配置", None);
            return;
        };
        if applied.source != SourceId::TapeHub {
            self.push_toast(ToastKind::Info, "本地文件不支持收藏", None);
            return;
        }
        let (Some(asset), Some(exchange)) = (applied.asset_type, applied.exchange) else {
            self.push_toast(ToastKind::Error, "收藏配置不完整", None);
            return;
        };
        let date =
            |date: Option<chrono::NaiveDate>| date.map(|date| date.format("%Y-%m-%d").to_string());
        let favorite = FavoriteItem {
            instrument: applied.display_code.clone(),
            provider: applied.provider.clone(),
            feed: applied
                .requested_provider
                .clone()
                .unwrap_or_else(|| DEFAULT_TAPEHUB_FEED.to_owned()),
            asset,
            segment: applied.segment,
            exchange,
            interval: applied.interval,
            date_from: date(applied.date_from),
            date_to: date(applied.date_to),
        };
        let describe = applied.name;
        if self.favorites.toggle(favorite) {
            self.push_toast(ToastKind::Success, "已收藏", Some(describe));
        } else {
            self.push_toast(ToastKind::Info, "已取消收藏", Some(describe));
        }
        self.persist_favorites();
    }

    pub fn remove_favorite(&mut self, fav: &FavoriteItem) {
        let describe = fav.instrument.clone();
        self.favorites.remove(fav);
        self.persist_favorites();
        self.push_toast(ToastKind::Info, "已删除收藏", Some(describe));
    }

    /// 切换资产保留代码，只重置下级选择；无分段的资产直接使用 GLOBAL。
    pub fn select_data_asset(&mut self, asset: AssetType) {
        self.tabs[self.active].draft.select_asset(asset);
        self.clear_instrument_candidates();
    }

    /// 选择市场分段后，交易所仍需用户显式选择。
    pub fn select_segment(&mut self, segment: MarketSegment) {
        let tab = &mut self.tabs[self.active];
        if tab.draft.segment == Some(segment) {
            return;
        }
        tab.draft.segment = Some(segment);
        tab.draft.exchange = None;
        self.clear_instrument_candidates();
    }

    pub(super) fn favorite_feed(fav: &FavoriteItem) -> Result<&'static str, String> {
        TAPEHUB_FEEDS
            .iter()
            .copied()
            .find(|feed| feed.eq_ignore_ascii_case(&fav.feed))
            .ok_or_else(|| fav.feed.clone())
    }

    pub fn load_favorite(&mut self, fav: &FavoriteItem) {
        let Some(symbol) = fav.symbol().map(str::to_owned) else {
            self.push_toast(ToastKind::Error, "收藏标准代码无效", None);
            return;
        };
        let (date_from, date_to) = match fav.date_range() {
            Ok(dates) => dates,
            Err(message) => {
                self.push_toast(ToastKind::Error, "收藏日期无效", Some(message));
                return;
            }
        };
        let feed = match Self::favorite_feed(fav) {
            Ok(feed) => feed,
            Err(feed) => {
                self.push_toast(ToastKind::Error, "收藏数据源不受支持", Some(feed));
                return;
            }
        };

        let tab_id = self.tabs[self.active].id;
        self.cancel_tab_network_jobs(tab_id);
        self.instrument_results.remove(&tab_id);
        let chart_type = self.tabs[self.active].draft.chart_type;
        let mut draft = DraftConfig::new();
        draft.feed = feed.to_owned();
        draft.chart_type = chart_type;
        draft.asset_type = Some(fav.asset);
        draft.segment = fav.segment;
        draft.exchange = Some(fav.exchange);
        draft.set_code(&symbol);
        draft.interval = Some(fav.interval);
        draft.date_from = date_from;
        draft.date_to = date_to;
        let tab = &mut self.tabs[self.active];
        tab.draft = draft;
        tab.market_request = None;
        tab.instrument_request = None;
        tab.csv_request = None;
        self.nav = NavMode::Charts;
        self.panel_collapsed = false;
        let _ = self.apply_config();
    }

    pub(super) fn persist_favorites(&mut self) {
        let Some(path) = self.favorites_path.clone() else {
            return;
        };
        let result = serde_json::to_string_pretty(&self.favorites)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                settings::write_config_file(&path, &text, self.favorites_backup_pending.into())
            });
        match result {
            Ok(backup) => self.config_file_written(backup, ConfigFile::Favorites),
            Err(e) => self.push_toast(ToastKind::Error, "收藏保存失败", Some(e)),
        }
    }

    /// 配置文件写入成功的收尾：解除待备份状态；这次真的做了备份时，提示旧数据去了哪里。
    /// 写入失败时不走到这里，待备份状态和（设置的）签名保持不变，下一次保存会重试。
    pub(super) fn config_file_written(&mut self, backup: Option<PathBuf>, file: ConfigFile) {
        match file {
            ConfigFile::Settings => self.settings_backup_pending = false,
            ConfigFile::Favorites => self.favorites_backup_pending = false,
        }
        if let Some(backup) = backup {
            let (title, what) = match file {
                ConfigFile::Settings => ("原设置已备份", "设置文件"),
                ConfigFile::Favorites => ("原收藏已备份", "收藏文件"),
            };
            self.push_toast(
                ToastKind::Info,
                title,
                Some(format!(
                    "启动时未能加载的{what}已改名保存到 {}",
                    backup.display()
                )),
            );
        }
    }
}
