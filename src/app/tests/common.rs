//! `app` 测试共用的夹具：应用实例、界面驱动、K 线样例与网络任务构造。
//!
//! 生产代码拆到多个文件后，测试原本靠 `use super::*` 继承的类型不再都在 `app` 里；
//! 这里统一导入并转发给各主题测试文件。

use super::super::*;

pub(super) use crate::app::Feedback;
pub(super) use crate::data::tapehub_http::{
    BarsRequest, InstrumentCandidate, TapeHubBars, TapeHubError,
};
pub(super) use crate::model::market::{AssetType, MarketSegment, SourceId};
pub(super) use crate::state::LocalImport;

pub(super) fn test_app() -> ChartHubApp {
    ChartHubApp {
        egui_ctx: egui::Context::default(),
        tabs: vec![
            Tab::new(1, DraftConfig::new()),
            Tab::new(2, DraftConfig::new()),
        ],
        active: 0,
        tab_scroll_x: 0.0,
        tab_view_width: 0.0,
        next_tab_id: 3,
        next_data_id: 1,
        ohlcv_budget_bytes: MAX_OHLCV_BYTES,
        favorites: FavoriteStore::default(),
        favorites_query: String::new(),
        tapehub_status: TapeHubStatus::Offline,
        settings: Settings::default(),
        settings_sig: 0,
        nav: NavMode::Charts,
        panel_collapsed: false,
        settings_open: false,
        focus_settings_btn: false,
        settings_btn_id: None,
        toasts: Vec::new(),
        pf_cache: HashMap::new(),
        pf_cache_order: VecDeque::new(),
        last_pf_error: None,
        dialog: None,
        next_local_import_request_id: 1,
        market_tasks: HashMap::new(),
        next_market_request_id: 1,
        instrument_tasks: HashMap::new(),
        network_queue: VecDeque::new(),
        retiring_network_workers: Vec::new(),
        instrument_results: HashMap::new(),
        next_instrument_request_id: 1,
        tapehub_url_draft: String::new(),
        tapehub_api_key_draft: String::new(),
        tapehub_test: None,
        tapehub_test_notify: false,
        tapehub_api_test: None,
        next_health_poll: None,
        settings_path: None,
        favorites_path: None,
        settings_backup_pending: false,
        favorites_backup_pending: false,
    }
}

pub(super) fn run_chart_config_ui(
    app: &mut ChartHubApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events,
            ..Default::default()
        },
        |ui| chart_config::show(app, ui),
    );
    output.textures_delta.clear();
    output
}

pub(super) fn run_workspace_ui(
    app: &mut ChartHubApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events,
            ..Default::default()
        },
        |ui| workspace::show(app, ui),
    );
    output.textures_delta.clear();
}

pub(super) fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        },
    ]
}

pub(super) fn text_center(
    output: &egui::FullOutput,
    predicate: impl Fn(&str) -> bool,
) -> Option<egui::Pos2> {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if predicate(text.galley.text()) => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        })
}

pub(super) fn local_import(code: &str) -> LocalImport {
    LocalImport {
        filename: format!("{code}.csv"),
        candles: Arc::new(vec![crate::model::market::Candle {
            time: 1_717_372_800,
            open: 10.0,
            high: 11.0,
            low: 9.0,
            close: 10.5,
            volume: Some(100.0),
        }]),
        time_precision: crate::model::market::TimePrecision::DateTime,
        code: code.to_owned(),
        name: None,
        interval: crate::model::market::IntervalId::D1,
    }
}

pub(super) fn apply_local_chart(app: &mut ChartHubApp, tab_id: u64, code: &str) {
    let mut draft = DraftConfig::new();
    draft.local_import = Some(local_import(code));
    let index = app.tabs.iter().position(|tab| tab.id == tab_id).unwrap();
    app.tabs[index].draft = draft.clone();
    apply_local_draft(app, tab_id, &draft);
}

