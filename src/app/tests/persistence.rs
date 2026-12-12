//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

/// 本测试专用的临时目录：带进程号，避免与其他测试冲突；调用方负责清理。
fn config_scratch(name: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("tmp")
        .join(format!("app_config_{name}_{}", std::process::id()));
    // 进程号可能复用：上次中途崩溃留下的同名目录先清掉。
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

/// 指定标题的最新一条提示的正文。
fn toast_body<'a>(app: &'a ChartHubApp, title: &str) -> Option<&'a str> {
    app.toasts
        .iter()
        .rev()
        .find(|toast| toast.title == title)
        .and_then(|toast| toast.body.as_deref())
}

/// 版本号高于当前支持的收藏文件内容：JSON 合法，但应用不认这个版本。
fn future_favorites_json() -> String {
    let mut future = serde_json::to_value(FavoriteStore::with_defaults()).unwrap();
    future["version"] = serde_json::json!(2);
    serde_json::to_string_pretty(&future).unwrap()
}

/// 目录里 `file` 的备份文件名（排序后）：形如 `file.<时间戳>.bak`。
fn backup_names(directory: &std::path::Path, file: &str) -> Vec<String> {
    let prefix = format!("{file}.");
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(&prefix) && name.ends_with(".bak"))
        .collect();
    names.sort();
    names
}

/// 目录里唯一那份备份的路径。备份名带当时的时间戳，测试不能写死名字。
fn single_backup(directory: &std::path::Path, file: &str) -> PathBuf {
    let names = backup_names(directory, file);
    assert_eq!(names.len(), 1, "目录里应恰好有一份备份：{names:?}");
    directory.join(&names[0])
}

#[test]
fn unloaded_settings_file_is_backed_up_once_before_being_replaced() {
    let directory = config_scratch("settings_backup");
    let path = directory.join("settings.json");
    let original =
        "{\r\n  // 用户手写的注释\r\n  \"tapehub_api_key\": \"sk-用户手写的密钥\"\r\n}\r\n";
    std::fs::write(&path, original).unwrap();
    let loaded = model_settings::load(Some(&path));
    assert!(loaded.backup_pending);
    let mut app = test_app();
    app.settings_path = Some(path.clone());
    app.settings = loaded.value;
    app.settings_backup_pending = loaded.backup_pending;
    app.settings.tapehub_timeout_seconds = 30;

    app.on_settings_changed();

    let backup = single_backup(&directory, "settings.json");
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "第一次写入前应先把原文件原样备份"
    );
    let saved: Settings = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved.tapehub_timeout_seconds, 30, "新内容应写入原路径");
    assert!(!app.settings_backup_pending, "备份并写入成功后恢复正常");
    assert!(
        toast_body(&app, "原设置已备份")
            .is_some_and(|body| body.contains(&backup.display().to_string())),
        "应提示备份路径"
    );

    app.settings.tapehub_timeout_seconds = 45;
    app.on_settings_changed();

    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "第二次保存不再生成备份"
    );
    assert_eq!(backup_names(&directory, "settings.json").len(), 1);
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn unsupported_favorites_version_is_backed_up_once_before_being_replaced() {
    let directory = config_scratch("favorites_backup");
    let path = directory.join("favorites.json");
    let original = future_favorites_json();
    std::fs::write(&path, &original).unwrap();
    let loaded = load_favorites(Some(&path));
    assert_eq!(loaded.value, FavoriteStore::with_defaults());
    assert!(
        loaded
            .note
            .as_deref()
            .is_some_and(|note| note.contains("版本不受支持"))
    );
    assert!(loaded.backup_pending);
    let mut app = test_app();
    app.favorites_path = Some(path.clone());
    app.favorites = loaded.value;
    app.favorites_backup_pending = loaded.backup_pending;
    app.favorites.items.clear();

    app.persist_favorites();

    let backup = single_backup(&directory, "favorites.json");
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "第一次写入前应先把原文件原样备份"
    );
    let saved: FavoriteStore =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(saved.items.is_empty(), "新内容应写入原路径");
    assert!(!app.favorites_backup_pending, "备份并写入成功后恢复正常");
    assert!(
        toast_body(&app, "原收藏已备份")
            .is_some_and(|body| body.contains(&backup.display().to_string())),
        "应提示备份路径"
    );

    app.favorites
        .items
        .push(FavoriteStore::with_defaults().items.remove(0));
    app.persist_favorites();

    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "第二次保存不再生成备份"
    );
    assert_eq!(backup_names(&directory, "favorites.json").len(), 1);
    let _ = std::fs::remove_dir_all(&directory);
}

