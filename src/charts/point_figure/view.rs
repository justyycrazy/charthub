//! 点数图 / 量数图的每标签视图状态与缓存身份。

use egui::Vec2;

use super::{DEFAULT_REVERSAL, PfMeasurement, PfSelection};

/// 选区 / 测量的参数身份快照（格值位级, 转向值, 数据身份），不符即整体失效。
pub type PfSelParams = (u64, u32, Option<u64>);

/// 点数图缓存键：数据代次 + 箱格 + 反转 + 精度。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PfKey {
    pub data_id: u64,
    pub box_bits: u64,
    pub reversal: u32,
    pub precision: u32,
}

/// 点数图 / 量数图状态与参数。
#[derive(Debug, Clone)]
pub struct PfState {
    pub box_input: String,
    pub box_value: f64,
    pub box_error: Option<String>,
    pub reversal: u32,
    pub scroll: Vec2,
    pub scroll_to_latest: bool,
    pub data_id: Option<u64>,
    pub view_key: Option<PfKey>,
    /// 最近一次确定性计算失败；同键不重复进入点数列状态机。
    pub failed_calculation: Option<(PfKey, String)>,
    /// 框选格矩形（左键拖拽标记，测量输入；右键菜单触发投射）。
    pub selection: Option<PfSelection>,
    /// 框选首尾格（拖拽起点 / 终点格，列, level）：判定首尾标记类型一致性。
    pub selection_ends: Option<((usize, i32), (usize, i32))>,
    /// 框选拖拽进行中的起点格（列, level）。
    pub selection_anchor: Option<(usize, i32)>,
    /// 最近一次测量结果（目标位叠加绘制）。
    pub measurement: Option<PfMeasurement>,
    /// 选区 / 测量创建时的参数身份（见 [`PfSelParams`]）。
    pub sel_params: Option<PfSelParams>,
}

impl Default for PfState {
    fn default() -> Self {
        Self {
            box_input: String::new(),
            box_value: 0.0,
            box_error: None,
            reversal: DEFAULT_REVERSAL,
            scroll: Vec2::ZERO,
            scroll_to_latest: true,
            data_id: None,
            view_key: None,
            failed_calculation: None,
            selection: None,
            selection_ends: None,
            selection_anchor: None,
            measurement: None,
            sel_params: None,
        }
    }
}

impl PfState {
    pub fn sync_view_key(&mut self, key: PfKey) {
        if self.data_id != Some(key.data_id) {
            self.data_id = Some(key.data_id);
            self.scroll_to_latest = true;
        }
        if self.view_key.as_ref() != Some(&key) {
            self.view_key = Some(key);
            self.scroll_to_latest = true;
        }
    }

    /// 解析箱格值输入：留空或 0 表示自动；非法输入记录错误信息。
    pub fn update_box_from_input(&mut self) {
        let text = self.box_input.trim();
        if text.is_empty() {
            self.box_value = 0.0;
            self.box_error = None;
            return;
        }
        match text.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 => {
                self.box_value = v;
                self.box_error = None;
            }
            // 浮点字面量模式按数值相等匹配，-0 同样归入自动。
            Ok(0.0) => {
                self.box_value = 0.0;
                self.box_error = None;
            }
            Ok(v) => {
                self.box_error = Some(format!("箱格值需为大于 0 的数值（当前 {v}）"));
            }
            Err(_) => {
                self.box_error = Some("箱格值需为数字，留空或 0 表示自动".to_owned());
            }
        }
    }
}
