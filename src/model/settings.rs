//! 应用设置：持久化为本地 JSON，读取失败或文件损坏时回退默认值。
//! 回退不会动原文件：该文件第一次写入前先把原文件改名备份，避免覆盖用户手写的内容。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::timestamp::{TsFormat, fmt_ts, now_ts};

/// 全局设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// TapeHub 服务地址（「测试」按钮对其发起 /health 连通性检查）。
    #[serde(default = "default_tapehub_url")]
    pub tapehub_url: String,
    /// TapeHub API Key；空字符串表示不发送 X-Api-Key。
    #[serde(default)]
    pub tapehub_api_key: String,
    /// 后台定时请求 /health 的间隔；0 表示禁止轮询。
    #[serde(default = "default_tapehub_health_poll_seconds")]
    pub tapehub_health_poll_seconds: u64,
    /// 图表确认请求的每页超时（1～60 秒）；范围外的配置值恢复默认值。
    #[serde(default = "default_tapehub_timeout_seconds")]
    pub tapehub_timeout_seconds: u64,
}

/// TapeHub 服务地址默认值（本机服务）。
pub const DEFAULT_TAPEHUB_URL: &str = "http://127.0.0.1:8000";
pub const DEFAULT_TAPEHUB_TIMEOUT_SECONDS: u64 = 10;
pub const MIN_TAPEHUB_TIMEOUT_SECONDS: u64 = 1;
pub const MAX_TAPEHUB_TIMEOUT_SECONDS: u64 = 60;
pub const DEFAULT_TAPEHUB_HEALTH_POLL_SECONDS: u64 = 60;

fn default_tapehub_health_poll_seconds() -> u64 {
    DEFAULT_TAPEHUB_HEALTH_POLL_SECONDS
}

fn default_tapehub_timeout_seconds() -> u64 {
    DEFAULT_TAPEHUB_TIMEOUT_SECONDS
}

fn default_tapehub_url() -> String {
    DEFAULT_TAPEHUB_URL.to_owned()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tapehub_url: default_tapehub_url(),
            tapehub_api_key: String::new(),
            tapehub_health_poll_seconds: default_tapehub_health_poll_seconds(),
            tapehub_timeout_seconds: default_tapehub_timeout_seconds(),
        }
    }
}

pub fn normalize_tapehub_timeout(seconds: u64) -> u64 {
    if (MIN_TAPEHUB_TIMEOUT_SECONDS..=MAX_TAPEHUB_TIMEOUT_SECONDS).contains(&seconds) {
        seconds
    } else {
        DEFAULT_TAPEHUB_TIMEOUT_SECONDS
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        self.tapehub_health_poll_seconds = self.tapehub_health_poll_seconds.min(300);
        self.tapehub_timeout_seconds = normalize_tapehub_timeout(self.tapehub_timeout_seconds);
    }
}

/// 配置文件（设置、收藏）的加载结果。
#[derive(Debug)]
pub struct Loaded<T> {
    pub value: T,
    /// 启动提示；文件不存在或加载成功时为 `None`。
    pub note: Option<String>,
    /// 文件存在但没被成功加载（读取失败、JSON 损坏或版本不支持）。
    /// 该文件下一次写入前要先把原文件改名备份，见 `write_config_file`。
    pub backup_pending: bool,
}

impl<T> Loaded<T> {
    /// 加载成功，或文件不存在而使用默认值：没有需要备份的原文件。
    pub(crate) fn new(value: T) -> Self {
        Self {
            value,
            note: None,
            backup_pending: false,
        }
    }

    /// 回退默认值并提示；原文件还在，标记为待备份。
    pub(crate) fn recovered(value: T, note: String) -> Self {
        Self {
            value,
            note: Some(note),
            backup_pending: true,
        }
    }
}

