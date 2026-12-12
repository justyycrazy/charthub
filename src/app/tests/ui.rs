//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

#[test]
fn code_edit_undo_history_is_isolated_by_tab() {
    let mut app = test_app();
    app.tabs[1].draft.code = "AU".to_owned();
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    // 固定坐标：左侧面板「品种代码」代码输入框（实测矩形约 x 10..243、y 80..102）。
    // 本测试只绘制 chart_config，没有导航栏（68），左面板（宽 280、内边距 10）
    // 从 x = 0 起算；y 由代码框上方的标题行、分节线和小节标题堆叠决定。
    // 失效时重新定位：固定 x = 120 沿 y 逐点点击，取 focused() 非空的区间。
    let edit_pos = egui::pos2(120.0, 85.0);

    run_chart_config_ui(&mut app, &ctx, Vec::new());
    run_chart_config_ui(&mut app, &ctx, click_events(edit_pos));
    let tab_a_focus = ctx
        .memory(|memory| memory.focused())
        .expect("A 代码框应聚焦（点击坐标可能因布局变化而过期）");
    run_chart_config_ui(&mut app, &ctx, vec![egui::Event::Text("600519".to_owned())]);
    assert_eq!(app.tabs[0].draft.code, "600519");

    app.active = 1;
    run_chart_config_ui(&mut app, &ctx, Vec::new());
    run_chart_config_ui(&mut app, &ctx, click_events(edit_pos));
    let tab_b_focus = ctx
        .memory(|memory| memory.focused())
        .expect("B 代码框应聚焦（点击坐标可能因布局变化而过期）");
    assert_ne!(tab_a_focus, tab_b_focus);
    run_chart_config_ui(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        }],
    );

    assert_eq!(app.tabs[1].draft.code, "AU");
    assert_eq!(app.tabs[0].draft.code, "600519");
}

#[test]
fn box_edit_undo_history_is_isolated_by_tab() {
    let mut app = test_app();
    app.tabs[1].pf.box_input = "0.25".to_owned();
    app.tabs[1].pf.update_box_from_input();
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    // edit_pos 先取占位值，命中后由扫描覆盖。扫描固定 y = 115：本测试只绘制
    // workspace，y = 标签栏 34 + 摘要栏 62 + 工具栏 38 / 2，即模式行垂直中线
    // （「格值」输入框实测 y 103..125）。x 在 160..=360 内每 20 取一点，命中
    // 「格值」输入框（实测 x 138.4..202.4）即聚焦；x 取决于其前方三个图表类型
    // 按钮、分隔线和「格值」文字的宽度。标签栏 / 摘要栏 / 工具栏高度或字体
    // 变化都会让它失效。失效时重新定位：把扫描扩成沿 y 逐行、沿 x 逐列点击，
    // 或打印 read_response(id).rect。
    let mut edit_pos = egui::pos2(0.0, 115.0);
    let mut tab_a_focus = None;

    run_workspace_ui(&mut app, &ctx, Vec::new());
    for x in (160..=360).step_by(20) {
        // 候选点：模式行中线上从左向右取的 x。
        let candidate = egui::pos2(x as f32, 115.0);
        run_workspace_ui(&mut app, &ctx, click_events(candidate));
        if let Some(id) = ctx.memory(|memory| memory.focused()) {
            edit_pos = candidate;
            tab_a_focus = Some(id);
            break;
        }
    }
    let tab_a_focus = tab_a_focus.expect("A 格值框应聚焦（点击坐标可能因布局变化而过期）");
    run_workspace_ui(&mut app, &ctx, vec![egui::Event::Text("0.5".to_owned())]);
    assert_eq!(app.tabs[0].pf.box_input, "0.5");

    app.active = 1;
    run_workspace_ui(&mut app, &ctx, Vec::new());
    run_workspace_ui(&mut app, &ctx, click_events(edit_pos));
    let tab_b_focus = ctx
        .memory(|memory| memory.focused())
        .expect("B 格值框应聚焦（点击坐标可能因布局变化而过期）");
    assert_ne!(tab_a_focus, tab_b_focus);
    run_workspace_ui(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        }],
    );

    assert_eq!(app.tabs[1].pf.box_input, "0.25");
    assert_eq!(app.tabs[0].pf.box_input, "0.5");
}

