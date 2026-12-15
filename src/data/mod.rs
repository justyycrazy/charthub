//! 数据层：真实 TapeHub HTTP、本地数据文件与测试用确定性 K 线。

pub mod local_import;
pub mod tapehub_http;

pub(crate) fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

pub(crate) fn truncate_utf8_with_note(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut truncated = truncate_utf8(text, max_bytes);
    truncated.push_str("…（已截断）");
    truncated
}

pub(crate) const REDACTED_EXTERNAL_TEXT: &str = "外部内容包含认证信息，已隐藏";

pub(crate) fn sanitize_untrusted_text(text: &str, secret: &str) -> String {
    let secret = secret.trim_matches([' ', '\t']);
    if secret.is_empty() || !text.contains(secret) {
        text.to_owned()
    } else if secret.len() < 8 {
        REDACTED_EXTERNAL_TEXT.to_owned()
    } else {
        text.replace(secret, "[已脱敏]")
    }
}

#[cfg(test)]
mod tests {
    use super::{REDACTED_EXTERNAL_TEXT, sanitize_untrusted_text};

    #[test]
    fn sanitization_trims_only_http_ows_for_matching() {
        let trimmed = "sk-live-0123456789";
        let padded = format!(" {trimmed} ");
        for text in [
            format!("Incorrect {trimmed}"),
            format!("Incorrect {padded}"),
        ] {
            let sanitized = sanitize_untrusted_text(&text, &padded);
            assert!(!sanitized.contains(trimmed));
            assert!(sanitized.contains("[已脱敏]"));
        }

        let diagnostic = "第 12 行：open 不是合法数字（“abc”）";
        for whitespace in [" ", "\t", " \t "] {
            assert_eq!(sanitize_untrusted_text(diagnostic, whitespace), diagnostic);
        }

        let nonbreaking_space = "\u{a0}";
        assert_eq!(
            sanitize_untrusted_text(&format!("prefix{nonbreaking_space}"), nonbreaking_space),
            REDACTED_EXTERNAL_TEXT
        );
    }
}

#[cfg(test)]
pub mod test_candles;