/// 加载设置；文件不存在返回默认值；损坏或读取失败返回默认值与提示信息。
pub fn load(path: Option<&Path>) -> Loaded<Settings> {
    let Some(path) = path else {
        return Loaded::new(Settings::default());
    };
    match std::fs::read_to_string(path) {
        Ok(text) => {
            match serde_json::from_str::<Settings>(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
                Ok(mut settings) => {
                    settings.normalize();
                    Loaded::new(settings)
                }
                Err(e) => Loaded::recovered(
                    Settings::default(),
                    format!(
                        "设置文件损坏，已恢复默认设置（{}；类别 {:?}，第 {} 行第 {} 列）",
                        path.display(),
                        e.classify(),
                        e.line(),
                        e.column()
                    ),
                ),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Loaded::new(Settings::default()),
        Err(e) => Loaded::recovered(
            Settings::default(),
            format!(
                "设置文件读取失败，已恢复默认设置（{}；{e}）",
                path.display()
            ),
        ),
    }
}

/// 写入配置文件时如何处理 `path` 上已有的文件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingFile {
    /// 先把原文件改名为备份再写入：用于启动时没能加载的文件，避免覆盖用户内容。
    Backup,
    /// 直接覆盖。
    Overwrite,
}

impl From<bool> for ExistingFile {
    /// `true` 对应 `Loaded::backup_pending`：有待备份的原文件。
    fn from(backup_pending: bool) -> Self {
        if backup_pending {
            Self::Backup
        } else {
            Self::Overwrite
        }
    }
}

/// 保存设置（原子写入：先写临时文件再替换）；`existing` 的含义见 `write_config_file`。
/// 返回本次生成的备份路径，没有备份时为 `None`。
pub fn save(
    path: Option<&Path>,
    settings: &Settings,
    existing: ExistingFile,
) -> Result<Option<PathBuf>, String> {
    let Some(path) = path else {
        return Err("无法确定本地配置目录".to_owned());
    };
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    write_config_file(path, &text, existing)
}

/// 写入配置文件：先写临时文件，需要时把原文件改名备份，最后把临时文件 rename 到位。
///
/// `existing` 为 [`ExistingFile::Backup`] 且 `path` 上已有文件时，先把原文件改名为
/// 一个空闲的备份名（`X.<时间戳>.bak`，已有的备份不会被覆盖）。返回本次生成的
/// 备份路径，没有备份时为 `None`。备份失败时原文件和目标文件都保持原样，由调用方
/// 下次重试；最后一步失败时原文件已在备份路径，错误信息里会带上它。
pub fn write_config_file(
    path: &Path,
    text: &str,
    existing: ExistingFile,
) -> Result<Option<PathBuf>, String> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    let backup_path = if existing == ExistingFile::Backup {
        backup_existing(path)?
    } else {
        None
    };
    std::fs::rename(&tmp, path).map_err(|e| match &backup_path {
        Some(backup) => format!("写入新文件失败（{e}）；原文件已备份到 {}", backup.display()),
        None => e.to_string(),
    })?;
    Ok(backup_path)
}

/// 把 `path` 上现有的文件改名到第一个空闲的备份名；`path` 不存在时不做任何事。
fn backup_existing(path: &Path) -> Result<Option<PathBuf>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let target = free_backup_path(path, &backup_stamp(now_ts()));
    std::fs::rename(path, &target).map_err(|e| {
        format!(
            "备份原文件失败（{} → {}）：{e}",
            path.display(),
            target.display()
        )
    })?;
    Ok(Some(target))
}

/// 备份文件名里的时间戳：UTC+8 的 `YYYYMMDDHHmmss`（14 位数字），与应用其余时间的
/// 显示时区一致；定宽，按文件名排序即按时间排序。
fn backup_stamp(at: i64) -> String {
    fmt_ts(at, TsFormat::Compact)
}