#[test]
fn calendar_month_state_is_isolated_by_tab() {
    let mut app = test_app();
    app.tabs[0].draft.date_from = crate::model::timestamp::date_from_ymd(2026, 1, 15);
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);

    let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
    let row = text_center(&output, |text| text.starts_with("开始日期")).expect("应绘制开始日期");
    // 固定 x = 120：「开始日期」日历行（左面板内容宽度的整行，行末 22 宽为清除区）。
    // 本测试只绘制 chart_config，没有导航栏（68），左面板（宽 280）从 x = 0 起算；
    // y 由「开始日期」文字中心动态取得。失效时重新定位：读取该行 Response 的
    // rect（id 由 ("ch_calendar", "ch_date_from") 加标签 id 派生），或沿 x 逐点点击。
    run_chart_config_ui(&mut app, &ctx, click_events(egui::pos2(120.0, row.y)));
    let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
    let title = text_center(&output, |text| text == "2026年01月")
        .expect("A 日历应显示其日期所在月（点击坐标可能因布局变化而过期）");
    // 固定偏移 −84：月历弹窗导航行左端的「上一个月」按钮（22 × 22）。导航行宽
    // CALENDAR_GRID_W = 194（7 列 × 26 + 6 × 列距 2），标题居中，按钮占
    // title.x − 97..−75（中心 −86）。网格列宽、列距或箭头尺寸变化后按
    // 按钮中心 = title.x − (CALENDAR_GRID_W − 22) / 2 重算。
    let output = run_chart_config_ui(
        &mut app,
        &ctx,
        click_events(egui::pos2(title.x - 84.0, title.y)),
    );
    assert!(text_center(&output, |text| text == "2025年12月").is_some());

    app.active = 1;
    let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
    let row = text_center(&output, |text| text.starts_with("开始日期")).expect("B 应绘制开始日期");
    // 同上：B 标签的「开始日期」行。
    run_chart_config_ui(&mut app, &ctx, click_events(egui::pos2(120.0, row.y)));
    let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
    let today = crate::model::timestamp::today_utc8();
    let current_month = format!("{}年{:02}月", today.year(), u8::from(today.month()));
    assert!(text_center(&output, |text| text == current_month).is_some());
    assert!(text_center(&output, |text| text == "2025年12月").is_none());
}

#[test]
fn close_settings_commits_focused_drafts() {
    let mut app = test_app();
    app.tapehub_url_draft = "127.0.0.1:2/".to_owned();
    app.tapehub_api_key_draft = "new-secret".to_owned();
    app.settings_open = true;

    app.close_settings();

    assert_eq!(app.settings.tapehub_url, "http://127.0.0.1:2");
    assert_eq!(app.settings.tapehub_api_key, "new-secret");
    assert_eq!(app.tapehub_url_draft, app.settings.tapehub_url);
    assert_eq!(app.tapehub_api_key_draft, app.settings.tapehub_api_key);
    assert!(!app.settings_open);
}

#[test]
fn favorites_load_accepts_utf8_bom() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("tmp");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(format!("favorites_bom_{}.json", std::process::id()));
    let expected = FavoriteStore::default();
    let json = serde_json::to_string(&expected).unwrap();
    std::fs::write(&path, format!("\u{feff}{json}")).unwrap();
    let loaded = load_favorites(Some(&path));
    let _ = std::fs::remove_file(&path);
    assert_eq!(loaded.value, expected);
    assert!(loaded.note.is_none());
    assert!(!loaded.backup_pending);
}

