//! 本地数据文件导入：文件对话框与解析在后台线程执行。

use std::sync::{Arc, mpsc};

use crate::app::ChartHubApp;
use crate::app::market::{Feedback, send_back};
use crate::data::csv_io::ImportFormat;
use crate::model::timestamp::ts_date_utc8;
use crate::state::{PendingCsv, ProviderKind, ToastKind};

pub struct CsvImportTask {
    pub(crate) tab_id: u64,
    pub(crate) request_id: u64,
    pub(crate) rx: mpsc::Receiver<DialogOutcome>,
}

pub enum DialogOutcome {
    CsvPicked(Result<Option<PendingCsv>, String>),
}

impl ChartHubApp {
    // ------------------------------------------------------------------
    // 本地 CSV（后台线程执行对话框与 IO）
    // ------------------------------------------------------------------

    /// 本地数据导入：按格式弹出对应文件对话框。
    pub fn start_csv_import(&mut self, format: ImportFormat) {
        if self.dialog.is_some() {
            self.push_toast(ToastKind::Info, "已有文件对话框进行中", None);
            return;
        }
        let tab_id = self.tabs[self.active].id;
        let request_id = self.next_csv_request_id;
        self.next_csv_request_id = self.next_csv_request_id.wrapping_add(1);
        self.tabs[self.active].csv_request = Some(request_id);
        // 只承载一条结果：容量 1，工作线程不会阻塞。
        let (tx, rx) = mpsc::sync_channel(1);
        self.dialog = Some(CsvImportTask {
            tab_id,
            request_id,
            rx,
        });
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title(format.dialog_title())
                .add_filter(format.label(), &[format.extension()])
                .pick_file();
            let outcome = match picked {
                None => DialogOutcome::CsvPicked(Ok(None)),
                Some(path) => match crate::data::csv_io::load_import_file(&path, format) {
                    Ok(imported) => {
                        let filename = path
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| "data.csv".to_owned());
                        DialogOutcome::CsvPicked(Ok(Some(PendingCsv {
                            filename,
                            candles: Arc::new(imported.candles),
                            time_precision: imported.time_precision,
                            code: imported.code,
                            name: imported.name,
                            interval: imported.interval,
                        })))
                    }
                    Err(e) => DialogOutcome::CsvPicked(Err(e.to_string())),
                },
            };
            send_back(tx, outcome, &ctx);
        });
    }

    pub fn clear_pending_csv(&mut self) {
        let tab_id = self.tabs[self.active].id;
        self.cancel_instrument_job(tab_id);
        self.instrument_results.remove(&tab_id);
        self.tabs[self.active].reset_draft();
        self.push_toast(ToastKind::Info, "已清除", None);
    }

    pub(super) fn process_dialogs(&mut self) {
        let Some(task) = self.dialog.take() else {
            return;
        };
        let CsvImportTask {
            tab_id,
            request_id,
            rx,
        } = task;
        match rx.try_recv() {
            Ok(DialogOutcome::CsvPicked(result)) => {
                let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
                    return;
                };
                if self.tabs[tab_index].csv_request != Some(request_id) {
                    return;
                }
                match result {
                    Ok(Some(pending)) => {
                        let rows = pending.candles.len();
                        let filename = pending.filename.clone();
                        // 日期范围设为文件首末 K 线的日期（UTC+8），确保导入不截断历史数据。
                        let date_from = pending.candles.first().and_then(|c| ts_date_utc8(c.time));
                        let date_to = pending.candles.last().and_then(|c| ts_date_utc8(c.time));
                        let previous_draft = self.tabs[tab_index].draft.clone();
                        {
                            let tab = &mut self.tabs[tab_index];
                            tab.draft.provider = ProviderKind::Local;
                            tab.draft.date_from = date_from;
                            tab.draft.date_to = date_to;
                        }
                        let draft = self.tabs[tab_index].draft.clone();
                        match self.apply_csv_config(tab_id, &draft, &pending, Feedback::Quiet) {
                            Ok(()) => {
                                // 应用成功后才把文件数据挂到草稿上，面板据此切换为只读。
                                self.tabs[tab_index].draft.pending_csv = Some(pending);
                                self.push_toast(
                                    ToastKind::Success,
                                    format!("已导入 {filename}"),
                                    Some(format!("{rows} 行数据，已绘图")),
                                );
                            }
                            Err(message) => {
                                self.tabs[tab_index].draft = previous_draft;
                                self.tabs[tab_index].csv_request = None;
                                self.push_toast(ToastKind::Error, "导入失败", Some(message));
                            }
                        }
                    }
                    Ok(None) => {
                        self.tabs[tab_index].csv_request = None;
                        self.push_toast(ToastKind::Info, "已取消选择文件", None);
                    }
                    Err(e) => {
                        self.tabs[tab_index].csv_request = None;
                        self.push_untrusted_toast(ToastKind::Error, "数据文件导入失败", e);
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.dialog = Some(CsvImportTask {
                    tab_id,
                    request_id,
                    rx,
                });
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
                    && tab.csv_request == Some(request_id)
                {
                    tab.csv_request = None;
                    self.push_toast(ToastKind::Error, "后台任务异常退出", None);
                }
            }
        }
    }
}