/// 第一个不存在的备份路径：`X.<时间戳>.bak`；同一秒的备份已存在时追加序号
/// （`X.<时间戳>.1.bak`、`X.<时间戳>.2.bak`…），已有的备份不会被覆盖。
fn free_backup_path(path: &Path, stamp: &str) -> PathBuf {
    let file_name = path.file_name().unwrap_or_default().to_os_string();
    let mut index = 0u32;
    loop {
        let mut candidate = file_name.clone();
        candidate.push(".");
        candidate.push(stamp);
        if index > 0 {
            candidate.push(format!(".{index}"));
        }
        candidate.push(".bak");
        let candidate = path.with_file_name(candidate);
        if !candidate.exists() {
            return candidate;
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialization_roundtrip() {
        let settings = Settings::default();
        let json = serde_json::to_string(&settings).expect("序列化失败");
        let restored: Settings = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, settings);
    }

    #[test]
    fn partial_json_uses_defaults() {
        let restored: Settings = serde_json::from_str("{}").expect("空对象应可解析");
        assert_eq!(restored, Settings::default());
    }

    #[test]
    fn api_key_defaults_empty_and_preserves_whitespace() {
        let restored: Settings = serde_json::from_str("{}").expect("旧设置应可解析");
        assert!(restored.tapehub_api_key.is_empty());

        let mut settings = Settings {
            tapehub_api_key: "  secret-key  ".to_owned(),
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.tapehub_api_key, "  secret-key  ");
    }

    #[test]
    fn timeout_preserves_valid_values_and_defaults_out_of_range_values() {
        let mut settings = Settings::default();
        assert_eq!(settings.tapehub_timeout_seconds, 10);
        settings.tapehub_timeout_seconds = MAX_TAPEHUB_TIMEOUT_SECONDS + 1;
        settings.normalize();
        assert_eq!(settings.tapehub_timeout_seconds, 10);
        settings.tapehub_timeout_seconds = MIN_TAPEHUB_TIMEOUT_SECONDS - 1;
        settings.normalize();
        assert_eq!(settings.tapehub_timeout_seconds, 10);
        settings.tapehub_timeout_seconds = MIN_TAPEHUB_TIMEOUT_SECONDS;
        settings.normalize();
        assert_eq!(settings.tapehub_timeout_seconds, 1);
        settings.tapehub_timeout_seconds = MAX_TAPEHUB_TIMEOUT_SECONDS;
        settings.normalize();
        assert_eq!(settings.tapehub_timeout_seconds, 60);
    }

    #[test]
    fn health_poll_defaults_to_sixty_and_clamps_to_three_hundred() {
        let mut settings = Settings::default();
        assert_eq!(settings.tapehub_health_poll_seconds, 60);
        settings.tapehub_health_poll_seconds = 301;
        settings.normalize();
        assert_eq!(settings.tapehub_health_poll_seconds, 300);
        settings.tapehub_health_poll_seconds = 0;
        settings.normalize();
        assert_eq!(settings.tapehub_health_poll_seconds, 0);
    }

    #[test]
    fn corrupted_json_is_rejected() {
        let parsed: Result<Settings, _> = serde_json::from_str("{ 不是 json");
        assert!(parsed.is_err());
    }

    #[test]
    fn load_accepts_utf8_bom() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("settings_bom_{}.json", std::process::id()));
        let expected = Settings {
            tapehub_timeout_seconds: 30,
            ..Settings::default()
        };
        let json = serde_json::to_string(&expected).unwrap();
        std::fs::write(&path, format!("\u{feff}{json}")).unwrap();
        let loaded = load(Some(&path));
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded.value, expected);
        assert!(loaded.note.is_none());
        assert!(!loaded.backup_pending);
    }

    #[test]
    fn load_missing_file_returns_defaults() {
        // 不用固定盘符：Z: 盘存在但不可用（空光驱、断开的映射盘）时错误码不是 NotFound。
        let path = std::env::temp_dir().join(format!(
            "charthub_settings_missing_{}.json",
            std::process::id()
        ));
        let loaded = load(Some(&path));
        assert_eq!(loaded.value, Settings::default());
        assert!(loaded.note.is_none());
        assert!(!loaded.backup_pending, "文件不存在时没有可备份的原文件");
    }

    #[test]
    fn load_io_error_is_reported() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let loaded = load(Some(&directory));
        assert_eq!(loaded.value, Settings::default());
        assert!(
            loaded
                .note
                .as_deref()
                .is_some_and(|note| note.contains("读取失败"))
        );
        assert!(loaded.backup_pending, "读取失败的原文件应标记待备份");
    }

    #[test]
    fn save_replaces_existing_file() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("settings_save_{}.json", std::process::id()));
        std::fs::write(&path, "{}").unwrap();
        let settings = Settings {
            tapehub_timeout_seconds: 30,
            ..Settings::default()
        };
        let result = save(Some(&path), &settings, ExistingFile::Overwrite);
        let restored = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Settings>(&text).ok());
        let _ = std::fs::remove_file(&path);

        assert!(result.unwrap().is_none(), "未要求备份时不生成备份");
        assert_eq!(restored, Some(settings));
    }

    /// 本测试专用的临时目录：带进程号，避免与其他测试冲突；调用方负责清理。
    fn scratch_dir(name: &str) -> PathBuf {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp")
            .join(format!("settings_{name}_{}", std::process::id()));
        // 进程号可能复用：上次中途崩溃留下的同名目录先清掉。
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn load_type_error_does_not_echo_field_value() {
        let directory = scratch_dir("sensitive_type_error");
        let path = directory.join("settings.json");
        let secret = "sk-live-SECRET0123456789";
        std::fs::write(
            &path,
            format!(r#"{{"tapehub_timeout_seconds":"{secret}"}}"#),
        )
        .unwrap();

        let loaded = load(Some(&path));
        let note = loaded.note.expect("损坏配置应提示");
        assert!(!note.contains(secret), "{note}");
        assert!(note.contains("类别"), "{note}");
        assert!(note.contains("第 1 行"), "{note}");
        assert!(loaded.backup_pending);
        assert_eq!(loaded.value, Settings::default());

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// 目录下的文件名（排序后），用来断言没有多生成备份或残留临时文件。
    fn entry_names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// 目录里 `file` 的备份文件名（排序后）。
    fn backup_names(directory: &Path, file: &str) -> Vec<String> {
        let prefix = format!("{file}.");
        entry_names(directory)
            .into_iter()
            .filter(|name| name.starts_with(&prefix) && name.ends_with(".bak"))
            .collect()
    }

    /// 目录里唯一那份备份的路径，并校验文件名形如 `file.YYYYMMDDHHmmss.bak`。
    /// 备份名带当时的时间戳：测试不能写死名字，也不依赖当前时间。
    fn single_backup(directory: &Path, file: &str) -> PathBuf {
        let names = backup_names(directory, file);
        assert_eq!(names.len(), 1, "目录里应恰好有一份备份：{names:?}");
        let name = &names[0];
        let stamp = name
            .strip_prefix(&format!("{file}."))
            .and_then(|rest| rest.strip_suffix(".bak"))
            .expect("备份名应以文件名开头、以 .bak 结尾");
        assert!(
            stamp.len() == 14 && stamp.bytes().all(|byte| byte.is_ascii_digit()),
            "时间戳应为 YYYYMMDDHHmmss：{name}"
        );
        directory.join(name)
    }

    /// 用户手写风格的损坏 JSON：带注释、CRLF 行尾和中文，用来验证备份逐字节一致。
    const CORRUPT_SETTINGS: &str = "{\r\n  // 用户手写的服务地址\r\n  \"tapehub_url\": \"http://本机:8000\",\r\n  \"tapehub_api_key\": \"sk-用户手写的密钥\"\r\n}\r\n";

    #[test]
    fn corrupted_file_is_backed_up_before_first_save_only() {
        let directory = scratch_dir("corrupt_backup");
        let path = directory.join("settings.json");
        std::fs::write(&path, CORRUPT_SETTINGS).unwrap();

        let loaded = load(Some(&path));
        assert_eq!(loaded.value, Settings::default());
        assert!(
            loaded
                .note
                .as_deref()
                .is_some_and(|note| note.contains("损坏"))
        );
        assert!(loaded.backup_pending, "文件存在但没加载成功，应标记待备份");

        let settings = Settings {
            tapehub_timeout_seconds: 30,
            ..Settings::default()
        };
        let first_backup = save(Some(&path), &settings, loaded.backup_pending.into())
            .unwrap()
            .expect("待备份时第一次保存应生成备份");
        assert_eq!(first_backup, single_backup(&directory, "settings.json"));
        assert_eq!(
            std::fs::read(&first_backup).unwrap(),
            CORRUPT_SETTINGS.as_bytes(),
            "备份应与原文件逐字节相同"
        );
        let saved: Settings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, settings, "新内容应写入原路径");

        let again = Settings {
            tapehub_timeout_seconds: 45,
            ..Settings::default()
        };
        let backup = save(Some(&path), &again, ExistingFile::Overwrite).unwrap();
        assert!(backup.is_none(), "第二次保存不再生成备份");
        assert_eq!(
            std::fs::read(&first_backup).unwrap(),
            CORRUPT_SETTINGS.as_bytes(),
            "第一次的备份保持原样"
        );
        assert_eq!(
            entry_names(&directory).len(),
            2,
            "目录里只应有设置文件和一份备份"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn missing_file_is_never_backed_up() {
        let directory = scratch_dir("missing_backup");
        let path = directory.join("settings.json");
        let loaded = load(Some(&path));
        assert!(!loaded.backup_pending);
        let settings = Settings::default();

        // 标记仍待备份但原文件已不在（例如上次尝试已把原文件改名）：同样不再备份。
        let backup = save(Some(&path), &settings, ExistingFile::Backup).unwrap();
        assert!(backup.is_none());
        assert_eq!(entry_names(&directory), vec!["settings.json"]);

        let backup = save(Some(&path), &settings, loaded.backup_pending.into()).unwrap();
        assert!(backup.is_none(), "文件原本不存在，正常保存也不生成备份");
        assert_eq!(entry_names(&directory), vec!["settings.json"]);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn backup_stamp_is_utc8_and_fixed_width() {
        // 2026-01-01 00:00:00（UTC+8）：与应用其余时间一样按 UTC+8，不随系统时区变化。
        assert_eq!(backup_stamp(1_767_196_800), "20260101000000");
    }

    #[test]
    fn same_second_backups_are_numbered_and_never_overwritten() {
        let directory = scratch_dir("backup_names");
        let path = directory.join("settings.json");
        let stamp = "20260101000000";
        assert_eq!(
            free_backup_path(&path, stamp),
            directory.join("settings.json.20260101000000.bak")
        );

        std::fs::write(directory.join("settings.json.20260101000000.bak"), "older").unwrap();
        assert_eq!(
            free_backup_path(&path, stamp),
            directory.join("settings.json.20260101000000.1.bak"),
            "同一秒已有备份时追加序号"
        );
        std::fs::write(
            directory.join("settings.json.20260101000000.1.bak"),
            "newer",
        )
        .unwrap();
        assert_eq!(
            free_backup_path(&path, stamp),
            directory.join("settings.json.20260101000000.2.bak")
        );

        // 实际保存：新备份另有名字，已有两份备份的内容不变。
        std::fs::write(&path, CORRUPT_SETTINGS).unwrap();
        let backup = save(Some(&path), &Settings::default(), ExistingFile::Backup)
            .unwrap()
            .expect("原文件存在时应生成备份");
        assert_eq!(
            std::fs::read_to_string(directory.join("settings.json.20260101000000.bak")).unwrap(),
            "older",
            "已有备份不得被覆盖"
        );
        assert_eq!(
            std::fs::read_to_string(directory.join("settings.json.20260101000000.1.bak")).unwrap(),
            "newer",
            "已有备份不得被覆盖"
        );
        assert_eq!(std::fs::read(&backup).unwrap(), CORRUPT_SETTINGS.as_bytes());
        assert_eq!(backup_names(&directory, "settings.json").len(), 3);
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// 以指定的共享方式持有文件句柄。不含 FILE_SHARE_DELETE（4）时别的代码无法改名它，
    /// 用来模拟「原文件 / 临时文件被别的进程占用」；只在 Windows 上有这种占用方式。
    #[cfg(windows)]
    fn hold(path: &Path, share_mode: u32) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;

        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(share_mode)
            .open(path)
            .unwrap()
    }

    #[cfg(windows)]
    const SHARE_READ: u32 = 1;

    #[cfg(windows)]
    const SHARE_READ_WRITE: u32 = 1 | 2;

    #[cfg(windows)]
    #[test]
    fn backup_failure_aborts_save_and_is_retried() {
        let directory = scratch_dir("backup_locked");
        let path = directory.join("settings.json");
        std::fs::write(&path, CORRUPT_SETTINGS).unwrap();
        let held = hold(&path, SHARE_READ);

        let result = save(Some(&path), &Settings::default(), ExistingFile::Backup);

        let error = result.expect_err("原文件被占用时备份失败，保存应中止");
        assert!(error.contains("备份原文件失败"), "{error}");
        assert!(error.contains(".bak"), "失败原因应带上备份名：{error}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            CORRUPT_SETTINGS.as_bytes(),
            "备份失败时原文件不得被改动"
        );
        assert!(
            backup_names(&directory, "settings.json").is_empty(),
            "备份失败时不得留下备份"
        );
        drop(held);

        let backup = save(Some(&path), &Settings::default(), ExistingFile::Backup)
            .unwrap()
            .expect("占用解除后重试应完成备份");
        assert_eq!(backup, single_backup(&directory, "settings.json"));
        assert_eq!(std::fs::read(&backup).unwrap(), CORRUPT_SETTINGS.as_bytes());
        assert!(path.exists(), "重试成功后新文件写入原路径");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[cfg(windows)]
    #[test]
    fn final_rename_failure_reports_backup_path() {
        let directory = scratch_dir("tmp_locked");
        let path = directory.join("settings.json");
        std::fs::write(&path, CORRUPT_SETTINGS).unwrap();
        // 临时文件由函数第一步写出，这里先放一个同名文件并占用它：允许读写共享但不共享
        // 删除，所以新内容写得进去、最后却改不了名，最后一步 rename 失败。
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, "").unwrap();
        let held = hold(&tmp, SHARE_READ_WRITE);

        let error = save(Some(&path), &Settings::default(), ExistingFile::Backup)
            .expect_err("临时文件被占用时最后一步应失败");

        let backup = single_backup(&directory, "settings.json");
        assert!(
            error.contains(&backup.display().to_string()),
            "失败原因应带上备份路径：{error}"
        );
        assert_eq!(
            std::fs::read(&backup).unwrap(),
            CORRUPT_SETTINGS.as_bytes(),
            "原文件应已在备份路径"
        );
        assert!(!path.exists(), "新文件没有写入");
        drop(held);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