/// 以不共享删除权限的句柄持有文件，模拟「原文件被别的进程占用」：此时改名会失败。
/// 只有 Windows 提供这种占用方式，其余平台无法确定性地让备份这一步失败。
#[cfg(windows)]
fn hold_against_rename(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;

    // 1 = FILE_SHARE_READ：允许别的代码读取，但不允许删除或改名。
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .unwrap()
}

#[cfg(windows)]
#[test]
fn backup_failure_keeps_pending_state_and_retries_on_next_save() {
    let directory = config_scratch("backup_locked");
    // 设置：保存失败 → 签名不变、仍待备份 → 占用解除后，下一次设置变化重试并成功。
    let settings_path = directory.join("settings.json");
    let settings_original = "{\r\n  // 用户手写的注释\r\n}\r\n";
    std::fs::write(&settings_path, settings_original).unwrap();
    let loaded = model_settings::load(Some(&settings_path));
    let mut app = test_app();
    app.settings_path = Some(settings_path.clone());
    app.settings = loaded.value;
    app.settings_backup_pending = loaded.backup_pending;
    app.settings.tapehub_timeout_seconds = 30;
    let held_settings = hold_against_rename(&settings_path);

    app.on_settings_changed();

    let error = toast_body(&app, "设置保存失败").expect("应提示保存失败");
    assert!(error.contains("备份原文件失败"), "{error}");
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        settings_original,
        "备份失败时不得改动原文件"
    );
    assert!(
        backup_names(&directory, "settings.json").is_empty(),
        "备份失败时不得留下备份"
    );
    assert_eq!(app.settings_sig, 0, "签名不变，下一次设置变化才会重试");
    assert!(app.settings_backup_pending);
    drop(held_settings);

    app.on_settings_changed();

    assert_ne!(app.settings_sig, 0);
    assert!(!app.settings_backup_pending);
    assert_eq!(
        std::fs::read_to_string(single_backup(&directory, "settings.json")).unwrap(),
        settings_original
    );

    // 收藏：保存失败 → 仍待备份 → 占用解除后，下一次收藏操作重试并成功。
    let favorites_path = directory.join("favorites.json");
    let favorites_original = future_favorites_json();
    std::fs::write(&favorites_path, &favorites_original).unwrap();
    let loaded = load_favorites(Some(&favorites_path));
    let mut app = test_app();
    app.favorites_path = Some(favorites_path.clone());
    app.favorites = loaded.value;
    app.favorites_backup_pending = loaded.backup_pending;
    let held_favorites = hold_against_rename(&favorites_path);

    app.persist_favorites();

    let error = toast_body(&app, "收藏保存失败").expect("应提示保存失败");
    assert!(error.contains("备份原文件失败"), "{error}");
    assert_eq!(
        std::fs::read_to_string(&favorites_path).unwrap(),
        favorites_original,
        "备份失败时不得改动原文件"
    );
    assert!(app.favorites_backup_pending);
    drop(held_favorites);

    app.persist_favorites();

    assert!(!app.favorites_backup_pending);
    assert_eq!(
        std::fs::read_to_string(single_backup(&directory, "favorites.json")).unwrap(),
        favorites_original
    );
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn null_asset_candidate_requires_market_reselection() {
    let mut app = test_app();
    app.tabs[0].draft.asset_type = Some(AssetType::Stock);
    app.tabs[0].draft.segment = Some(MarketSegment::CnStock);
    app.tabs[0].draft.exchange = Some(crate::model::market::Exchange::Sse);
    app.tabs[0]
        .draft
        .select_interval(crate::model::market::IntervalId::D1);
    let selection = InstrumentRef {
        instrument: "HK-HKEX-00700".to_owned(),
        market: "HK".to_owned(),
        asset_type: None,
    };

    app.apply_instrument_selection(selection);

    let draft = &app.tabs[0].draft;
    assert_eq!(draft.code, "00700");
    assert_eq!(draft.asset_type, None);
    assert_eq!(draft.segment, None);
    assert_eq!(draft.exchange, None);
    assert_eq!(draft.confirmation_error(), Some("请选择资产类型"));
}

#[test]
fn favorite_restore_uses_request_feed_instead_of_response_provider() {
    let store = FavoriteStore::with_defaults();
    let favorite = &store.items[0];
    assert_eq!(favorite.feed, "auto");
    assert_eq!(favorite.provider, "akshare");
    assert_eq!(ChartHubApp::favorite_feed(favorite).unwrap(), "auto");

    let mut explicit = favorite.clone();
    explicit.feed = "tqsdk".to_owned();
    assert_eq!(ChartHubApp::favorite_feed(&explicit).unwrap(), "tqsdk");
    explicit.feed = "unsupported".to_owned();
    assert!(ChartHubApp::favorite_feed(&explicit).is_err());
}
