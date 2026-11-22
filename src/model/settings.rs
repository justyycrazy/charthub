//! 应用设置：持久化为本地 JSON，读取失败或文件损坏时回退默认值。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 全局设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_true")]
    pub show_status_bar: bool,
    #[serde(default = "default_true")]
    pub default_grid: bool,
    #[serde(default = "default_true")]
    pub default_crosshair: bool,
    #[serde(default = "default_true")]
    pub default_volume_pane: bool,
    /// 测试开关：模拟 TapeHub 不可用，用于验证红色状态点。
    #[serde(default)]
    pub mock_tapehub_unavailable: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_status_bar: true,
            default_grid: true,
            default_crosshair: true,
            default_volume_pane: true,
            mock_tapehub_unavailable: false,
        }
    }
}

/// 加载设置；文件不存在返回默认值；损坏返回默认值与提示信息。
pub fn load(path: Option<&Path>) -> (Settings, Option<String>) {
    let Some(path) = path else {
        return (Settings::default(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(s) => (s, None),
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