/// 把带文件数据的草稿应用到标签 `tab_id`。
pub(super) fn apply_local_draft(app: &mut ChartHubApp, tab_id: u64, draft: &DraftConfig) {
    let imported = draft.local_import.as_ref().expect("草稿应带文件数据");
    app.apply_local_import(tab_id, draft, imported, Feedback::Quiet)
        .unwrap();
}

pub(super) fn tapehub_draft() -> DraftConfig {
    let mut draft = DraftConfig::new();
    draft.asset_type = Some(AssetType::Stock);
    draft.segment = Some(MarketSegment::CnStock);
    draft.exchange = Some(crate::model::market::Exchange::Sse);
    draft.code = "600519".to_owned();
    draft.interval = Some(crate::model::market::IntervalId::D1);
    draft.date_from = crate::model::timestamp::date_from_ymd(2026, 1, 1);
    draft.date_to = crate::model::timestamp::date_from_ymd(2026, 1, 2);
    draft
}

/// 排队中的行情任务（未占用槽位）。
pub(super) fn market_job(request_id: u64) -> PendingMarket {
    PendingMarket {
        request_id,
        draft: DraftConfig::new(),
        confirmed: tapehub_draft().confirmed().unwrap(),
        request: market_request(),
        feedback: Feedback::Quiet,
    }
}

pub(super) fn market_request() -> BarsRequest {
    BarsRequest {
        provider: "auto".to_owned(),
        asset_type: "stock".to_owned(),
        instrument: "CN-SSE-600519".to_owned(),
        interval: "P1D".to_owned(),
        start: "2026-01-01T00:00:00+08:00".to_owned(),
        end: "2026-01-02T00:00:00+08:00".to_owned(),
    }
}

/// 运行中的行情任务：还没有结果，工作线程是立刻结束的空线程。
pub(super) fn market_task(request_id: u64) -> RunningMarket {
    let (_tx, rx) = mpsc::sync_channel(1);
    RunningMarket {
        request_id,
        draft: DraftConfig::new(),
        confirmed: tapehub_draft().confirmed().unwrap(),
        request: market_request(),
        feedback: Feedback::Quiet,
        rx,
        worker: std::thread::spawn(|| {}),
    }
}

/// 排队中的品种查询任务（未占用槽位）。
pub(super) fn resolve_job(request_id: u64) -> PendingResolve {
    PendingResolve {
        request_id,
        query: "600519".to_owned(),
    }
}

/// 运行中的品种查询任务：还没有结果，工作线程是立刻结束的空线程。
pub(super) fn running_resolve(request_id: u64) -> RunningResolve {
    let (_tx, rx) = mpsc::sync_channel(1);
    RunningResolve {
        request_id,
        query: "600519".to_owned(),
        rx,
        worker: std::thread::spawn(|| {}),
    }
}

pub(super) fn fill_network_slots(app: &mut ChartHubApp) {
    for id in 1..=MAX_NETWORK_TASKS as u64 {
        if id as usize > app.tabs.len() {
            app.tabs.push(Tab::new(id, DraftConfig::new()));
        }
        let index = app.tabs.iter().position(|tab| tab.id == id).unwrap();
        app.tabs[index].market_request = Some(id);
        app.market_tasks.insert(id, market_task(id));
    }
    assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS);
}

pub(super) fn queue_local_import(
    app: &mut ChartHubApp,
    tab_id: u64,
    request_id: u64,
    pending: LocalImport,
) {
    let (tx, rx) = mpsc::channel();
    tx.send(LocalImportOutcome::FilePicked(Ok(Some(pending))))
        .unwrap();
    app.dialog = Some(LocalImportTask {
        tab_id,
        request_id,
        rx,
    });
}

pub(super) fn queued_market_provider(app: &ChartHubApp, tab_id: u64) -> Option<&str> {
    app.network_queue.iter().find_map(|job| match job {
        NetworkJob::Market { tab_id: id, job } if *id == tab_id => {
            Some(job.request.provider.as_str())
        }
        _ => None,
    })
}
