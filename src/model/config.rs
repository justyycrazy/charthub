//! 设置与收藏共用的配置加载结果、原子写入和损坏文件备份。

use std::path::{Path, PathBuf};

use crate::model::timestamp::{TsFormat, fmt_ts, now_ts};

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

    fn scratch_dir(name: &str) -> PathBuf {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp")
            .join(format!("config_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn backup_names(directory: &Path, file: &str) -> Vec<String> {
        let prefix = format!("{file}.");
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&prefix) && name.ends_with(".bak"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn backup_stamp_is_utc8_and_fixed_width() {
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

        std::fs::write(&path, "original").unwrap();
        let backup = write_config_file(&path, "replacement", ExistingFile::Backup)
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
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "original");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "replacement");
        assert_eq!(backup_names(&directory, "settings.json").len(), 3);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
