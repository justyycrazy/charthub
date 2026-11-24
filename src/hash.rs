//! 通用哈希函数：跨平台确定性的非加密哈希。

/// FNV-1a 64 位非加密哈希。
///
/// FNV = Fowler–Noll–Vo（三位发明人姓氏首字母），`1a` 为改进变体
/// （先异或字节再乘质数），`64` 为输出位宽。
///
/// 无状态、无依赖、同输入跨平台必得同输出，适合用作确定性随机
/// 种子与内容指纹；不可用于安全场景（非加密哈希）。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_input_sensitive() {
        let a = fnv1a64(b"600519|D1|7");
        assert_eq!(a, fnv1a64(b"600519|D1|7"), "相同输入必须得到相同哈希");
        assert_ne!(a, fnv1a64(b"600519|D1|8"), "不同输入哈希必须不同");
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325, "空输入返回偏移基准值");
    }
}