#[test]
fn trusted_toast_only_bounds_text_without_key_substitution() {
    for key in [" ", "a"] {
        let mut app = test_app();
        app.settings.tapehub_api_key = key.to_owned();
        app.push_toast(
            ToastKind::Success,
            "TapeHub 数据已加载",
            Some("本地 文本保持可读".to_owned()),
        );
        let toast = &app.toasts[0];
        assert_eq!(toast.title, "TapeHub 数据已加载");
        assert_eq!(toast.body.as_deref(), Some("本地 文本保持可读"));
    }

    let mut app = test_app();
    app.push_toast(ToastKind::Info, "标题", Some("x".repeat(10_000)));
    let toast = &app.toasts[0];
    assert!(toast.body.as_ref().unwrap().len() <= MAX_TOAST_BODY_BYTES + 32);
    assert!(toast.body.as_ref().unwrap().contains("已截断"));
}

#[test]
fn untrusted_toast_redacts_long_keys_and_hides_short_key_matches() {
    let mut app = test_app();
    app.settings.tapehub_api_key = "current-secret".to_owned();
    app.push_untrusted_toast(
        ToastKind::Error,
        "外部错误",
        format!("current-secret:{}", "x".repeat(10_000)),
    );
    let toast = &app.toasts[0];
    assert_eq!(toast.title, "外部错误");
    let body = toast.body.as_ref().unwrap();
    assert!(body.len() <= MAX_TOAST_BODY_BYTES + 32);
    assert!(!body.contains("current-secret"));
    assert!(body.contains("[已脱敏]"));
    assert!(body.contains("已截断"));

    for key in [" ", "\t"] {
        let mut app = test_app();
        app.settings.tapehub_api_key = key.to_owned();
        let diagnostic = "第 12 行：open 不是合法数字（“abc”）";
        app.push_untrusted_toast(ToastKind::Error, "外部错误", diagnostic.to_owned());
        assert_eq!(app.toasts[0].body.as_deref(), Some(diagnostic));
    }

    let mut app = test_app();
    app.settings.tapehub_api_key = "a".to_owned();
    app.push_untrusted_toast(ToastKind::Error, "外部错误", "prefixasuffix".to_owned());
    assert_eq!(
        app.toasts[0].body.as_deref(),
        Some(crate::data::REDACTED_EXTERNAL_TEXT)
    );
}

#[test]
fn favorites_io_error_is_reported() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
    let loaded = load_favorites(Some(&directory));
    assert_eq!(loaded.value, FavoriteStore::with_defaults());
    assert!(
        loaded
            .note
            .as_deref()
            .is_some_and(|note| note.contains("读取失败"))
    );
    assert!(loaded.backup_pending, "读取失败的原文件应标记待备份");
}

#[test]
fn settings_preview_defers_disk_writes_until_commit() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("tmp");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(format!("settings_preview_{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut app = test_app();
    app.settings_path = Some(path.clone());
    app.settings.tapehub_timeout_seconds = 20;

    app.on_settings_preview();
    assert!(!path.exists());
    assert_eq!(app.settings_sig, 0);
    app.on_settings_changed();
    assert!(path.exists());
    assert_ne!(app.settings_sig, 0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn settings_signature_retries_after_save_failure() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("tmp");
    std::fs::create_dir_all(&directory).unwrap();
    let blocked = directory.join(format!("settings_blocked_{}", std::process::id()));
    std::fs::create_dir_all(&blocked).unwrap();
    let valid = directory.join(format!("settings_valid_{}.json", std::process::id()));
    let mut app = test_app();
    app.settings.tapehub_timeout_seconds = 20;
    app.settings_path = Some(blocked.clone());

    app.on_settings_changed();
    assert_eq!(app.settings_sig, 0);
    app.settings_path = Some(valid.clone());
    app.on_settings_changed();
    assert_ne!(app.settings_sig, 0);

    let _ = std::fs::remove_file(&valid);
    let _ = std::fs::remove_file(blocked.with_extension("json.tmp"));
    let _ = std::fs::remove_dir(&blocked);
}
