//! 内置字体对 UI 字符的覆盖测试。
//!
//! `tests/required_chars.txt` 由 `src/` 全部源码字符（即 UI 可能出现的全部文本）
//! 加上 ASCII 可打印集生成。换字体或改 UI 文案后重新执行 `cargo test`，
//! 缺字形会在测试中立刻暴露，而不是等到运行时出现方框。
//!
//! 重新生成清单：
//! ```bash
//! cat $(find src -name "*.rs") | grep -o . | sort -u > tests/required_chars.txt
//! ```

use skrifa::{FontRef, MetadataProvider};

const FONT_BYTES: &[u8] = include_bytes!("../assets/fonts/NotoSansSC-Regular.otf");
const REQUIRED: &str = include_str!("required_chars.txt");

#[test]
fn bundled_font_parses() {
    let result = FontRef::new(FONT_BYTES);
    assert!(
        result.is_ok(),
        "内置字体无法被 skrifa 解析（与运行时同款后端）"
    );
}

#[test]
fn bundled_font_covers_all_ui_characters() {
    let font = FontRef::new(FONT_BYTES).expect("字体可解析");
    let charmap = font.charmap();

    let mut missing: Vec<char> = Vec::new();
    for ch in REQUIRED
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
    {
        if charmap.map(ch).is_none() {
            missing.push(ch);
        }
    }
    assert!(
        missing.is_empty(),
        "内置字体缺少 {} 个 UI 字形：{:?}",
        missing.len(),
        missing
    );
}
