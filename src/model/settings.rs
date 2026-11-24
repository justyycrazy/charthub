//! 应用设置：持久化为本地 JSON，读取失败或文件损坏时回退默认值。

use std::path::Path;

use serde::{Deserialize, Serialize};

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
    /// 图表确认请求的客户端超时；0 表示不限制。
    #[serde(default = "default_tapehub_timeout_seconds")]
    pub tapehub_timeout_seconds: u64,
}

/// TapeHub 服务地址默认值（本机服务）。
pub const DEFAULT_TAPEHUB_URL: &str = "http://127.0.0.1:8000";
pub const DEFAULT_TAPEHUB_TIMEOUT_SECONDS: u64 = 10;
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

impl Settings {
    pub fn normalize(&mut self) {
        self.tapehub_health_poll_seconds = self.tapehub_health_poll_seconds.min(300);
        self.tapehub_timeout_seconds = self.tapehub_timeout_seconds.min(60);
    }
}

/// 加载设置；文件不存在返回默认值；损坏返回默认值与提示信息。
pub fn load(path: Option<&Path>) -> (Settings, Option<String>) {
    let Some(path) = path else {
        return (Settings::default(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(mut settings) => {
                settings.normalize();
                (settings, None)
            }
            Err(e) => (
                Settings::default(),
                Some(format!("设置文件损坏，已恢复默认设置（{e}）")),
            ),
        },
        Err(_) => (Settings::default(), None),
    }
}

/// 保存设置（原子写入：先写临时文件再替换）。
pub fn save(path: Option<&Path>, settings: &Settings) -> Result<(), String> {
    let Some(path) = path else {
        return Err("无法确定本地配置目录".to_owned());
    };
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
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
    fn timeout_defaults_to_ten_and_clamps_to_sixty() {
        let mut settings = Settings::default();
        assert_eq!(settings.tapehub_timeout_seconds, 10);
        settings.tapehub_timeout_seconds = 120;
        settings.normalize();
        assert_eq!(settings.tapehub_timeout_seconds, 60);
        settings.tapehub_timeout_seconds = 0;
        settings.normalize();
        assert_eq!(settings.tapehub_timeout_seconds, 0);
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
    fn load_missing_file_returns_defaults() {
        let (settings, note) = load(Some(Path::new("Z:/不存在的目录/settings.json")));
        assert_eq!(settings, Settings::default());
        assert!(note.is_none());
    }
}
